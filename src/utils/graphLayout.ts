import type { GraphEdge, GraphNode, GraphPayload } from "../types/models";

export interface SimNode extends GraphNode {
  x: number;
  y: number;
  vx: number;
  vy: number;
}

export interface GraphCamera {
  x: number;
  y: number;
  zoom: number;
}

export interface SimEdge {
  sourceIdx: number;
  targetIdx: number;
  kind: string;
}

export interface GraphPhysicsConfig {
  /** Repulsion constant Q in softened 1/r force: F = Q * d / (d^2 + softening^2). */
  repulsion: number;
  /** Plummer softening distance (px) preventing singularities at short range. */
  softening: number;
  /** Linear centering gravity k_g. Equilibrium radius R = sqrt(N * Q / k_g). */
  gravity: number;
  /** Base link spring strength (normalized by min degree to prevent hub instability). */
  linkStrength: number;
  /** Rest length for object-to-object links (px). */
  objectLinkDist: number;
  /** Rest length for tag links (px). */
  tagLinkDist: number;
  /** Velocity retention multiplier per tick (0..1). Lower = stronger damping. */
  velocityRetention: number;
  /** Minimum alpha threshold below which simulation is considered settled. */
  alphaMin: number;
  /** Maximum displacement per tick (px) at alpha = 1. */
  maxStepAtFullAlpha: number;
}

export const DEFAULT_GRAPH_PHYSICS: GraphPhysicsConfig = {
  repulsion: 140,
  softening: 26,
  gravity: 0.07,
  linkStrength: 0.36,
  objectLinkDist: 108,
  tagLinkDist: 86,
  velocityRetention: 0.56,
  alphaMin: 0.008,
  maxStepAtFullAlpha: 32,
};

const GOLDEN_ANGLE = Math.PI * (3 - Math.sqrt(5));
const BARNES_HUT_THRESHOLD = 64;
// theta <= 1 / sqrt(2) guarantees no ancestor cell containing a node can pass the far-field check.
const BARNES_HUT_THETA_SQ = 0.49;
const MAX_QUAD_DEPTH = 18;

export function getGraphNodeRadius(node: Pick<GraphNode, "kind" | "degree">): number {
  return node.kind === "tag"
    ? 6 + Math.min(6, node.degree)
    : 8 + Math.min(12, node.degree * 1.8);
}

/**
 * Reusable flat-array Barnes-Hut Quadtree for O(N log N) many-body repulsion
 * with zero per-node object allocations during pre-layout ticks.
 */
class BarnesHutTree {
  private capacity = 0;
  private count = 0;
  private x0 = new Float64Array(0);
  private y0 = new Float64Array(0);
  private size = new Float64Array(0);
  private mass = new Float64Array(0);
  private cx = new Float64Array(0);
  private cy = new Float64Array(0);
  /** -1 = empty leaf, >= 0 = single body index, -2 = internal node, -3 = multi-body leaf at MAX_QUAD_DEPTH */
  private body = new Int32Array(0);
  private firstChild = new Int32Array(0);
  private stack = new Int32Array(128);

  private ensureCapacity(needed: number): void {
    if (needed <= this.capacity) return;
    let nextCap = Math.max(256, this.capacity || 256);
    while (nextCap < needed) nextCap *= 2;

    const growF64 = (arr: Float64Array) => {
      const next = new Float64Array(nextCap);
      next.set(arr);
      return next;
    };
    const growI32 = (arr: Int32Array) => {
      const next = new Int32Array(nextCap);
      next.set(arr);
      return next;
    };

    this.x0 = growF64(this.x0);
    this.y0 = growF64(this.y0);
    this.size = growF64(this.size);
    this.mass = growF64(this.mass);
    this.cx = growF64(this.cx);
    this.cy = growF64(this.cy);
    this.body = growI32(this.body);
    this.firstChild = growI32(this.firstChild);
    this.capacity = nextCap;
  }

  private allocCell(x0: number, y0: number, size: number): number {
    const idx = this.count++;
    this.ensureCapacity(this.count);
    this.x0[idx] = x0;
    this.y0[idx] = y0;
    this.size[idx] = size;
    this.mass[idx] = 0;
    this.cx[idx] = 0;
    this.cy[idx] = 0;
    this.body[idx] = -1;
    this.firstChild[idx] = -1;
    return idx;
  }

  private subdivide(parent: number): number {
    const fc = this.count;
    this.ensureCapacity(fc + 4);
    this.count = fc + 4;
    const half = this.size[parent] * 0.5;
    const px0 = this.x0[parent];
    const py0 = this.y0[parent];

    for (let q = 0; q < 4; q++) {
      const idx = fc + q;
      this.x0[idx] = px0 + (q & 1 ? half : 0);
      this.y0[idx] = py0 + (q & 2 ? half : 0);
      this.size[idx] = half;
      this.mass[idx] = 0;
      this.cx[idx] = 0;
      this.cy[idx] = 0;
      this.body[idx] = -1;
      this.firstChild[idx] = -1;
    }

    this.body[parent] = -2;
    this.firstChild[parent] = fc;
    return fc;
  }

  build(nodes: SimNode[]): void {
    const n = nodes.length;
    this.count = 0;
    if (n === 0) return;

    let minX = Infinity;
    let maxX = -Infinity;
    let minY = Infinity;
    let maxY = -Infinity;
    for (let i = 0; i < n; i++) {
      const x = nodes[i].x;
      const y = nodes[i].y;
      if (x < minX) minX = x;
      if (x > maxX) maxX = x;
      if (y < minY) minY = y;
      if (y > maxY) maxY = y;
    }

    const span = Math.max(maxX - minX, maxY - minY, 1) + 4;
    const midX = (minX + maxX) * 0.5;
    const midY = (minY + maxY) * 0.5;
    this.allocCell(midX - span * 0.5, midY - span * 0.5, span);

    for (let i = 0; i < n; i++) {
      this.insert(i, nodes[i].x, nodes[i].y, nodes);
    }

    for (let c = 0; c < this.count; c++) {
      const m = this.mass[c];
      if (m > 0) {
        this.cx[c] /= m;
        this.cy[c] /= m;
      }
    }
  }

  private insert(bodyIdx: number, bx: number, by: number, nodes: SimNode[]): void {
    let cell = 0;
    let depth = 0;

    while (true) {
      const existing = this.body[cell];
      if (existing === -1) {
        this.body[cell] = bodyIdx;
        this.mass[cell] = 1;
        this.cx[cell] = bx;
        this.cy[cell] = by;
        return;
      }

      if (existing === -3 || depth >= MAX_QUAD_DEPTH) {
        this.body[cell] = -3;
        this.mass[cell] += 1;
        this.cx[cell] += bx;
        this.cy[cell] += by;
        return;
      }

      if (existing === -2) {
        this.mass[cell] += 1;
        this.cx[cell] += bx;
        this.cy[cell] += by;
        const half = this.size[cell] * 0.5;
        const quad = (bx >= this.x0[cell] + half ? 1 : 0) | (by >= this.y0[cell] + half ? 2 : 0);
        cell = this.firstChild[cell] + quad;
        depth += 1;
        continue;
      }

      // Occupied single-body leaf: subdivide and push existing body down one level.
      const fc = this.subdivide(cell);
      const ex = nodes[existing].x;
      const ey = nodes[existing].y;
      const half = this.size[cell] * 0.5;
      const eQuad = (ex >= this.x0[cell] + half ? 1 : 0) | (ey >= this.y0[cell] + half ? 2 : 0);
      const eChild = fc + eQuad;
      this.body[eChild] = existing;
      this.mass[eChild] = 1;
      this.cx[eChild] = ex;
      this.cy[eChild] = ey;

      this.mass[cell] += 1;
      this.cx[cell] += bx;
      this.cy[cell] += by;

      const bQuad = (bx >= this.x0[cell] + half ? 1 : 0) | (by >= this.y0[cell] + half ? 2 : 0);
      cell = fc + bQuad;
      depth += 1;
    }
  }

  applyRepulsion(
    nodes: SimNode[],
    radii: Float64Array,
    alpha: number,
    repulsion: number,
    softeningSq: number,
  ): void {
    if (this.count === 0) return;
    const repAlpha = repulsion * alpha;
    const collideFactor = 0.28 * alpha;
    const stack = this.stack;

    for (let i = 0; i < nodes.length; i++) {
      const node = nodes[i];
      const nx = node.x;
      const ny = node.y;
      const nr = radii[i];
      let fx = 0;
      let fy = 0;

      let sp = 0;
      stack[sp++] = 0;

      while (sp > 0) {
        const cell = stack[--sp];
        const m = this.mass[cell];
        if (m === 0) continue;

        const b = this.body[cell];
        if (b === i) continue;

        const dx = nx - this.cx[cell];
        const dy = ny - this.cy[cell];
        const distSq = dx * dx + dy * dy;

        if (b >= 0) {
          if (distSq < 1e-4) {
            const angle = ((i * 73 + b * 37) % 360) * (Math.PI / 180);
            const kick = 1.5 * alpha;
            fx += Math.cos(angle) * kick;
            fy += Math.sin(angle) * kick;
          } else {
            const inv = repAlpha / (distSq + softeningSq);
            fx += dx * inv;
            fy += dy * inv;

            const minSep = nr + radii[b] + 10;
            if (distSq < minSep * minSep) {
              const dist = Math.sqrt(distSq);
              const push = ((minSep - dist) / dist) * collideFactor;
              fx += dx * push;
              fy += dy * push;
            }
          }
          continue;
        }

        if (b === -3) {
          const cellSize = this.size[cell];
          const inCell =
            nx >= this.x0[cell] &&
            nx <= this.x0[cell] + cellSize &&
            ny >= this.y0[cell] &&
            ny <= this.y0[cell] + cellSize;
          const otherMass = Math.max(0, m - (inCell ? 1 : 0));
          if (otherMass > 0) {
            if (distSq < 1e-4) {
              const angle = i * GOLDEN_ANGLE;
              const kick = 1.8 * alpha;
              fx += Math.cos(angle) * kick;
              fy += Math.sin(angle) * kick;
            } else {
              const inv = (repAlpha * otherMass) / (distSq + softeningSq);
              fx += dx * inv;
              fy += dy * inv;
            }
          }
          continue;
        }

        // Internal cell (b === -2)
        const s = this.size[cell];
        if (s * s < BARNES_HUT_THETA_SQ * distSq) {
          const inv = (repAlpha * m) / (distSq + softeningSq);
          fx += dx * inv;
          fy += dy * inv;
        } else {
          const fc = this.firstChild[cell];
          if (this.mass[fc] > 0) stack[sp++] = fc;
          if (this.mass[fc + 1] > 0) stack[sp++] = fc + 1;
          if (this.mass[fc + 2] > 0) stack[sp++] = fc + 2;
          if (this.mass[fc + 3] > 0) stack[sp++] = fc + 3;
        }
      }

      node.vx += fx;
      node.vy += fy;
    }
  }
}

const sharedTree = new BarnesHutTree();

/**
 * Compile string-keyed GraphEdges into dense index-based edges and per-node degree counts
 * for fast simulation ticks.
 */
export function buildSimEdges(
  nodes: SimNode[],
  edges: GraphEdge[],
): { simEdges: SimEdge[]; degrees: Int32Array } {
  const indexById = new Map<string, number>();
  for (let i = 0; i < nodes.length; i++) {
    indexById.set(nodes[i].id, i);
  }
  const degrees = new Int32Array(nodes.length);
  const simEdges: SimEdge[] = [];
  for (let i = 0; i < edges.length; i++) {
    const e = edges[i];
    const sourceIdx = indexById.get(e.source);
    const targetIdx = indexById.get(e.target);
    if (sourceIdx === undefined || targetIdx === undefined || sourceIdx === targetIdx) continue;
    simEdges.push({ sourceIdx, targetIdx, kind: e.kind });
    degrees[sourceIdx] += 1;
    degrees[targetIdx] += 1;
  }
  return { simEdges, degrees };
}

/**
 * Compute deterministic, topology-aware, Gauss-Law-balanced Phyllotaxis initial positions.
 *
 * - Connected components are ordered largest-first, traversed via BFS from each component's
 *   highest-degree hub so linked nodes start adjacent to their neighbors.
 * - Isolated (degree-0) nodes are grouped by object type in the outer spiral band.
 * - Radial spacing matches the 2D 1/r-repulsion + linear-gravity equilibrium R = sqrt((Q/k_g) * N),
 *   preventing any initial outward explosion or inward collapse regardless of node count.
 * - Preserves `previousPositions` when provided (e.g., when toggling tags/daily notes).
 */
export function initializeSimNodes(
  payload: GraphPayload,
  opts: {
    centerObjectId?: string;
    previousPositions?: Map<string, { x: number; y: number }>;
    config?: GraphPhysicsConfig;
  } = {},
): { nodes: SimNode[]; preservedRatio: number } {
  const cfg = opts.config ?? DEFAULT_GRAPH_PHYSICS;
  const { centerObjectId, previousPositions } = opts;
  const rawNodes = payload.nodes;
  const n = rawNodes.length;
  if (n === 0) return { nodes: [], preservedRatio: 0 };

  const idToIdx = new Map<string, number>();
  const adj: number[][] = Array.from({ length: n }, () => []);
  for (let i = 0; i < n; i++) {
    idToIdx.set(rawNodes[i].id, i);
  }
  for (let i = 0; i < payload.edges.length; i++) {
    const e = payload.edges[i];
    const a = idToIdx.get(e.source);
    const b = idToIdx.get(e.target);
    if (a !== undefined && b !== undefined && a !== b) {
      adj[a].push(b);
      adj[b].push(a);
    }
  }

  // Build topology-aware spiral placement order (without changing `rawNodes` chronological order!).
  const visited = new Uint8Array(n);
  const connectedComponents: number[][] = [];
  const isolatedIndices: number[] = [];

  // If local graph has a center object, BFS from it first so it anchors at (0, 0).
  const centerIdx = centerObjectId ? idToIdx.get(centerObjectId) : undefined;
  if (centerIdx !== undefined) {
    const comp: number[] = [];
    const queue: number[] = [centerIdx];
    visited[centerIdx] = 1;
    let head = 0;
    while (head < queue.length) {
      const cur = queue[head++];
      comp.push(cur);
      const neighbors = adj[cur].slice().sort((a, b) => adj[b].length - adj[a].length || a - b);
      for (let k = 0; k < neighbors.length; k++) {
        const nb = neighbors[k];
        if (!visited[nb]) {
          visited[nb] = 1;
          queue.push(nb);
        }
      }
    }
    connectedComponents.push(comp);
  }

  // Order remaining candidates by degree descending so BFS starts from each component's primary hub.
  const byDegreeDesc = Array.from({ length: n }, (_, i) => i).sort(
    (a, b) => adj[b].length - adj[a].length || a - b,
  );

  for (let k = 0; k < n; k++) {
    const start = byDegreeDesc[k];
    if (visited[start]) continue;
    if (adj[start].length === 0) {
      visited[start] = 1;
      isolatedIndices.push(start);
      continue;
    }
    const comp: number[] = [];
    const queue: number[] = [start];
    visited[start] = 1;
    let head = 0;
    while (head < queue.length) {
      const cur = queue[head++];
      comp.push(cur);
      const neighbors = adj[cur].slice().sort((a, b) => adj[b].length - adj[a].length || a - b);
      for (let m = 0; m < neighbors.length; m++) {
        const nb = neighbors[m];
        if (!visited[nb]) {
          visited[nb] = 1;
          queue.push(nb);
        }
      }
    }
    connectedComponents.push(comp);
  }

  // Keep local center component first; sort other components largest-first.
  if (connectedComponents.length > 1) {
    const headComp = centerIdx !== undefined ? connectedComponents.shift()! : null;
    connectedComponents.sort((a, b) => b.length - a.length);
    if (headComp) connectedComponents.unshift(headComp);
  }

  // Group isolated nodes by typeId so same-type items sit cleanly together on the outer ring.
  isolatedIndices.sort((a, b) => {
    const cmp = rawNodes[a].typeId.localeCompare(rawNodes[b].typeId);
    return cmp !== 0 ? cmp : a - b;
  });

  const placementOrder: number[] = [];
  for (let c = 0; c < connectedComponents.length; c++) {
    const comp = connectedComponents[c];
    for (let j = 0; j < comp.length; j++) {
      placementOrder.push(comp[j]);
    }
  }
  for (let j = 0; j < isolatedIndices.length; j++) {
    placementOrder.push(isolatedIndices[j]);
  }

  // Equilibrium scale factor from 2D Gauss's Law: r(k) = sqrt((Q / k_g) * (k + 0.5))
  // Slightly tighter (0.9x) so connected springs gently pull in rather than stretch out.
  const radialScale = Math.sqrt(cfg.repulsion / cfg.gravity) * 0.9;

  const spiralX = new Float64Array(n);
  const spiralY = new Float64Array(n);
  for (let rank = 0; rank < n; rank++) {
    const idx = placementOrder[rank];
    if (idx === centerIdx) {
      spiralX[idx] = 0;
      spiralY[idx] = 0;
      continue;
    }
    const r = radialScale * Math.sqrt(rank + 0.6);
    const theta = rank * GOLDEN_ANGLE;
    spiralX[idx] = Math.cos(theta) * r;
    spiralY[idx] = Math.sin(theta) * r;
  }

  // Preserve previous positions if available (incremental filter/toggle update)
  const hasPrev = Boolean(previousPositions && previousPositions.size > 0);
  let preservedCount = 0;
  const placedX = new Float64Array(n);
  const placedY = new Float64Array(n);
  const isPreserved = new Uint8Array(n);

  if (hasPrev && previousPositions) {
    for (let i = 0; i < n; i++) {
      const prev = previousPositions.get(rawNodes[i].id);
      if (prev && Number.isFinite(prev.x) && Number.isFinite(prev.y)) {
        placedX[i] = prev.x;
        placedY[i] = prev.y;
        isPreserved[i] = 1;
        preservedCount += 1;
      }
    }
  }

  const useIncremental = preservedCount > 0 && preservedCount >= Math.min(3, n * 0.25);

  const simNodes: SimNode[] = new Array(n);
  for (let i = 0; i < n; i++) {
    let x: number;
    let y: number;

    if (useIncremental && isPreserved[i]) {
      x = placedX[i];
      y = placedY[i];
    } else if (useIncremental) {
      // Place newly added node near the centroid of its already-placed neighbors (if any)
      let sx = 0;
      let sy = 0;
      let cnt = 0;
      const neighbors = adj[i];
      for (let k = 0; k < neighbors.length; k++) {
        const nb = neighbors[k];
        if (isPreserved[nb]) {
          sx += placedX[nb];
          sy += placedY[nb];
          cnt += 1;
        }
      }
      if (cnt > 0) {
        const angle = i * GOLDEN_ANGLE;
        const offset = 42 + (i % 5) * 8;
        x = sx / cnt + Math.cos(angle) * offset;
        y = sy / cnt + Math.sin(angle) * offset;
      } else {
        x = spiralX[i];
        y = spiralY[i];
      }
    } else {
      x = spiralX[i];
      y = spiralY[i];
    }

    simNodes[i] = {
      ...rawNodes[i],
      x,
      y,
      vx: 0,
      vy: 0,
    };
  }

  return {
    nodes: simNodes,
    preservedRatio: n > 0 ? preservedCount / n : 0,
  };
}

export interface StepResult {
  totalSpeed: number;
  maxSpeed: number;
}

/**
 * Advance the force-directed simulation by a single damped, velocity-clamped step.
 */
export function stepGraphSimulation(
  nodes: SimNode[],
  simEdges: SimEdge[],
  degrees: Int32Array,
  alpha: number,
  opts: {
    pinnedNodeId?: string | null;
    dragNodeId?: string | null;
    config?: GraphPhysicsConfig;
  } = {},
): StepResult {
  const n = nodes.length;
  if (n === 0 || alpha <= 0) return { totalSpeed: 0, maxSpeed: 0 };

  const cfg = opts.config ?? DEFAULT_GRAPH_PHYSICS;
  const softeningSq = cfg.softening * cfg.softening;
  const radii = new Float64Array(n);
  for (let i = 0; i < n; i++) {
    radii[i] = getGraphNodeRadius(nodes[i]);
  }

  // 1. Center gravity (balances 2D 1/r repulsion uniformly)
  const gravAlpha = cfg.gravity * alpha;
  for (let i = 0; i < n; i++) {
    const node = nodes[i];
    node.vx -= node.x * gravAlpha;
    node.vy -= node.y * gravAlpha;
  }

  // 2. Many-body repulsion + soft collision avoidance
  if (n <= BARNES_HUT_THRESHOLD) {
    const repAlpha = cfg.repulsion * alpha;
    const collideFactor = 0.28 * alpha;
    for (let i = 0; i < n; i++) {
      const a = nodes[i];
      const ar = radii[i];
      for (let j = i + 1; j < n; j++) {
        const b = nodes[j];
        const dx = a.x - b.x;
        const dy = a.y - b.y;
        const distSq = dx * dx + dy * dy;

        if (distSq < 1e-4) {
          const angle = ((i * 73 + j * 37) % 360) * (Math.PI / 180);
          const kick = 1.5 * alpha;
          const fx = Math.cos(angle) * kick;
          const fy = Math.sin(angle) * kick;
          a.vx += fx;
          a.vy += fy;
          b.vx -= fx;
          b.vy -= fy;
          continue;
        }

        const inv = repAlpha / (distSq + softeningSq);
        let fx = dx * inv;
        let fy = dy * inv;

        const minSep = ar + radii[j] + 10;
        if (distSq < minSep * minSep) {
          const dist = Math.sqrt(distSq);
          const push = ((minSep - dist) / dist) * collideFactor;
          fx += dx * push;
          fy += dy * push;
        }

        a.vx += fx;
        a.vy += fy;
        b.vx -= fx;
        b.vy -= fy;
      }
    }
  } else {
    sharedTree.build(nodes);
    sharedTree.applyRepulsion(nodes, radii, alpha, cfg.repulsion, softeningSq);
  }

  // 3. Degree-normalized link spring forces (stable even for 100+ degree hubs)
  for (let i = 0; i < simEdges.length; i++) {
    const e = simEdges[i];
    const a = nodes[e.sourceIdx];
    const b = nodes[e.targetIdx];
    const dx = b.x + b.vx - a.x - a.vx;
    const dy = b.y + b.vy - a.y - a.vy;
    const dist = Math.hypot(dx, dy) || 1;
    const targetDist = e.kind === "tag" ? cfg.tagLinkDist : cfg.objectLinkDist;

    const degA = Math.max(1, degrees[e.sourceIdx]);
    const degB = Math.max(1, degrees[e.targetIdx]);
    const strength = cfg.linkStrength / Math.min(degA, degB);
    const l = ((dist - targetDist) / dist) * alpha * strength;
    const bias = degA / (degA + degB);

    const fbx = dx * l * bias;
    const fby = dy * l * bias;
    const fax = dx * l * (1 - bias);
    const fay = dy * l * (1 - bias);

    b.vx -= fbx;
    b.vy -= fby;
    a.vx += fax;
    a.vy += fay;
  }

  // 4. Velocity damping, strict displacement clamping, and position integration
  const maxStep = Math.max(1.5, cfg.maxStepAtFullAlpha * Math.max(alpha, 0.15));
  const maxStepSq = maxStep * maxStep;
  const retention = cfg.velocityRetention;
  const pinnedId = opts.pinnedNodeId ?? null;
  const dragId = opts.dragNodeId ?? null;

  let totalSpeed = 0;
  let maxSpeed = 0;

  for (let i = 0; i < n; i++) {
    const node = nodes[i];
    if (node.id === dragId) {
      node.vx = 0;
      node.vy = 0;
      continue;
    }
    if (node.id === pinnedId) {
      node.x = 0;
      node.y = 0;
      node.vx = 0;
      node.vy = 0;
      continue;
    }

    let vx = node.vx * retention;
    let vy = node.vy * retention;
    const speedSq = vx * vx + vy * vy;
    let speed = Math.sqrt(speedSq);
    if (speedSq > maxStepSq && speed > 0) {
      const scale = maxStep / speed;
      vx *= scale;
      vy *= scale;
      speed = maxStep;
    }

    node.vx = vx;
    node.vy = vy;
    node.x += vx;
    node.y += vy;

    totalSpeed += speed;
    if (speed > maxSpeed) maxSpeed = speed;
  }

  return { totalSpeed, maxSpeed };
}

export interface PrecomputeLayoutResult {
  nodes: SimNode[];
  remainingAlpha: number;
  ticksRun: number;
  elapsedMs: number;
}

/**
 * Synchronously compute a clean, settled layout before the first paint so opening
 * the Graph View presents a calm, immediately interactive graph even with 100s–1000s of objects.
 */
export function precomputeGraphLayout(
  payload: GraphPayload,
  opts: {
    centerObjectId?: string;
    previousPositions?: Map<string, { x: number; y: number }>;
    maxTicks?: number;
    timeBudgetMs?: number;
    config?: GraphPhysicsConfig;
  } = {},
): PrecomputeLayoutResult {
  const startTime = typeof performance !== "undefined" ? performance.now() : Date.now();
  const cfg = opts.config ?? DEFAULT_GRAPH_PHYSICS;

  const { nodes, preservedRatio } = initializeSimNodes(payload, {
    centerObjectId: opts.centerObjectId,
    previousPositions: opts.previousPositions,
    config: cfg,
  });

  if (nodes.length <= 1) {
    if (nodes.length === 1) {
      nodes[0].x = 0;
      nodes[0].y = 0;
      nodes[0].vx = 0;
      nodes[0].vy = 0;
    }
    const end = typeof performance !== "undefined" ? performance.now() : Date.now();
    return { nodes, remainingAlpha: 0, ticksRun: 0, elapsedMs: end - startTime };
  }

  const { simEdges, degrees } = buildSimEdges(nodes, payload.edges);

  // If almost all nodes were preserved from the previous view (e.g. toggling tags off/on),
  // run only a short gentle settle so existing nodes barely shift.
  const incremental = preservedRatio >= 0.5;
  const maxTicks = opts.maxTicks ?? (incremental ? 45 : 160);
  const timeBudgetMs = opts.timeBudgetMs ?? 120;

  let alpha = incremental ? 0.32 : 1.0;
  // Smooth geometric cooling schedule (higher productive alpha in early ticks for true equilibrium)
  const targetEndAlpha = incremental ? cfg.alphaMin : 0.015;
  const decay = 1 - Math.pow(targetEndAlpha / alpha, 1 / Math.max(1, maxTicks));

  let ticksRun = 0;
  let consecutiveCalm = 0;

  for (let tick = 0; tick < maxTicks; tick++) {
    const res = stepGraphSimulation(nodes, simEdges, degrees, alpha, {
      pinnedNodeId: opts.centerObjectId ?? null,
      config: cfg,
    });
    ticksRun += 1;

    // Normalize speed by alpha so early-stop triggers only at true mechanical equilibrium
    const norm = Math.max(alpha, 0.15);
    if (res.totalSpeed / (nodes.length * norm) < 0.18 && res.maxSpeed / norm < 1.0) {
      consecutiveCalm += 1;
      if (consecutiveCalm >= 6) {
        alpha = 0;
        break;
      }
    } else {
      consecutiveCalm = 0;
    }

    alpha *= 1 - decay;

    if (alpha <= cfg.alphaMin) {
      alpha = 0;
      break;
    }

    // Check wall-clock budget periodically so massive graphs never freeze the UI thread
    if ((tick & 3) === 3) {
      const now = typeof performance !== "undefined" ? performance.now() : Date.now();
      if (now - startTime >= timeBudgetMs) {
        break;
      }
    }
  }

  // Zero out residual velocity once pre-layout finishes within budget so the initial frame is 100% still.
  if (alpha <= targetEndAlpha * 1.05 || alpha <= cfg.alphaMin) {
    alpha = 0;
    for (let i = 0; i < nodes.length; i++) {
      nodes[i].vx = 0;
      nodes[i].vy = 0;
    }
  } else {
    // Cap any remaining post-budget alpha so remaining ticks finish gently without jumping.
    alpha = Math.min(alpha, 0.16);
    for (let i = 0; i < nodes.length; i++) {
      nodes[i].vx *= 0.25;
      nodes[i].vy *= 0.25;
    }
  }

  const endTime = typeof performance !== "undefined" ? performance.now() : Date.now();
  return {
    nodes,
    remainingAlpha: alpha,
    ticksRun,
    elapsedMs: endTime - startTime,
  };
}

/**
 * Compute camera translation & zoom to frame all given nodes neatly within the viewport.
 */
export function computeFitCamera(
  nodes: ReadonlyArray<Pick<SimNode, "x" | "y" | "kind" | "degree">>,
  viewWidth: number,
  viewHeight: number,
  opts: { padding?: number; minZoom?: number; maxZoom?: number } = {},
): GraphCamera {
  if (nodes.length === 0 || viewWidth <= 0 || viewHeight <= 0) {
    return { x: 0, y: 0, zoom: 1 };
  }

  const padding = opts.padding ?? 64;
  const minZoom = opts.minZoom ?? 0.12;
  const maxZoom = opts.maxZoom ?? 1.05;

  if (nodes.length === 1) {
    return { x: -nodes[0].x || 0, y: -nodes[0].y || 0, zoom: 1 };
  }

  let minX = Infinity;
  let maxX = -Infinity;
  let minY = Infinity;
  let maxY = -Infinity;
  for (let i = 0; i < nodes.length; i++) {
    const n = nodes[i];
    const r = getGraphNodeRadius(n);
    if (n.x - r < minX) minX = n.x - r;
    if (n.x + r > maxX) maxX = n.x + r;
    if (n.y - r < minY) minY = n.y - r;
    if (n.y + r + 18 > maxY) maxY = n.y + r + 18;
  }

  const spanX = Math.max(80, maxX - minX);
  const spanY = Math.max(80, maxY - minY);
  const availW = Math.max(120, viewWidth - padding * 2);
  const availH = Math.max(120, viewHeight - padding * 2);

  const rawZoom = Math.min(availW / spanX, availH / spanY);
  const zoom = Math.max(minZoom, Math.min(maxZoom, rawZoom));
  const centerX = (minX + maxX) * 0.5;
  const centerY = (minY + maxY) * 0.5;

  return {
    x: -centerX * zoom || 0,
    y: -centerY * zoom || 0,
    zoom,
  };
}
