import type { ObjectDetail } from "../types/models";

type FlushFn = () => Promise<void>;
type ObjectUpdateListener = (detail: ObjectDetail) => void;

const flushers = new Map<string, FlushFn>();
const objectUpdateListeners = new Set<ObjectUpdateListener>();
const objectSaveQueues = new Map<string, Promise<unknown>>();
const activeSaveKeys = new Set<string>();

/**
 * Serialize all mutating saves (block writes & meta updates) for the same objectId
 * so rapid consecutive edits never collide on optimistic-concurrency revision checks.
 *
 * Includes a re-entrancy guard (`activeSaveKeys`) so if an active save callback
 * invokes `enqueueObjectSave` for the same key, it runs inline rather than
 * self-deadlocking behind its own unsettled queue tail.
 */
export function enqueueObjectSave<T>(objectId: string, fn: () => Promise<T>): Promise<T> {
  if (activeSaveKeys.has(objectId)) {
    return Promise.resolve().then(fn);
  }
  const prev = objectSaveQueues.get(objectId) ?? Promise.resolve();
  const next = prev.catch(() => {}).then(async () => {
    activeSaveKeys.add(objectId);
    try {
      return await fn();
    } finally {
      activeSaveKeys.delete(objectId);
    }
  });
  const tail = next.catch(() => {});
  objectSaveQueues.set(objectId, tail);
  void tail.finally(() => {
    if (objectSaveQueues.get(objectId) === tail) {
      objectSaveQueues.delete(objectId);
    }
  });
  return next;
}

/** Register a pending-save flush handler (e.g., BlockEditor, ObjectView title/subtitle). */
export function registerFlushHandler(key: string, fn: FlushFn): () => void {
  flushers.set(key, fn);
  return () => {
    if (flushers.get(key) === fn) {
      flushers.delete(key);
    }
  };
}

/**
 * Flush every active editor/form with pending debounced writes AND drain all in-flight
 * `objectSaveQueues` (including saves triggered by recently unmounted editors) before
 * route switch, lock, or window close.
 */
export async function flushAllPendingSaves(timeoutMs = 3000): Promise<void> {
  const work = (async () => {
    const flusherTasks = Array.from(flushers.values()).map((fn) =>
      Promise.resolve()
        .then(() => fn())
        .catch((err) => {
          console.error("[flushRegistry] flusher failed:", err);
        }),
    );
    if (flusherTasks.length > 0) {
      await Promise.allSettled(flusherTasks);
    }
    // Drain any in-flight per-object save queues (including unmounted editors & saves enqueued above)
    for (let pass = 0; pass < 3 && objectSaveQueues.size > 0; pass++) {
      const pendingQueues = Array.from(objectSaveQueues.values());
      await Promise.allSettled(pendingQueues);
    }
  })();

  let timer: ReturnType<typeof setTimeout> | null = null;
  try {
    await Promise.race([
      work,
      new Promise<void>((resolve) => {
        timer = setTimeout(resolve, timeoutMs);
      }),
    ]);
  } finally {
    if (timer !== null) {
      clearTimeout(timer);
    }
  }
}

/** Notify all mounted panes (ObjectView, CalendarView, RightSidePanel) when an object is saved/mutated. */
export function notifyObjectUpdated(detail: ObjectDetail): void {
  for (const listener of objectUpdateListeners) {
    try {
      listener(detail);
    } catch {
      // ignore listener errors
    }
  }
}

export function subscribeObjectUpdated(listener: ObjectUpdateListener): () => void {
  objectUpdateListeners.add(listener);
  return () => {
    objectUpdateListeners.delete(listener);
  };
}

export function getRegisteredFlusherCount(): number {
  return flushers.size;
}
