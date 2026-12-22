import type { ObjectDetail } from "../types/models";

type FlushFn = () => Promise<void>;
type ObjectUpdateListener = (detail: ObjectDetail) => void;

const flushers = new Map<string, { flush: FlushFn; hasPending?: () => boolean }>();
const objectUpdateListeners = new Set<ObjectUpdateListener>();
const objectSaveQueues = new Map<string, Promise<unknown>>();
let invokingKey: string | undefined;

/**
 * Serialize all mutating saves (block writes & meta updates) for the same objectId
 * so rapid consecutive edits never collide on optimistic-concurrency revision checks.
 *
 * Only a direct, synchronous call from fn is re-entrant. While fn awaits IPC,
 * an edit from another event must join the queue and wait for the new revision.
 * After an await, perform any follow-up work within fn without re-enqueueing it.
 */
export function enqueueObjectSave<T>(objectId: string, fn: () => Promise<T>): Promise<T> {
  const invoke = () => {
    invokingKey = objectId;
    try {
      return fn();
    } finally {
      invokingKey = undefined;
    }
  };
  if (invokingKey === objectId) return Promise.resolve().then(invoke);

  const prev = objectSaveQueues.get(objectId) ?? Promise.resolve();
  const next = prev.then(invoke, invoke);
  const finish = () => {
    if (objectSaveQueues.get(objectId) === next) objectSaveQueues.delete(objectId);
  };
  objectSaveQueues.set(objectId, next);
  void next.then(finish, finish);
  return next;
}

/** Register a pending-save flush handler (e.g., BlockEditor, ObjectView title/subtitle). */
export function registerFlushHandler(key: string, flush: FlushFn, hasPending?: () => boolean): () => void {
  const handler = { flush, hasPending };
  flushers.set(key, handler);
  return () => {
    if (flushers.get(key) === handler) {
      flushers.delete(key);
    }
  };
}

async function drainSaves(timeoutMs: number): Promise<boolean> {
  let expired = false;
  const work = async () => {
    const tasks: Promise<unknown>[] = Array.from(objectSaveQueues.values());
    for (const { flush } of flushers.values()) {
      tasks.push(Promise.resolve().then(flush));
    }
    let batch = tasks;
    let failed = false;
    // Flushing a title or draft can enqueue additional writes, even after an editor unmounts.
    while (batch.length && !expired) {
      const results = await Promise.allSettled(batch);
      if (results.some((result) => result.status === "rejected")) failed = true;
      batch = Array.from(objectSaveQueues.values());
    }
    if (expired || failed) return false;
    // A caught error can restore a draft. Typing can also have resumed while IPC was pending.
    for (const { hasPending } of flushers.values()) {
      if (hasPending?.()) return false;
    }
    return true;
  };

  let timer: ReturnType<typeof setTimeout> | null = null;
  try {
    return await Promise.race([
      work(),
      new Promise<boolean>((resolve) => {
        timer = setTimeout(() => {
          expired = true;
          resolve(false);
        }, timeoutMs);
      }),
    ]);
  } finally {
    if (timer !== null) clearTimeout(timer);
  }
}

/** Navigation and vault locking retain their bounded, best-effort flush. */
export async function flushAllPendingSaves(timeoutMs = 3000): Promise<void> {
  await drainSaves(timeoutMs);
}

/** Tauri destroys the window for each close event that isn't explicitly prevented. */
export function createWindowCloseHandler(
  destroy: () => Promise<void>,
  warn: () => void,
  timeoutMs = 3000,
) {
  let closing = false;
  return async (event: { preventDefault: () => void }) => {
    event.preventDefault();
    if (closing) return;
    closing = true;
    try {
      if (await drainSaves(timeoutMs)) {
        await destroy();
      } else {
        warn();
      }
    } finally {
      closing = false;
    }
  };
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
