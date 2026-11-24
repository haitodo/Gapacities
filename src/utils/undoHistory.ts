export type HistoryEditKind = "typing" | "structural";

export interface HistoryStack<T> {
  past: T[];
  present: T;
  future: T[];
  lastPushAt: number;
  burstStartAt: number;
  lastKind: HistoryEditKind;
}

export function createHistory<T>(initial: T): HistoryStack<T> {
  return {
    past: [],
    present: initial,
    future: [],
    lastPushAt: 0,
    burstStartAt: 0,
    lastKind: "structural",
  };
}

/**
 * Push a new state snapshot into the history stack.
 * When `coalesceMs > 0` (continuous typing), merges into `present` only when:
 * 1. Both previous and current edits are `"typing"` (never merges typing into a structural edit!),
 * 2. Time since previous keystroke < `coalesceMs`, AND
 * 3. Total elapsed burst duration < `maxCoalesceSpanMs` (default 5000ms) so continuous typing still checkpoints regularly.
 */
export function pushHistory<T>(
  stack: HistoryStack<T>,
  next: T,
  opts?: {
    coalesceMs?: number;
    maxCoalesceSpanMs?: number;
    kind?: HistoryEditKind;
    maxEntries?: number;
    now?: number;
  },
): HistoryStack<T> {
  const now = opts?.now ?? Date.now();
  const coalesceMs = opts?.coalesceMs ?? 0;
  const maxCoalesceSpanMs = opts?.maxCoalesceSpanMs ?? 5000;
  const kind: HistoryEditKind = opts?.kind ?? (coalesceMs > 0 ? "typing" : "structural");
  const maxEntries = opts?.maxEntries ?? 100;

  const canCoalesce =
    coalesceMs > 0 &&
    kind === "typing" &&
    stack.lastKind === "typing" &&
    stack.past.length > 0 &&
    now - stack.lastPushAt < coalesceMs &&
    now - stack.burstStartAt < maxCoalesceSpanMs;

  if (canCoalesce) {
    return {
      ...stack,
      present: next,
      future: [],
      lastPushAt: now,
    };
  }

  const nextPast = [...stack.past, stack.present];
  if (nextPast.length > maxEntries) {
    nextPast.splice(0, nextPast.length - maxEntries);
  }
  return {
    past: nextPast,
    present: next,
    future: [],
    lastPushAt: now,
    burstStartAt: now,
    lastKind: kind,
  };
}

export function undoHistory<T>(stack: HistoryStack<T>): HistoryStack<T> | null {
  if (stack.past.length === 0) return null;
  const previous = stack.past[stack.past.length - 1];
  return {
    past: stack.past.slice(0, -1),
    present: previous,
    future: [stack.present, ...stack.future],
    lastPushAt: 0,
    burstStartAt: 0,
    lastKind: "structural",
  };
}

export function redoHistory<T>(stack: HistoryStack<T>): HistoryStack<T> | null {
  if (stack.future.length === 0) return null;
  const next = stack.future[0];
  return {
    past: [...stack.past, stack.present],
    present: next,
    future: stack.future.slice(1),
    lastPushAt: 0,
    burstStartAt: 0,
    lastKind: "structural",
  };
}
