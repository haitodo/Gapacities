import { describe, expect, it, vi } from "vitest";
import type { GraphEdge, GraphNode, GraphPayload } from "../../types/models";
import {
  DEFAULT_GRAPH_PHYSICS,
  buildSimEdges,
  computeFitCamera,
  initializeSimNodes,
  precomputeGraphLayout,
  stepGraphSimulation,
} from "../graphLayout";

function makeNode(
  index: number,
  overrides: Partial<GraphNode> = {},
): GraphNode {
  return {
    id: overrides.id ?? `obj-${index}`,
    label: overrides.label ?? `Note ${index}`,
    kind: overrides.kind ?? "object",
    typeId: overrides.typeId ?? (index % 3 === 0 ? "type-page" : index % 3 === 1 ? "type-weblink" : "type-daily"),
    typeName: overrides.typeName ?? "Page",
    color: overrides.color ?? "#6366f1",
    degree: overrides.degree ?? 0,
    createdAt: overrides.createdAt ?? `2026-01-${String((index % 28) + 1).padStart(2, "0")}T00:00:00Z`,
    dailyDate: overrides.dailyDate ?? null,
  };
}

/** Build a realistic PKM space graph: hubs, tag clusters, chains, and isolated notes. */
function makeRealisticSpaceGraph(objectCount: number, tagCount: number): GraphPayload {
  const nodes: GraphNode[] = [];
  const edges: GraphEdge[] = [];

  for (let i = 0; i < objectCount; i++) {
    nodes.push(makeNode(i));
  }
  for (let t = 0; t < tagCount; t++) {
    nodes.push(
      makeNode(objectCount + t, {
        id: `tag:${t}`,
        label: `#tag-${t}`,
        kind: "tag",
        typeId: "tag",
        typeName: "Tag",
        color: "#10b981",
      }),
    );
  }

  const deg = new Map<string, number>();
  const addEdge = (source: string, target: string, kind: string) => {
    edges.push({ source, target, kind });
    deg.set(source, (deg.get(source) ?? 0) + 1);
    deg.set(target, (deg.get(target) ?? 0) + 1);
  };

  // Connect ~65% of objects into several clusters + cross-links; leave ~35% isolated
  const connectedCount = Math.floor(objectCount * 0.65);
  for (let i = 1; i < connectedCount; i++) {
    // Cluster hubs at indices 0, 1, 2, ...
    const hub = i < 12 ? 0 : (i % 7);
    addEdge(`obj-${i}`, `obj-${hub}`, "mention");
    if (i > 3 && i % 4 === 0) {
      addEdge(`obj-${i}`, `obj-${i - 1}`, "mention");
    }
    if (tagCount > 0 && i % 2 === 0) {
      addEdge(`obj-${i}`, `tag:${i % tagCount}`, "tag");
    }
  }

  for (const n of nodes) {
    n.degree = deg.get(n.id) ?? 0;
  }

  return { nodes, edges };
}

describe("graphLayout", () => {
  it("handles empty and single-node graphs safely", () => {
    const empty = precomputeGraphLayout({ nodes: [], edges: [] });
    expect(empty.nodes).toHaveLength(0);
    expect(empty.remainingAlpha).toBe(0);
    expect(computeFitCamera(empty.nodes, 1000, 700)).toEqual({ x: 0, y: 0, zoom: 1 });

    const single = precomputeGraphLayout({ nodes: [makeNode(0)], edges: [] });
    expect(single.nodes).toHaveLength(1);
    expect(single.nodes[0].x).toBe(0);
    expect(single.nodes[0].y).toBe(0);
    expect(single.remainingAlpha).toBe(0);
    expect(computeFitCamera(single.nodes, 1000, 700)).toEqual({ x: 0, y: 0, zoom: 1 });
  });

  it("places large numbers of nodes without initial overlap and preserves chronological order", () => {
    const payload = makeRealisticSpaceGraph(400, 30);
    const { nodes } = initializeSimNodes(payload);

    // Must preserve original array order for time-lapse slicing
    expect(nodes.map((n) => n.id)).toEqual(payload.nodes.map((n) => n.id));

    // Check minimum pairwise distance across a sample of nodes — no cramming on a tiny circle
    let minPairDist = Infinity;
    for (let i = 0; i < nodes.length; i++) {
      expect(Number.isFinite(nodes[i].x)).toBe(true);
      expect(Number.isFinite(nodes[i].y)).toBe(true);
      for (let j = i + 1; j < nodes.length; j++) {
        const d = Math.hypot(nodes[i].x - nodes[j].x, nodes[i].y - nodes[j].y);
        if (d < minPairDist) minPairDist = d;
      }
    }
    expect(minPairDist).toBeGreaterThan(25);
  });

  it("settles a 500-node graph within the tick limit with bounded velocity and no explosion", () => {
    const payload = makeRealisticSpaceGraph(460, 40);
    // Exercise the full simulation independently of host load. The budget is tested below.
    const result = precomputeGraphLayout(payload, { timeBudgetMs: Infinity });

    expect(result.nodes).toHaveLength(500);
    expect(result.remainingAlpha).toBeLessThanOrEqual(DEFAULT_GRAPH_PHYSICS.alphaMin);

    // Verify all coordinates are finite, reasonably bounded (no slingshot explosion), and calm
    let maxRadius = 0;
    for (const n of result.nodes) {
      expect(Number.isFinite(n.x)).toBe(true);
      expect(Number.isFinite(n.y)).toBe(true);
      expect(n.vx).toBe(0);
      expect(n.vy).toBe(0);
      const r = Math.hypot(n.x, n.y);
      if (r > maxRadius) maxRadius = r;
    }
    // Gauss's Law equilibrium radius for N=500 is ~1000px; must not explode to ±5000+
    expect(maxRadius).toBeLessThan(2400);
    expect(maxRadius).toBeGreaterThan(300);

    // Running one extra post-layout step at mild alpha must produce tiny, calm motion
    const { simEdges, degrees } = buildSimEdges(result.nodes, payload.edges);
    const probe = stepGraphSimulation(result.nodes, simEdges, degrees, 0.1);
    expect(probe.maxSpeed).toBeLessThan(4);
    expect(probe.totalSpeed / result.nodes.length).toBeLessThan(0.8);
  });

  it("handles huge hub/star graphs (1 hub + 250 leaves) without oscillation or explosion", () => {
    const nodes: GraphNode[] = [makeNode(0, { id: "hub", degree: 250 })];
    const edges: GraphEdge[] = [];
    for (let i = 1; i <= 250; i++) {
      nodes.push(makeNode(i, { id: `leaf-${i}`, degree: 1 }));
      edges.push({ source: "hub", target: `leaf-${i}`, kind: "mention" });
    }

    const result = precomputeGraphLayout({ nodes, edges }, { timeBudgetMs: Infinity });
    expect(result.remainingAlpha).toBeLessThanOrEqual(DEFAULT_GRAPH_PHYSICS.alphaMin);

    const hub = result.nodes[0];
    expect(Number.isFinite(hub.x) && Number.isFinite(hub.y)).toBe(true);
    for (const n of result.nodes) {
      expect(Math.hypot(n.x, n.y)).toBeLessThan(2000);
    }
  });

  it("respects the wall-clock time budget on very large (1500-node) graphs and caps residual alpha", () => {
    const payload = makeRealisticSpaceGraph(1400, 100);
    const clock = vi.spyOn(performance, "now").mockReturnValueOnce(0).mockReturnValue(121);
    let result;
    try {
      result = precomputeGraphLayout(payload, { timeBudgetMs: 120 });
    } finally {
      clock.mockRestore();
    }

    expect(result.nodes).toHaveLength(1500);
    expect(result.ticksRun).toBe(4);
    expect(result.remainingAlpha).toBe(0.16);
    for (const n of result.nodes) {
      expect(Number.isFinite(n.x)).toBe(true);
      expect(Number.isFinite(n.y)).toBe(true);
    }
  });

  it("keeps centerObjectId pinned at the origin for local graphs", () => {
    const payload = makeRealisticSpaceGraph(25, 4);
    const centerId = "obj-0";
    const result = precomputeGraphLayout(payload, { centerObjectId: centerId });
    const center = result.nodes.find((n) => n.id === centerId)!;

    expect(center.x).toBe(0);
    expect(center.y).toBe(0);
    expect(result.remainingAlpha).toBe(0);
  });

  it("preserves existing node positions when toggling tags on/off", () => {
    const withoutTags = makeRealisticSpaceGraph(80, 0);
    const base = precomputeGraphLayout(withoutTags);
    const prevMap = new Map(base.nodes.map((n) => [n.id, { x: n.x, y: n.y }]));

    const withTags = makeRealisticSpaceGraph(80, 12);
    const updated = precomputeGraphLayout(withTags, { previousPositions: prevMap });

    // Existing objects should stay close to their prior positions instead of jumping across the screen
    let totalShift = 0;
    for (const n of updated.nodes) {
      const prev = prevMap.get(n.id);
      if (prev) {
        totalShift += Math.hypot(n.x - prev.x, n.y - prev.y);
      }
    }
    const avgShift = totalShift / 80;
    expect(avgShift).toBeLessThan(45);
  });

  it("handles coincident nodes safely without NaN or infinite loops", () => {
    const { nodes } = initializeSimNodes({
      nodes: Array.from({ length: 100 }, (_, i) => makeNode(i)),
      edges: [],
    });
    for (const node of nodes) {
      node.x = 10;
      node.y = 10;
    }
    const degrees = new Int32Array(nodes.length);

    for (let step = 0; step < 15; step++) {
      stepGraphSimulation(nodes, [], degrees, 0.8);
    }

    const uniqueCoords = new Set(nodes.map((n) => `${Math.round(n.x)},${Math.round(n.y)}`));
    expect(uniqueCoords.size).toBeGreaterThan(20);
    for (const n of nodes) {
      expect(Number.isFinite(n.x)).toBe(true);
      expect(Number.isFinite(n.y)).toBe(true);
    }
  });

  it("computes an auto-fit camera that frames both small and large graphs inside the viewport", () => {
    const small = precomputeGraphLayout(makeRealisticSpaceGraph(8, 2));
    const smallCam = computeFitCamera(small.nodes, 1000, 700);
    expect(smallCam.zoom).toBeGreaterThanOrEqual(0.5);
    expect(smallCam.zoom).toBeLessThanOrEqual(1.05);

    const large = precomputeGraphLayout(makeRealisticSpaceGraph(500, 30), { timeBudgetMs: 400 });
    const largeCam = computeFitCamera(large.nodes, 1000, 700);
    expect(largeCam.zoom).toBeGreaterThanOrEqual(0.12);
    expect(largeCam.zoom).toBeLessThan(0.6);

    // All nodes should project inside the viewport (with padding margin)
    for (const n of large.nodes) {
      const sx = 500 + largeCam.x + n.x * largeCam.zoom;
      const sy = 350 + largeCam.y + n.y * largeCam.zoom;
      expect(sx).toBeGreaterThanOrEqual(30);
      expect(sx).toBeLessThanOrEqual(970);
      expect(sy).toBeGreaterThanOrEqual(30);
      expect(sy).toBeLessThanOrEqual(670);
    }
  });

  it("handles 500 completely isolated nodes cleanly without clumping or scattering", () => {
    const nodes = Array.from({ length: 500 }, (_, i) => makeNode(i));
    const result = precomputeGraphLayout({ nodes, edges: [] }, { timeBudgetMs: Infinity });

    expect(result.remainingAlpha).toBe(0);
    let maxR = 0;
    for (const n of result.nodes) {
      const r = Math.hypot(n.x, n.y);
      if (r > maxR) maxR = r;
    }
    expect(maxR).toBeGreaterThan(600);
    expect(maxR).toBeLessThan(1800);
  });

  it("keeps distant nodes calm during interactive drag of a single node", () => {
    const payload = makeRealisticSpaceGraph(200, 15);
    const result = precomputeGraphLayout(payload, { timeBudgetMs: 400 });
    const { simEdges, degrees } = buildSimEdges(result.nodes, payload.edges);

    const dragged = result.nodes[10];
    const targetX = dragged.x + 120;
    const targetY = dragged.y + 80;

    // Pick unrelated distant nodes far from both start and destination of the dragged node
    const distantSnapshots = result.nodes
      .filter(
        (n) =>
          n.degree === 0 &&
          Math.hypot(n.x - dragged.x, n.y - dragged.y) > 350 &&
          Math.hypot(n.x - targetX, n.y - targetY) > 350,
      )
      .map((n) => ({ node: n, x: n.x, y: n.y }));

    expect(distantSnapshots.length).toBeGreaterThan(20);

    dragged.x = targetX;
    dragged.y = targetY;

    for (let i = 0; i < 15; i++) {
      stepGraphSimulation(result.nodes, simEdges, degrees, 0.1, { dragNodeId: dragged.id });
    }

    expect(dragged.x).toBe(targetX);
    expect(dragged.y).toBe(targetY);

    let maxDistantShift = 0;
    let totalDistantShift = 0;
    for (const snap of distantSnapshots) {
      const shift = Math.hypot(snap.node.x - snap.x, snap.node.y - snap.y);
      totalDistantShift += shift;
      if (shift > maxDistantShift) maxDistantShift = shift;
    }
    const avgDistantShift = totalDistantShift / distantSnapshots.length;
    expect(avgDistantShift).toBeLessThan(6);
    expect(maxDistantShift).toBeLessThan(15);
  });
});
