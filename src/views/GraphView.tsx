import React, { useCallback, useEffect, useRef, useState } from "react";
import { Network, Play, Pause, RotateCcw, ZoomIn, ZoomOut } from "lucide-react";
import { api, extractErrorMessage } from "../api/client";
import { useI18n } from "../i18n";
import type { GraphPayload, SpaceBootstrap } from "../types/models";
import { UI_FONT_STACKS, type UiFontPreset } from "../utils/preferences";

interface GraphViewProps {
  bootstrap: SpaceBootstrap;
  centerObjectId?: string;
  theme: "light" | "dark";
  uiFontPreset?: UiFontPreset;
  onOpenObject: (objectId: string, opts?: { newTab?: boolean; sidePanel?: boolean }) => void;
  onToast: (msg: string, kind?: "info" | "success" | "error") => void;
}

interface SimNode {
  id: string;
  label: string;
  kind: string;
  typeId: string;
  typeName: string;
  color: string;
  degree: number;
  createdAt: string;
  x: number;
  y: number;
  vx: number;
  vy: number;
}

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
  const [hiddenTypes, setHiddenTypes] = useState<Set<string>>(new Set());
  const [timelineProgress, setTimelineProgress] = useState(100);
  const [playing, setPlaying] = useState(false);

  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const nodesRef = useRef<SimNode[]>([]);
  const camRef = useRef({ x: 0, y: 0, zoom: 1 });
  const hoverRef = useRef<string | null>(null);
  const dragNodeRef = useRef<SimNode | null>(null);
  const panRef = useRef<{ active: boolean; sx: number; sy: number; cx: number; cy: number }>({
    active: false,
    sx: 0,
    sy: 0,
    cx: 0,
    cy: 0,
  });

  // Simulation convergence & on-demand render wake control (zero CPU when settled!)
  const rafIdRef = useRef<number | null>(null);
  const physicsActiveRef = useRef<boolean>(true);
  const settleFramesRef = useRef<number>(0);
  const wakeRef = useRef<(reheatPhysics?: boolean) => void>(() => {});
  const graphSeqRef = useRef<number>(0);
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

  const wake = useCallback((reheatPhysics = false) => {
    wakeRef.current(reheatPhysics);
  }, []);

  useEffect(() => {
    const seq = ++graphSeqRef.current;
    api
      .getGraph(bootstrap.activeSpace.id, centerObjectId ?? null, includeTags, includeDaily)
      .then((g) => {
        if (graphSeqRef.current !== seq) return;
        setPayload(g);
        const radius = Math.max(120, Math.min(280, g.nodes.length * 14));
        nodesRef.current = g.nodes.map((n, i) => {
          const angle = (i / Math.max(1, g.nodes.length)) * Math.PI * 2;
          return {
            ...n,
            x: n.id === centerObjectId ? 0 : Math.cos(angle) * radius + (Math.random() - 0.5) * 30,
            y: n.id === centerObjectId ? 0 : Math.sin(angle) * radius + (Math.random() - 0.5) * 30,
            vx: 0,
            vy: 0,
          };
        });
        wake(true);
      })
      .catch((e) => {
        if (graphSeqRef.current === seq) onToast(extractErrorMessage(e), "error");
      });
  }, [bootstrap.activeSpace.id, centerObjectId, includeTags, includeDaily, wake, onToast]);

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

  // Wake canvas without tearing down ResizeObserver or resetting physics on timelapse/theme changes
  useEffect(() => {
    wake(true);
  }, [payload, hiddenTypes, wake]);

  useEffect(() => {
    wake(playing);
  }, [timelineProgress, playing, theme, uiFontPreset, centerObjectId, wake]);

  // Physics + On-Demand Canvas Render Loop (mounted once; automatically sleeps once kinetic energy converges!)
  useEffect(() => {
    let alive = true;
    const MAX_REPULSE_DIST_SQ = 460 * 460;

    const syncCanvasSize = () => {
      const canvas = canvasRef.current;
      if (!canvas) return;
      const rect = canvas.getBoundingClientRect();
      canvasSizeRef.current = { width: rect.width, height: rect.height };
    };

    const renderFrame = (runPhysics: boolean): boolean => {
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

      const {
        payload: curPayload,
        hiddenTypes: curHiddenTypes,
        timelineProgress: curTimeline,
        theme: curTheme,
        uiFontPreset: curFont,
        centerObjectId: curCenterId,
        playing: curPlaying,
      } = renderStateRef.current;

      const allNodes = nodesRef.current;
      const visibleLimit = Math.max(1, Math.ceil((allNodes.length * curTimeline) / 100));
      const activeNodes = allNodes
        .slice(0, visibleLimit)
        .filter((n) => !curHiddenTypes.has(n.typeId));
      const activeMap = new Map(activeNodes.map((n) => [n.id, n]));
      const activeEdges = curPayload.edges.filter(
        (e) => activeMap.has(e.source) && activeMap.has(e.target),
      );

      let totalSpeed = 0;
      if (runPhysics && activeNodes.length > 0) {
        for (let i = 0; i < activeNodes.length; i++) {
          const a = activeNodes[i];
          a.vx -= a.x * 0.0022;
          a.vy -= a.y * 0.0022;
          for (let j = i + 1; j < activeNodes.length; j++) {
            const b = activeNodes[j];
            const dx = a.x - b.x;
            const dy = a.y - b.y;
            const distSq = dx * dx + dy * dy + 1;
            if (distSq > MAX_REPULSE_DIST_SQ) continue;
            const dist = Math.sqrt(distSq);
            const repulse = 2600 / distSq;
            const fx = (dx / dist) * repulse;
            const fy = (dy / dist) * repulse;
            a.vx += fx;
            a.vy += fy;
            b.vx -= fx;
            b.vy -= fy;
          }
        }
        for (const e of activeEdges) {
          const a = activeMap.get(e.source);
          const b = activeMap.get(e.target);
          if (!a || !b) continue;
          const dx = b.x - a.x;
          const dy = b.y - a.y;
          const dist = Math.sqrt(dx * dx + dy * dy) || 1;
          const targetDist = 115;
          const force = (dist - targetDist) * 0.009;
          const fx = (dx / dist) * force;
          const fy = (dy / dist) * force;
          a.vx += fx;
          a.vy += fy;
          b.vx -= fx;
          b.vy -= fy;
        }
        for (const n of activeNodes) {
          if (dragNodeRef.current?.id === n.id) {
            n.vx = 0;
            n.vy = 0;
            continue;
          }
          n.vx *= 0.85;
          n.vy *= 0.85;
          n.x += n.vx;
          n.y += n.vy;
          totalSpeed += Math.abs(n.vx) + Math.abs(n.vy);
        }
      }

      // Draw
      ctx.save();
      ctx.scale(dpr, dpr);
      ctx.clearRect(0, 0, viewW, viewH);

      const cam = camRef.current;
      ctx.translate(viewW / 2 + cam.x, viewH / 2 + cam.y);
      ctx.scale(cam.zoom, cam.zoom);

      const hoveredId = hoverRef.current;
      const connectedSet = new Set<string>();
      if (hoveredId) {
        connectedSet.add(hoveredId);
        for (const e of activeEdges) {
          if (e.source === hoveredId) connectedSet.add(e.target);
          if (e.target === hoveredId) connectedSet.add(e.source);
        }
      }

      // Edges
      for (const e of activeEdges) {
        const a = activeMap.get(e.source)!;
        const b = activeMap.get(e.target)!;
        const isHi = hoveredId && (e.source === hoveredId || e.target === hoveredId);
        ctx.beginPath();
        ctx.moveTo(a.x, a.y);
        ctx.lineTo(b.x, b.y);
        ctx.strokeStyle = isHi
          ? curTheme === "dark"
            ? "rgba(91,155,248,0.88)"
            : "rgba(37,99,235,0.85)"
          : curTheme === "dark"
            ? "rgba(255,255,255,0.12)"
            : "rgba(15,23,42,0.13)";
        ctx.lineWidth = isHi ? 2 : 1.15;
        if (e.kind === "tag") ctx.setLineDash([4, 4]);
        else ctx.setLineDash([]);
        ctx.stroke();
      }
      ctx.setLineDash([]);

      // Nodes
      const fontStack = UI_FONT_STACKS[curFont];
      for (const n of activeNodes) {
        const dimmed = hoveredId !== null && !connectedSet.has(n.id);
        const radius = n.kind === "tag" ? 6 + Math.min(6, n.degree) : 8 + Math.min(12, n.degree * 1.8);
        ctx.globalAlpha = dimmed ? 0.2 : 1;

        ctx.beginPath();
        ctx.arc(n.x, n.y, radius, 0, Math.PI * 2);
        ctx.fillStyle = n.color;
        ctx.fill();

        if (n.id === hoveredId || n.id === curCenterId) {
          ctx.lineWidth = 2.5;
          ctx.strokeStyle = curTheme === "dark" ? "#ffffff" : "#1d2129";
          ctx.stroke();
        }

        // Crisp Label
        ctx.font = `${n.id === hoveredId ? "600 " : "500 "}12px ${fontStack}`;
        ctx.textAlign = "center";
        ctx.fillStyle = curTheme === "dark" ? "#eceff4" : "#1d2129";
        const label = n.label.length > 26 ? `${n.label.slice(0, 25)}…` : n.label;
        ctx.fillText(label, n.x, n.y + radius + 15);
      }
      ctx.globalAlpha = 1;
      ctx.restore();

      if (!runPhysics) return false;
      if (dragNodeRef.current || curPlaying) {
        settleFramesRef.current = 0;
        return true;
      }
      const threshold = Math.max(0.18, activeNodes.length * 0.035);
      if (totalSpeed < threshold) {
        settleFramesRef.current += 1;
      } else {
        settleFramesRef.current = 0;
      }
      // Sleep after 24 consecutive low-energy frames (0% CPU while idle!)
      return settleFramesRef.current < 24 && activeNodes.length > 0;
    };

    const tick = () => {
      rafIdRef.current = null;
      if (!alive) return;
      const keepRunning = renderFrame(physicsActiveRef.current);
      if (keepRunning) {
        rafIdRef.current = requestAnimationFrame(tick);
      } else {
        physicsActiveRef.current = false;
      }
    };

    const scheduleWake = (reheatPhysics = false) => {
      if (!alive) return;
      if (reheatPhysics) {
        physicsActiveRef.current = true;
        settleFramesRef.current = 0;
      }
      if (rafIdRef.current === null) {
        rafIdRef.current = requestAnimationFrame(tick);
      }
    };

    wakeRef.current = scheduleWake;
    syncCanvasSize();
    scheduleWake(true);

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
            scheduleWake(false);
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

  // Attach non-passive wheel listener for smooth zoom without Chromium passive warnings
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const onWheel = (e: WheelEvent) => {
      e.preventDefault();
      const factor = e.deltaY < 0 ? 1.12 : 0.89;
      camRef.current.zoom = Math.max(0.3, Math.min(3, camRef.current.zoom * factor));
      wake(false);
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
    for (const n of nodesRef.current) {
      if (hiddenTypes.has(n.typeId)) continue;
      const r = 14 + Math.min(10, n.degree * 1.6);
      if ((n.x - wx) ** 2 + (n.y - wy) ** 2 <= r * r) return n;
    }
    return null;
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
          <button
            className="icon-btn"
            onClick={() => {
              camRef.current.zoom = Math.min(2.5, camRef.current.zoom * 1.2);
              wake(false);
            }}
            title={t("graph.zoomIn")}
          >
            <ZoomIn size={14} />
          </button>
          <button
            className="icon-btn"
            onClick={() => {
              camRef.current.zoom = Math.max(0.35, camRef.current.zoom / 1.2);
              wake(false);
            }}
            title={t("graph.zoomOut")}
          >
            <ZoomOut size={14} />
          </button>
          <button
            className="icon-btn"
            onClick={() => {
              camRef.current = { x: 0, y: 0, zoom: 1 };
              wake(false);
            }}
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
            if (dragNodeRef.current) {
              dragNodeRef.current.x = w.x;
              dragNodeRef.current.y = w.y;
              wake(true);
              return;
            }
            if (panRef.current.active) {
              camRef.current.x = panRef.current.cx + (e.clientX - panRef.current.sx);
              camRef.current.y = panRef.current.cy + (e.clientY - panRef.current.sy);
              wake(false);
              return;
            }
            const hit = hitTestNode(w.x, w.y);
            const nextHover = hit ? hit.id : null;
            if (nextHover !== hoverRef.current) {
              hoverRef.current = nextHover;
              wake(false);
            }
          }}
          onMouseDown={(e) => {
            const w = screenToWorld(e.clientX, e.clientY);
            const hit = hitTestNode(w.x, w.y);
            if (hit) {
              dragNodeRef.current = hit;
              wake(true);
            } else {
              panRef.current = {
                active: true,
                sx: e.clientX,
                sy: e.clientY,
                cx: camRef.current.x,
                cy: camRef.current.y,
              };
            }
          }}
          onMouseUp={() => {
            dragNodeRef.current = null;
            panRef.current.active = false;
          }}
          onMouseLeave={() => {
            dragNodeRef.current = null;
            panRef.current.active = false;
            if (hoverRef.current !== null) {
              hoverRef.current = null;
              wake(false);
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
