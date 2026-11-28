import React, { useCallback, useEffect, useRef, useState } from "react";
import { Network, Play, Pause, RotateCcw, ZoomIn, ZoomOut } from "lucide-react";
import { api, extractErrorMessage } from "../api/client";
import { useI18n } from "../i18n";
import type { GraphEdge, GraphPayload, SpaceBootstrap } from "../types/models";
import { UI_FONT_STACKS, type UiFontPreset } from "../utils/preferences";
import {
  DEFAULT_GRAPH_PHYSICS,
  buildSimEdges,
  computeFitCamera,
  getGraphNodeRadius,
  precomputeGraphLayout,
  stepGraphSimulation,
  type GraphCamera,
  type SimEdge,
  type SimNode,
} from "../utils/graphLayout";

interface GraphViewProps {
  bootstrap: SpaceBootstrap;
  centerObjectId?: string;
  theme: "light" | "dark";
  uiFontPreset?: UiFontPreset;
  onOpenObject: (objectId: string, opts?: { newTab?: boolean; sidePanel?: boolean }) => void;
  onToast: (msg: string, kind?: "info" | "success" | "error") => void;
}

interface ActiveGraphCache {
  key: string;
  activeNodes: SimNode[];
  activeMap: Map<string, SimNode>;
  activeEdges: GraphEdge[];
  simEdges: SimEdge[];
  degrees: Int32Array;
}

const MIN_ZOOM = 0.1;
const MAX_ZOOM = 3.5;
const DRAG_START_THRESHOLD_PX = 3;

export const GraphView: React.FC<GraphViewProps> = ({
  bootstrap,
  centerObjectId,
  theme,
  uiFontPreset = "modern",
  onOpenObject,
  onToast,
}) => {
  const { t, typePlural } = useI18n();
  const [payload, setPayload] = useState<GraphPayload>({ nodes: [], edges: [] });
  const [includeTags, setIncludeTags] = useState(true);
  const [includeDaily, setIncludeDaily] = useState(true);
  const [includeHighlights, setIncludeHighlights] = useState(true);
  const [hiddenTypes, setHiddenTypes] = useState<Set<string>>(new Set());
  const [timelineProgress, setTimelineProgress] = useState(100);
  const [playing, setPlaying] = useState(false);

  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const nodesRef = useRef<SimNode[]>([]);
  const camRef = useRef<GraphCamera>({ x: 0, y: 0, zoom: 1 });
  const hoverRef = useRef<string | null>(null);
  const dragNodeRef = useRef<SimNode | null>(null);
  const pointerDownNodeRef = useRef<{
    node: SimNode;
    sx: number;
    sy: number;
    dragging: boolean;
  } | null>(null);
  const panRef = useRef<{ active: boolean; sx: number; sy: number; cx: number; cy: number }>({
    active: false,
    sx: 0,
    sy: 0,
    cx: 0,
    cy: 0,
  });

  // Simulation convergence & on-demand render wake control (zero CPU when settled!)
  const rafIdRef = useRef<number | null>(null);
  const alphaRef = useRef<number>(0);
  const alphaTargetRef = useRef<number>(0);
  const wakeRef = useRef<() => void>(() => {});
  const graphSeqRef = useRef<number>(0);
  const layoutContextKeyRef = useRef<string>("");
  const pendingAutoFitRef = useRef<boolean>(true);
  const activeCacheRef = useRef<ActiveGraphCache | null>(null);
  const canvasSizeRef = useRef<{ width: number; height: number }>({ width: 0, height: 0 });
  const renderStateRef = useRef({
    payload,
    hiddenTypes,
    timelineProgress,
    theme,
    uiFontPreset,
    centerObjectId,
    playing,
  });
  renderStateRef.current = {
    payload,
    hiddenTypes,
    timelineProgress,
    theme,
    uiFontPreset,
    centerObjectId,
    playing,
  };

  const wake = useCallback(() => {
    wakeRef.current();
  }, []);

  const getActiveNodesNow = useCallback((): SimNode[] => {
    const allNodes = nodesRef.current;
    if (allNodes.length === 0) return [];
    const { timelineProgress: curTimeline, hiddenTypes: curHiddenTypes } = renderStateRef.current;
    const visibleLimit = Math.max(1, Math.ceil((allNodes.length * curTimeline) / 100));
    if (curHiddenTypes.size === 0 && visibleLimit >= allNodes.length) {
      return allNodes;
    }
    return allNodes.slice(0, visibleLimit).filter((n) => !curHiddenTypes.has(n.typeId));
  }, []);

  const fitView = useCallback(() => {
    const canvas = canvasRef.current;
    if (canvas && (canvasSizeRef.current.width <= 0 || canvasSizeRef.current.height <= 0)) {
      const rect = canvas.getBoundingClientRect();
      canvasSizeRef.current = { width: rect.width, height: rect.height };
    }
    const { width, height } = canvasSizeRef.current;
    if (width <= 0 || height <= 0) {
      pendingAutoFitRef.current = true;
      return;
    }
    const active = getActiveNodesNow();
    const targetNodes = active.length > 0 ? active : nodesRef.current;
    camRef.current = computeFitCamera(targetNodes, width, height);
    pendingAutoFitRef.current = false;
    wake();
  }, [getActiveNodesNow, wake]);

  useEffect(() => {
    const seq = ++graphSeqRef.current;
    const contextKey = `${bootstrap.activeSpace.id}::${centerObjectId ?? ""}`;
    api
      .getGraph(
        bootstrap.activeSpace.id,
        centerObjectId ?? null,
        includeTags,
        includeDaily,
        includeHighlights,
      )
      .then((g) => {
        if (graphSeqRef.current !== seq) return;

        // Preserve existing positions when toggling Tags / Daily Notes in the same space & mode
        const sameContext = layoutContextKeyRef.current === contextKey && nodesRef.current.length > 0;
        let previousPositions: Map<string, { x: number; y: number }> | undefined;
        if (sameContext) {
          previousPositions = new Map();
          for (const n of nodesRef.current) {
            previousPositions.set(n.id, { x: n.x, y: n.y });
          }
        }

        const layout = precomputeGraphLayout(g, {
          centerObjectId,
          previousPositions,
        });

        layoutContextKeyRef.current = contextKey;
        nodesRef.current = layout.nodes;
        activeCacheRef.current = null;
        alphaRef.current = layout.remainingAlpha;
        alphaTargetRef.current = 0;
        dragNodeRef.current = null;
        pointerDownNodeRef.current = null;

        if (!sameContext) {
          const canvas = canvasRef.current;
          if (canvas && (canvasSizeRef.current.width <= 0 || canvasSizeRef.current.height <= 0)) {
            const rect = canvas.getBoundingClientRect();
            canvasSizeRef.current = { width: rect.width, height: rect.height };
          }
          const { width, height } = canvasSizeRef.current;
          if (width > 0 && height > 0) {
            camRef.current = computeFitCamera(layout.nodes, width, height);
            pendingAutoFitRef.current = false;
          } else {
            pendingAutoFitRef.current = true;
          }
        }

        setPayload(g);
        wake();
      })
      .catch((e) => {
        if (graphSeqRef.current === seq) onToast(extractErrorMessage(e), "error");
      });
  }, [bootstrap.activeSpace.id, centerObjectId, includeTags, includeDaily, includeHighlights, wake, onToast]);

  // Grow-over-time timeline animation (Capacities signature feature)
  useEffect(() => {
    if (!playing) return;
    const id = window.setInterval(() => {
      setTimelineProgress((p) => {
        if (p >= 100) {
          setPlaying(false);
          return 100;
        }
        return Math.min(100, p + 2);
      });
    }, 90);
    return () => window.clearInterval(id);
  }, [playing]);

  // Re-render smoothly on filter, timeline, or theme changes without re-exploding physics
  useEffect(() => {
    activeCacheRef.current = null;
    wake();
  }, [payload, hiddenTypes, timelineProgress, playing, theme, uiFontPreset, centerObjectId, wake]);

  // Physics + On-Demand Canvas Render Loop (mounted once; automatically sleeps once settled!)
  useEffect(() => {
    let alive = true;

    const syncCanvasSize = () => {
      const canvas = canvasRef.current;
      if (!canvas) return;
      const rect = canvas.getBoundingClientRect();
      canvasSizeRef.current = { width: rect.width, height: rect.height };
    };

    const getActiveCache = (): ActiveGraphCache => {
      const { payload: curPayload, hiddenTypes: curHiddenTypes, timelineProgress: curTimeline } =
        renderStateRef.current;
      const allNodes = nodesRef.current;
      const visibleLimit = Math.max(1, Math.ceil((allNodes.length * curTimeline) / 100));
      const hiddenKey = curHiddenTypes.size > 0 ? Array.from(curHiddenTypes).sort().join(",") : "";
      const cacheKey = `${allNodes.length}:${curPayload.edges.length}:${visibleLimit}:${hiddenKey}`;

      const existing = activeCacheRef.current;
      if (existing && existing.key === cacheKey) {
        return existing;
      }

      const activeNodes =
        curHiddenTypes.size === 0 && visibleLimit >= allNodes.length
          ? allNodes
          : allNodes.slice(0, visibleLimit).filter((n) => !curHiddenTypes.has(n.typeId));

      const activeMap = new Map<string, SimNode>();
      for (let i = 0; i < activeNodes.length; i++) {
        activeMap.set(activeNodes[i].id, activeNodes[i]);
      }

      const activeEdges = curPayload.edges.filter(
        (e) => activeMap.has(e.source) && activeMap.has(e.target),
      );
      const { simEdges, degrees } = buildSimEdges(activeNodes, activeEdges);

      const nextCache: ActiveGraphCache = {
        key: cacheKey,
        activeNodes,
        activeMap,
        activeEdges,
        simEdges,
        degrees,
      };
      activeCacheRef.current = nextCache;
      return nextCache;
    };

    const renderFrame = (): boolean => {
      const canvas = canvasRef.current;
      if (!canvas) return false;
      const dpr = window.devicePixelRatio || 1;
      if (canvasSizeRef.current.width <= 0 || canvasSizeRef.current.height <= 0) {
        syncCanvasSize();
      }
      const { width: viewW, height: viewH } = canvasSizeRef.current;
      if (viewW <= 0 || viewH <= 0) return false;

      const targetW = Math.floor(viewW * dpr);
      const targetH = Math.floor(viewH * dpr);
      if (canvas.width !== targetW || canvas.height !== targetH) {
        canvas.width = targetW;
        canvas.height = targetH;
      }

      const ctx = canvas.getContext("2d");
      if (!ctx) return false;

      const { theme: curTheme, uiFontPreset: curFont, centerObjectId: curCenterId } =
        renderStateRef.current;

      const { activeNodes, activeMap, activeEdges, simEdges, degrees } = getActiveCache();

      // Auto-fit once layout & canvas dimensions are both ready
      if (pendingAutoFitRef.current && nodesRef.current.length > 0) {
        const fitTarget = activeNodes.length > 0 ? activeNodes : nodesRef.current;
        camRef.current = computeFitCamera(fitTarget, viewW, viewH);
        pendingAutoFitRef.current = false;
      }

      // Run damped physics ONLY while actively dragging or finishing a gentle micro-settle
      let keepRunning = false;
      const isDragging = dragNodeRef.current !== null;
      if (activeNodes.length > 0 && (isDragging || alphaRef.current > DEFAULT_GRAPH_PHYSICS.alphaMin)) {
        const currentAlpha = Math.max(alphaRef.current, isDragging ? 0.08 : 0);
        const step = stepGraphSimulation(activeNodes, simEdges, degrees, currentAlpha, {
          pinnedNodeId: dragNodeRef.current?.id === curCenterId ? null : (curCenterId ?? null),
          dragNodeId: dragNodeRef.current?.id ?? null,
        });

        if (isDragging) {
          alphaRef.current += (alphaTargetRef.current - alphaRef.current) * 0.08;
          keepRunning = true;
        } else {
          alphaRef.current *= 0.9;
          const avgSpeed = step.totalSpeed / activeNodes.length;
          if (
            alphaRef.current <= DEFAULT_GRAPH_PHYSICS.alphaMin ||
            (avgSpeed < 0.04 && step.maxSpeed < 0.25)
          ) {
            alphaRef.current = 0;
            for (let i = 0; i < activeNodes.length; i++) {
              activeNodes[i].vx = 0;
              activeNodes[i].vy = 0;
            }
            keepRunning = false;
          } else {
            keepRunning = true;
          }
        }
      }

      // Draw
      ctx.save();
      ctx.scale(dpr, dpr);
      ctx.clearRect(0, 0, viewW, viewH);

      const cam = camRef.current;
      ctx.translate(viewW / 2 + cam.x, viewH / 2 + cam.y);
      ctx.scale(cam.zoom, cam.zoom);

      // World-space frustum bounds for fast culling on large graphs
      const padWorld = 140 / Math.max(MIN_ZOOM, cam.zoom);
      const minWX = (-viewW / 2 - cam.x) / cam.zoom - padWorld;
      const maxWX = (viewW / 2 - cam.x) / cam.zoom + padWorld;
      const minWY = (-viewH / 2 - cam.y) / cam.zoom - padWorld;
      const maxWY = (viewH / 2 - cam.y) / cam.zoom + padWorld;

      const hoveredId = hoverRef.current;
      const connectedSet = new Set<string>();
      if (hoveredId) {
        connectedSet.add(hoveredId);
        for (let i = 0; i < activeEdges.length; i++) {
          const e = activeEdges[i];
          if (e.source === hoveredId) connectedSet.add(e.target);
          else if (e.target === hoveredId) connectedSet.add(e.source);
        }
      }

      // Batched Edges (2–4 stroke calls total regardless of edge count!)
      const invZoomScale = 1 / Math.min(1, Math.max(0.35, cam.zoom));
      const baseLineWidth = Math.min(2.2, 1.15 * invZoomScale);
      const hiLineWidth = Math.min(3.5, 2.0 * invZoomScale);
      const baseStroke = curTheme === "dark" ? "rgba(255,255,255,0.13)" : "rgba(15,23,42,0.13)";
      const hiStroke = curTheme === "dark" ? "rgba(91,155,248,0.88)" : "rgba(37,99,235,0.85)";
      const dimEdgeAlpha = hoveredId ? 0.35 : 1;

      const hiSolid: GraphEdge[] = [];
      const hiDashed: GraphEdge[] = [];

      ctx.globalAlpha = dimEdgeAlpha;
      ctx.strokeStyle = baseStroke;
      ctx.lineWidth = baseLineWidth;

      // Normal solid edges
      ctx.setLineDash([]);
      ctx.beginPath();
      let hasBaseSolid = false;
      for (let i = 0; i < activeEdges.length; i++) {
        const e = activeEdges[i];
        const a = activeMap.get(e.source);
        const b = activeMap.get(e.target);
        if (!a || !b) continue;
        if (
          (a.x < minWX && b.x < minWX) ||
          (a.x > maxWX && b.x > maxWX) ||
          (a.y < minWY && b.y < minWY) ||
          (a.y > maxWY && b.y > maxWY)
        ) {
          continue;
        }
        const isHi = hoveredId !== null && (e.source === hoveredId || e.target === hoveredId);
        if (isHi) {
          if (e.kind === "tag") hiDashed.push(e);
          else hiSolid.push(e);
          continue;
        }
        if (e.kind === "tag") continue;
        ctx.moveTo(a.x, a.y);
        ctx.lineTo(b.x, b.y);
        hasBaseSolid = true;
      }
      if (hasBaseSolid) ctx.stroke();

      // Normal dashed tag edges
      ctx.setLineDash([4 * invZoomScale, 4 * invZoomScale]);
      ctx.beginPath();
      let hasBaseDashed = false;
      for (let i = 0; i < activeEdges.length; i++) {
        const e = activeEdges[i];
        if (e.kind !== "tag") continue;
        if (hoveredId !== null && (e.source === hoveredId || e.target === hoveredId)) continue;
        const a = activeMap.get(e.source);
        const b = activeMap.get(e.target);
        if (!a || !b) continue;
        if (
          (a.x < minWX && b.x < minWX) ||
          (a.x > maxWX && b.x > maxWX) ||
          (a.y < minWY && b.y < minWY) ||
          (a.y > maxWY && b.y > maxWY)
        ) {
          continue;
        }
        ctx.moveTo(a.x, a.y);
        ctx.lineTo(b.x, b.y);
        hasBaseDashed = true;
      }
      if (hasBaseDashed) ctx.stroke();

      // Highlighted edges for hovered node
      ctx.globalAlpha = 1;
      if (hiSolid.length > 0) {
        ctx.setLineDash([]);
        ctx.strokeStyle = hiStroke;
        ctx.lineWidth = hiLineWidth;
        ctx.beginPath();
        for (let i = 0; i < hiSolid.length; i++) {
          const a = activeMap.get(hiSolid[i].source)!;
          const b = activeMap.get(hiSolid[i].target)!;
          ctx.moveTo(a.x, a.y);
          ctx.lineTo(b.x, b.y);
        }
        ctx.stroke();
      }
      if (hiDashed.length > 0) {
        ctx.setLineDash([4 * invZoomScale, 4 * invZoomScale]);
        ctx.strokeStyle = hiStroke;
        ctx.lineWidth = hiLineWidth;
        ctx.beginPath();
        for (let i = 0; i < hiDashed.length; i++) {
          const a = activeMap.get(hiDashed[i].source)!;
          const b = activeMap.get(hiDashed[i].target)!;
          ctx.moveTo(a.x, a.y);
          ctx.lineTo(b.x, b.y);
        }
        ctx.stroke();
      }
      ctx.setLineDash([]);

      // Nodes & Labels
      const fontStack = UI_FONT_STACKS[curFont];
      const textColor = curTheme === "dark" ? "#eceff4" : "#1d2129";
      const ringColor = curTheme === "dark" ? "#ffffff" : "#1d2129";
      const denseMode = activeNodes.length > 60 && cam.zoom < 0.62;
      const hubLabelMinDegree = cam.zoom < 0.34 ? 4 : 2;
      let hoveredNode: SimNode | null = null;

      ctx.textAlign = "center";
      ctx.textBaseline = "alphabetic";
      ctx.font = `500 12px ${fontStack}`;

      for (let i = 0; i < activeNodes.length; i++) {
        const n = activeNodes[i];
        if (n.x < minWX || n.x > maxWX || n.y < minWY || n.y > maxWY) continue;
        if (n.id === hoveredId) {
          hoveredNode = n;
          continue;
        }

        const dimmed = hoveredId !== null && !connectedSet.has(n.id);
        const radius = getGraphNodeRadius(n);
        ctx.globalAlpha = dimmed ? 0.18 : 1;

        ctx.beginPath();
        ctx.arc(n.x, n.y, radius, 0, Math.PI * 2);
        ctx.fillStyle = n.color;
        ctx.fill();

        if (n.id === curCenterId) {
          ctx.lineWidth = Math.min(3.5, 2.5 * invZoomScale);
          ctx.strokeStyle = ringColor;
          ctx.stroke();
        }

        const showLabel =
          !denseMode ||
          n.id === curCenterId ||
          (hoveredId !== null && connectedSet.has(n.id)) ||
          n.degree >= hubLabelMinDegree;

        if (showLabel) {
          ctx.fillStyle = textColor;
          const label = n.label.length > 26 ? `${n.label.slice(0, 25)}…` : n.label;
          ctx.fillText(label, n.x, n.y + radius + 15);
        }
      }

      // Draw hovered node & crisp screen-readable label last so it always sits on top
      if (hoveredNode) {
        const n = hoveredNode;
        const radius = getGraphNodeRadius(n);
        ctx.globalAlpha = 1;

        ctx.beginPath();
        ctx.arc(n.x, n.y, radius, 0, Math.PI * 2);
        ctx.fillStyle = n.color;
        ctx.fill();

        ctx.lineWidth = Math.min(3.5, 2.5 * invZoomScale);
        ctx.strokeStyle = ringColor;
        ctx.stroke();

        const label = n.label.length > 32 ? `${n.label.slice(0, 31)}…` : n.label;
        const zoomedOut = cam.zoom < 0.85;
        const labelFontSize = zoomedOut ? Math.min(38, Math.round(12 / Math.max(0.25, cam.zoom))) : 12;
        ctx.font = `600 ${labelFontSize}px ${fontStack}`;

        const labelY = n.y + radius + Math.round(labelFontSize * 1.25);
        if (zoomedOut) {
          const metrics = ctx.measureText(label);
          const padX = Math.round(labelFontSize * 0.45);
          const padY = Math.round(labelFontSize * 0.25);
          const boxW = metrics.width + padX * 2;
          const boxH = labelFontSize + padY * 2;
          const boxX = n.x - boxW / 2;
          const boxY = labelY - labelFontSize - padY * 0.35;
          ctx.fillStyle = curTheme === "dark" ? "rgba(24,27,34,0.88)" : "rgba(255,255,255,0.92)";
          if (typeof ctx.roundRect === "function") {
            ctx.beginPath();
            ctx.roundRect(boxX, boxY, boxW, boxH, Math.round(labelFontSize * 0.35));
            ctx.fill();
          } else {
            ctx.fillRect(boxX, boxY, boxW, boxH);
          }
        }
        ctx.fillStyle = textColor;
        ctx.fillText(label, n.x, labelY);
      }

      ctx.globalAlpha = 1;
      ctx.restore();

      return keepRunning;
    };

    const tick = () => {
      rafIdRef.current = null;
      if (!alive) return;
      const keepRunning = renderFrame();
      if (keepRunning) {
        rafIdRef.current = requestAnimationFrame(tick);
      }
    };

    const scheduleWake = () => {
      if (!alive) return;
      if (rafIdRef.current === null) {
        rafIdRef.current = requestAnimationFrame(tick);
      }
    };

    wakeRef.current = scheduleWake;
    syncCanvasSize();
    scheduleWake();

    const canvas = canvasRef.current;
    const ro =
      canvas && typeof ResizeObserver !== "undefined"
        ? new ResizeObserver((entries) => {
            const entry = entries[0];
            if (entry) {
              canvasSizeRef.current = {
                width: entry.contentRect.width,
                height: entry.contentRect.height,
              };
            } else {
              syncCanvasSize();
            }
            scheduleWake();
          })
        : null;
    if (canvas && ro) ro.observe(canvas);

    return () => {
      alive = false;
      ro?.disconnect();
      if (rafIdRef.current !== null) {
        cancelAnimationFrame(rafIdRef.current);
        rafIdRef.current = null;
      }
    };
  }, []);

  // Attach non-passive wheel listener for smooth cursor-centered zoom
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const onWheel = (e: WheelEvent) => {
      e.preventDefault();
      const rect = canvas.getBoundingClientRect();
      const sx = e.clientX - rect.left;
      const sy = e.clientY - rect.top;
      const cam = camRef.current;
      const oldZoom = cam.zoom;
      const factor = e.deltaY < 0 ? 1.14 : 1 / 1.14;
      const nextZoom = Math.max(MIN_ZOOM, Math.min(MAX_ZOOM, oldZoom * factor));
      if (nextZoom === oldZoom) return;

      const wx = (sx - rect.width / 2 - cam.x) / oldZoom;
      const wy = (sy - rect.height / 2 - cam.y) / oldZoom;
      cam.zoom = nextZoom;
      cam.x = sx - rect.width / 2 - wx * nextZoom;
      cam.y = sy - rect.height / 2 - wy * nextZoom;
      wake();
    };
    canvas.addEventListener("wheel", onWheel, { passive: false });
    return () => canvas.removeEventListener("wheel", onWheel);
  }, [wake]);

  const screenToWorld = (clientX: number, clientY: number) => {
    const canvas = canvasRef.current!;
    const rect = canvas.getBoundingClientRect();
    const cam = camRef.current;
    return {
      x: (clientX - rect.left - rect.width / 2 - cam.x) / cam.zoom,
      y: (clientY - rect.top - rect.height / 2 - cam.y) / cam.zoom,
    };
  };

  const hitTestNode = (wx: number, wy: number): SimNode | null => {
    const activeNodes = getActiveNodesNow();
    const minWorldHitR = Math.min(34, 12 / Math.max(MIN_ZOOM, camRef.current.zoom));
    let best: SimNode | null = null;
    let bestDistSq = Infinity;
    for (let i = activeNodes.length - 1; i >= 0; i--) {
      const n = activeNodes[i];
      const r = Math.max(getGraphNodeRadius(n) + 5, minWorldHitR);
      const dx = n.x - wx;
      const dy = n.y - wy;
      const distSq = dx * dx + dy * dy;
      if (distSq <= r * r && distSq < bestDistSq) {
        best = n;
        bestDistSq = distSq;
      }
    }
    return best;
  };

  const setCursor = (cursor: string) => {
    const canvas = canvasRef.current;
    if (canvas && canvas.style.cursor !== cursor) {
      canvas.style.cursor = cursor;
    }
  };

  return (
    <div style={{ display: "flex", flexDirection: "column", height: "100%", overflow: "hidden" }}>
      <div className="view-topbar">
        <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
          <Network size={15} style={{ color: "var(--text-muted)" }} />
          <span style={{ fontWeight: 600 }}>
            {centerObjectId ? t("graph.localTitle") : t("graph.globalTitle")}
          </span>
          <span className="badge-pill" style={{ background: "var(--bg-el-subtle)", color: "var(--text-secondary)" }}>
            {t("graph.stats", { nodes: payload.nodes.length, edges: payload.edges.length })}
          </span>
        </div>

        <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
          <label style={{ display: "inline-flex", alignItems: "center", gap: 4, fontSize: 12.5 }}>
            <input
              type="checkbox"
              checked={includeTags}
              onChange={(e) => setIncludeTags(e.target.checked)}
              style={{ accentColor: "var(--text-primary)" }}
            />
            {t("graph.tags")}
          </label>
          <label style={{ display: "inline-flex", alignItems: "center", gap: 4, fontSize: 12.5 }}>
            <input
              type="checkbox"
              checked={includeDaily}
              onChange={(e) => setIncludeDaily(e.target.checked)}
              style={{ accentColor: "var(--text-primary)" }}
            />
            {t("graph.dailyNotes")}
          </label>
          <label style={{ display: "inline-flex", alignItems: "center", gap: 4, fontSize: 12.5 }}>
            <input
              type="checkbox"
              checked={includeHighlights}
              onChange={(e) => setIncludeHighlights(e.target.checked)}
              style={{ accentColor: "var(--text-primary)" }}
            />
            {t("graph.highlights")}
          </label>
          <button
            className="icon-btn"
            onClick={() => {
              const cam = camRef.current;
              const nextZoom = Math.min(MAX_ZOOM, cam.zoom * 1.25);
              const ratio = nextZoom / cam.zoom;
              cam.x *= ratio;
              cam.y *= ratio;
              cam.zoom = nextZoom;
              wake();
            }}
            title={t("graph.zoomIn")}
          >
            <ZoomIn size={14} />
          </button>
          <button
            className="icon-btn"
            onClick={() => {
              const cam = camRef.current;
              const nextZoom = Math.max(MIN_ZOOM, cam.zoom / 1.25);
              const ratio = nextZoom / cam.zoom;
              cam.x *= ratio;
              cam.y *= ratio;
              cam.zoom = nextZoom;
              wake();
            }}
            title={t("graph.zoomOut")}
          >
            <ZoomOut size={14} />
          </button>
          <button
            className="icon-btn"
            onClick={fitView}
            title={t("graph.resetView")}
          >
            <RotateCcw size={14} />
          </button>
        </div>
      </div>

      {/* Type Filter Chips & Timeline Replay */}
      <div
        style={{
          padding: "8px 20px",
          borderBottom: "1px solid var(--border-subtle)",
          display: "flex",
          flexWrap: "wrap",
          alignItems: "center",
          justifyContent: "space-between",
          gap: 10,
          background: "var(--bg-canvas-subtle)",
        }}
      >
        <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
          {bootstrap.objectTypes.map((ot) => {
            const hidden = hiddenTypes.has(ot.id);
            return (
              <button
                key={ot.id}
                onClick={() =>
                  setHiddenTypes((prev) => {
                    const next = new Set(prev);
                    if (next.has(ot.id)) next.delete(ot.id);
                    else next.add(ot.id);
                    return next;
                  })
                }
                style={{
                  display: "inline-flex",
                  alignItems: "center",
                  gap: 5,
                  padding: "3px 8px",
                  borderRadius: 5,
                  border: "1px solid transparent",
                  background: hidden ? "transparent" : `${ot.color}1e`,
                  color: hidden ? "var(--text-muted)" : ot.color,
                  fontSize: 11.5,
                  fontWeight: 550,
                  cursor: "pointer",
                  opacity: hidden ? 0.45 : 1,
                }}
              >
                <span style={{ width: 7, height: 7, borderRadius: "50%", background: ot.color }} />
                {typePlural(ot)}
              </button>
            );
          })}
        </div>

        <div style={{ display: "flex", alignItems: "center", gap: 8, fontSize: 12 }}>
          <button
            className="btn btn-sm"
            onClick={() => {
              if (!playing && timelineProgress >= 100) setTimelineProgress(10);
              setPlaying((v) => !v);
            }}
          >
            {playing ? <Pause size={12} /> : <Play size={12} />}
            <span>{t("graph.timelapse")}</span>
          </button>
          <input
            type="range"
            min={10}
            max={100}
            value={timelineProgress}
            onChange={(e) => setTimelineProgress(Number(e.target.value))}
            style={{ width: 110, accentColor: "var(--text-primary)" }}
          />
        </div>
      </div>

      <div style={{ flex: 1, position: "relative", overflow: "hidden" }}>
        <canvas
          ref={canvasRef}
          style={{ width: "100%", height: "100%", display: "block", cursor: "grab" }}
          onMouseMove={(e) => {
            const w = screenToWorld(e.clientX, e.clientY);
            const down = pointerDownNodeRef.current;
            if (down) {
              if (!down.dragging) {
                const moved = Math.hypot(e.clientX - down.sx, e.clientY - down.sy);
                if (moved >= DRAG_START_THRESHOLD_PX) {
                  down.dragging = true;
                  dragNodeRef.current = down.node;
                  alphaTargetRef.current = 0.08;
                  alphaRef.current = Math.max(alphaRef.current, 0.22);
                  setCursor("grabbing");
                }
              }
              if (down.dragging && dragNodeRef.current) {
                dragNodeRef.current.x = w.x;
                dragNodeRef.current.y = w.y;
                dragNodeRef.current.vx = 0;
                dragNodeRef.current.vy = 0;
                alphaRef.current = Math.max(alphaRef.current, 0.16);
                wake();
              }
              return;
            }
            if (panRef.current.active) {
              camRef.current.x = panRef.current.cx + (e.clientX - panRef.current.sx);
              camRef.current.y = panRef.current.cy + (e.clientY - panRef.current.sy);
              wake();
              return;
            }
            const hit = hitTestNode(w.x, w.y);
            const nextHover = hit ? hit.id : null;
            setCursor(hit ? "pointer" : "grab");
            if (nextHover !== hoverRef.current) {
              hoverRef.current = nextHover;
              wake();
            }
          }}
          onMouseDown={(e) => {
            if (e.button !== 0) return;
            const w = screenToWorld(e.clientX, e.clientY);
            const hit = hitTestNode(w.x, w.y);
            if (hit) {
              pointerDownNodeRef.current = {
                node: hit,
                sx: e.clientX,
                sy: e.clientY,
                dragging: false,
              };
            } else {
              panRef.current = {
                active: true,
                sx: e.clientX,
                sy: e.clientY,
                cx: camRef.current.x,
                cy: camRef.current.y,
              };
              setCursor("grabbing");
            }
          }}
          onMouseUp={() => {
            if (dragNodeRef.current) {
              dragNodeRef.current = null;
              alphaTargetRef.current = 0;
              alphaRef.current = Math.min(alphaRef.current, 0.14);
              wake();
            }
            pointerDownNodeRef.current = null;
            panRef.current.active = false;
            setCursor(hoverRef.current ? "pointer" : "grab");
          }}
          onMouseLeave={() => {
            if (dragNodeRef.current) {
              dragNodeRef.current = null;
              alphaTargetRef.current = 0;
              alphaRef.current = Math.min(alphaRef.current, 0.14);
              wake();
            }
            pointerDownNodeRef.current = null;
            panRef.current.active = false;
            setCursor("grab");
            if (hoverRef.current !== null) {
              hoverRef.current = null;
              wake();
            }
          }}
          onDoubleClick={(e) => {
            const w = screenToWorld(e.clientX, e.clientY);
            const hit = hitTestNode(w.x, w.y);
            if (hit && hit.kind === "object") {
              onOpenObject(hit.id, { newTab: e.ctrlKey || e.metaKey, sidePanel: e.shiftKey });
            }
          }}
        />
        <div
          style={{
            position: "absolute",
            left: 16,
            bottom: 14,
            fontSize: 11.5,
            color: "var(--text-muted)",
            background: "var(--bg-elevated)",
            padding: "5px 10px",
            borderRadius: 8,
            boxShadow: "var(--shadow-xs)",
          }}
        >
          {t("graph.controlsHint")}
        </div>
      </div>
    </div>
  );
};
