import type { AppRoute, WorkspaceTab } from "../types/models";
import { enqueueObjectSave } from "./flushRegistry";

export interface PersistedWorkspaceTab {
  id: string;
  title: string;
  icon: string;
  color?: string;
  route: AppRoute;
}

export interface PersistedWorkspaceSession {
  spaceId: string;
  activeTabId: string;
  sidebarOpen: boolean;
  tabs: PersistedWorkspaceTab[];
}

function sanitizeRouteForSession(tab: WorkspaceTab): AppRoute {
  const safeIdx = Math.max(0, Math.min(tab.historyIndex, tab.history.length - 1));
  for (let i = safeIdx; i >= 0; i--) {
    const r = tab.history[i];
    if (!r || r.kind === "draft_object") continue;
    if (r.kind === "object") {
      return { kind: "object", objectId: r.objectId };
    }
    return r;
  }
  return { kind: "home" };
}

export function buildWorkspaceSessionPayload(
  spaceId: string,
  activeTabId: string,
  sidebarOpen: boolean,
  tabs: WorkspaceTab[],
): PersistedWorkspaceSession {
  return {
    spaceId,
    activeTabId,
    sidebarOpen,
    tabs: tabs.slice(0, 12).map((tab) => {
      const route = sanitizeRouteForSession(tab);
      const fellBackToHome =
        tab.history[tab.historyIndex]?.kind === "draft_object" && route.kind === "home";
      return {
        id: tab.id,
        title: fellBackToHome ? "Home" : tab.title,
        icon: fellBackToHome ? "home" : tab.icon,
        color: fellBackToHome ? "#9333EA" : tab.color,
        route,
      };
    }),
  };
}

function normalizePersistedWorkspaceSession(raw: unknown): PersistedWorkspaceSession | null {
  if (!raw || typeof raw !== "object") return null;
  const obj = raw as Record<string, unknown>;
  if (
    typeof obj.spaceId !== "string" ||
    !obj.spaceId.trim() ||
    typeof obj.activeTabId !== "string" ||
    typeof obj.sidebarOpen !== "boolean" ||
    !Array.isArray(obj.tabs)
  ) {
    return null;
  }
  const tabs: PersistedWorkspaceTab[] = [];
  for (const item of obj.tabs.slice(0, 12)) {
    if (!item || typeof item !== "object") continue;
    const t = item as Record<string, unknown>;
    if (
      typeof t.id !== "string" ||
      typeof t.title !== "string" ||
      typeof t.icon !== "string" ||
      !t.route ||
      typeof t.route !== "object" ||
      typeof (t.route as Record<string, unknown>).kind !== "string" ||
      (t.route as Record<string, unknown>).kind === "draft_object"
    ) {
      continue;
    }
    tabs.push({
      id: t.id,
      title: t.title,
      icon: t.icon,
      color: typeof t.color === "string" ? t.color : undefined,
      route: t.route as AppRoute,
    });
  }
  return {
    spaceId: obj.spaceId,
    activeTabId: obj.activeTabId,
    sidebarOpen: obj.sidebarOpen,
    tabs,
  };
}

export interface WorkspaceSessionPersisterOptions {
  save: (payload: PersistedWorkspaceSession) => Promise<void>;
  canPersist: () => boolean;
  debounceMs?: number;
  queueKey?: string;
}

export interface WorkspaceSessionPersister {
  seedPersisted: (raw: unknown) => void;
  schedule: (payload: PersistedWorkspaceSession) => void;
  flush: () => Promise<void>;
  hasPending: () => boolean;
  reset: () => void;
}

/**
 * Debounced, deduplicated, FIFO-serialized persister for `workspaceSession`.
 * Designed to register with `flushRegistry` so closing the window or locking
 * the vault immediately flushes pending space/tab changes instead of dropping
 * them when the user exits within the debounce window.
 */
export function createWorkspaceSessionPersister(
  options: WorkspaceSessionPersisterOptions,
): WorkspaceSessionPersister {
  const debounceMs = options.debounceMs ?? 800;
  const queueKey = options.queueKey ?? "app:workspaceSession";

  let timer: ReturnType<typeof setTimeout> | null = null;
  let pending: { payload: PersistedWorkspaceSession; serialized: string } | null = null;
  let lastScheduled: { serialized: string } | null = null;
  let generation = 0;

  const clearTimer = () => {
    if (timer !== null) {
      clearTimeout(timer);
      timer = null;
    }
  };

  const flush = async (): Promise<void> => {
    clearTimer();
    const item = pending;
    if (!item) return;
    pending = null;
    if (!options.canPersist()) return;
    if (lastScheduled?.serialized === item.serialized) return;

    lastScheduled = item;
    const session = generation;
    await enqueueObjectSave(queueKey, async () => {
      if (session !== generation || !options.canPersist()) return;
      try {
        await options.save(item.payload);
      } catch {
        if (lastScheduled === item) {
          lastScheduled = null;
          if (!pending && options.canPersist()) pending = item;
        }
      }
    });
  };

  const schedule = (payload: PersistedWorkspaceSession): void => {
    if (!options.canPersist()) return;
    const serialized = JSON.stringify(payload);
    if (lastScheduled?.serialized === serialized) {
      pending = null;
      clearTimer();
      return;
    }
    pending = { payload, serialized };
    clearTimer();
    timer = setTimeout(() => {
      timer = null;
      void flush();
    }, debounceMs);
  };

  const seedPersisted = (raw: unknown): void => {
    const normalized = normalizePersistedWorkspaceSession(raw);
    lastScheduled = normalized ? { serialized: JSON.stringify(normalized) } : null;
  };

  const reset = (): void => {
    clearTimer();
    generation++;
    pending = null;
    lastScheduled = null;
  };

  return {
    seedPersisted,
    schedule,
    flush,
    hasPending: () => pending !== null,
    reset,
  };
}
