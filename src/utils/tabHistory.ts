import type { AppRoute, WorkspaceTab } from "../types/models";

export interface TabRouteMeta {
  title: string;
  icon: string;
  color?: string;
}

export type HistoryDirection = "back" | "forward";

/** DOM MouseEvent.button values for browser back/forward mouse side buttons. */
export const MOUSE_BUTTON_BACK = 3;
export const MOUSE_BUTTON_FORWARD = 4;

/**
 * Map a DOM `MouseEvent.button` code to a tab history navigation direction,
 * returning `null` for primary, auxiliary (middle), or secondary buttons.
 */
export function getMouseSideButtonDirection(button: number): HistoryDirection | null {
  if (button === MOUSE_BUTTON_BACK) return "back";
  if (button === MOUSE_BUTTON_FORWARD) return "forward";
  return null;
}

function resolveTargetTab(tabs: WorkspaceTab[], activeTabId: string): WorkspaceTab | undefined {
  return tabs.find((t) => t.id === activeTabId) || tabs[0];
}

/** Return whether the active tab can step backward or forward in its history stack. */
export function canStepTabHistory(
  tabs: WorkspaceTab[],
  activeTabId: string,
  direction: HistoryDirection,
): boolean {
  const tab = resolveTargetTab(tabs, activeTabId);
  if (!tab || tab.history.length === 0) return false;
  return direction === "back"
    ? tab.historyIndex > 0
    : tab.historyIndex < tab.history.length - 1;
}

/**
 * Step the active tab backward or forward by one entry in its history stack,
 * updating route metadata via `describe`. Any unmaterialized `draft_object`
 * route that is left behind is pruned from history so forward/back never
 * resurrects an abandoned empty draft.
 */
export function stepTabHistory(
  tabs: WorkspaceTab[],
  activeTabId: string,
  direction: HistoryDirection,
  describe: (route: AppRoute) => TabRouteMeta,
): WorkspaceTab[] {
  const targetTab = resolveTargetTab(tabs, activeTabId);
  if (!targetTab || targetTab.history.length === 0) return tabs;

  const delta = direction === "back" ? -1 : 1;
  const nextIndex = targetTab.historyIndex + delta;
  if (nextIndex < 0 || nextIndex >= targetTab.history.length) return tabs;

  const leavingRoute = targetTab.history[targetTab.historyIndex];
  const nextRoute = targetTab.history[nextIndex];
  if (!nextRoute) return tabs;

  let nextHistory = targetTab.history;
  let adjustedIndex = nextIndex;
  if (leavingRoute?.kind === "draft_object") {
    const leavingIdx = targetTab.historyIndex;
    nextHistory = targetTab.history.filter((_, idx) => idx !== leavingIdx);
    adjustedIndex = leavingIdx < nextIndex ? nextIndex - 1 : nextIndex;
  }

  const resolvedRoute = nextHistory[adjustedIndex] ?? { kind: "home" as const };
  const meta = describe(resolvedRoute);
  return tabs.map((tab) =>
    tab.id === targetTab.id
      ? {
          ...tab,
          history: nextHistory,
          historyIndex: adjustedIndex,
          title: meta.title,
          icon: meta.icon,
          color: meta.color,
        }
      : tab,
  );
}

/**
 * Push a new route onto the active tab's history stack, pruning any abandoned
 * unmaterialized `draft_object` routes from the preceding stack so navigating
 * away from an untouched draft leaves no empty-draft residue in history.
 */
export function pushRouteToActiveTab(
  tabs: WorkspaceTab[],
  activeTabId: string,
  route: AppRoute,
  meta: TabRouteMeta,
): WorkspaceTab[] {
  return tabs.map((tab) => {
    if (tab.id !== activeTabId) return tab;
    const base: AppRoute[] = tab.history
      .slice(0, tab.historyIndex + 1)
      .filter((r) => r.kind !== "draft_object");
    base.push(route);
    return {
      ...tab,
      title: meta.title,
      icon: meta.icon,
      color: meta.color,
      history: base,
      historyIndex: base.length - 1,
    };
  });
}

/**
 * Replace an in-memory `draft_object` route with its persisted `object` route
 * in-place, preserving `sessionKey: draftId` so React keeps the mounted
 * `ObjectView` and ProseMirror `BlockEditor` alive without losing focus/IME.
 */
export function replaceDraftObjectInTabs(
  tabs: WorkspaceTab[],
  draftId: string,
  objectId: string,
  meta: TabRouteMeta,
): WorkspaceTab[] {
  let changed = false;
  const nextTabs = tabs.map((tab) => {
    const hasDraft = tab.history.some(
      (r) => r.kind === "draft_object" && r.draftId === draftId,
    );
    if (!hasDraft) return tab;
    changed = true;
    const nextHistory = tab.history.map((r) =>
      r.kind === "draft_object" && r.draftId === draftId
        ? ({ kind: "object", objectId, sessionKey: draftId } as AppRoute)
        : r,
    );
    const cur = nextHistory[tab.historyIndex];
    if (cur && cur.kind === "object" && cur.objectId === objectId) {
      return {
        ...tab,
        title: meta.title,
        icon: meta.icon,
        color: meta.color,
        history: nextHistory,
      };
    }
    return { ...tab, history: nextHistory };
  });
  return changed ? nextTabs : tabs;
}

function isDraftObjectRoute(route: AppRoute, draftId: string): boolean {
  return route.kind === "draft_object" && route.draftId === draftId;
}

/**
 * Discard an unmaterialized draft route from every tab's navigation history,
 * stepping back to the nearest preceding route (or Home) if currently active.
 */
export function removeDraftObjectFromTabs(
  tabs: WorkspaceTab[],
  draftId: string,
  describe: (route: AppRoute) => TabRouteMeta,
): WorkspaceTab[] {
  let changed = false;
  const nextTabs = tabs.map((tab) => {
    const hasDraft = tab.history.some((r) => isDraftObjectRoute(r, draftId));
    if (!hasDraft) return tab;
    changed = true;
    const safeIndex = Math.max(0, Math.min(tab.historyIndex, tab.history.length - 1));
    const currentRoute = tab.history[safeIndex];
    const currentWasDraft = currentRoute ? isDraftObjectRoute(currentRoute, draftId) : true;

    const beforeAndCurrent = tab.history
      .slice(0, safeIndex + 1)
      .filter((r) => !isDraftObjectRoute(r, draftId));
    const after = tab.history
      .slice(safeIndex + 1)
      .filter((r) => !isDraftObjectRoute(r, draftId));

    let nextHistory: AppRoute[];
    let nextIndex: number;
    if (beforeAndCurrent.length === 0) {
      nextHistory = [{ kind: "home" }, ...after];
      nextIndex = 0;
    } else {
      nextHistory = [...beforeAndCurrent, ...after];
      nextIndex = beforeAndCurrent.length - 1;
    }

    if (currentWasDraft) {
      const meta = describe(nextHistory[nextIndex]);
      return {
        ...tab,
        title: meta.title,
        icon: meta.icon,
        color: meta.color,
        history: nextHistory,
        historyIndex: nextIndex,
      };
    }
    return { ...tab, history: nextHistory, historyIndex: nextIndex };
  });
  return changed ? nextTabs : tabs;
}

export interface MouseEventLike {
  button: number;
  preventDefault: () => void;
  stopPropagation: () => void;
}

export interface SideButtonNavigationTarget {
  addEventListener: (
    type: "mousedown" | "mouseup" | "auxclick",
    listener: (event: MouseEventLike) => void,
    options?: boolean | AddEventListenerOptions,
  ) => void;
  removeEventListener: (
    type: "mousedown" | "mouseup" | "auxclick",
    listener: (event: MouseEventLike) => void,
    options?: boolean | EventListenerOptions,
  ) => void;
}

export interface SideButtonNavigationOptions {
  canNavigate: () => boolean;
  onNavigate: (direction: HistoryDirection) => void;
}

/**
 * Capture mouse back/forward side buttons (buttons 3 and 4) globally so
 * WebView2/browser default history navigation is suppressed and mapped to
 * the app's tab history navigation on button release.
 */
export function registerSideButtonHistoryNavigation(
  target: SideButtonNavigationTarget,
  options: SideButtonNavigationOptions,
): () => void {
  const suppressAndResolve = (event: MouseEventLike): HistoryDirection | null => {
    const direction = getMouseSideButtonDirection(event.button);
    if (!direction) return null;
    event.preventDefault();
    event.stopPropagation();
    return direction;
  };

  const onMouseDown = (event: MouseEventLike) => {
    suppressAndResolve(event);
  };

  const onAuxClick = (event: MouseEventLike) => {
    suppressAndResolve(event);
  };

  const onMouseUp = (event: MouseEventLike) => {
    const direction = suppressAndResolve(event);
    if (direction && options.canNavigate()) {
      options.onNavigate(direction);
    }
  };

  // Capture phase intercepts side buttons before WebView2 or child views (e.g. canvas/editor) handle them.
  target.addEventListener("mousedown", onMouseDown, true);
  target.addEventListener("auxclick", onAuxClick, true);
  target.addEventListener("mouseup", onMouseUp, true);

  return () => {
    target.removeEventListener("mousedown", onMouseDown, true);
    target.removeEventListener("auxclick", onAuxClick, true);
    target.removeEventListener("mouseup", onMouseUp, true);
  };
}

function isDeletedObjectRoute(route: AppRoute, deletedObjectId: string): boolean {
  return route.kind === "object" && route.objectId === deletedObjectId;
}

/**
 * Remove a deleted object from every tab's navigation history.
 * When a tab's current route points to the deleted object, step back to the
 * nearest preceding route in that tab's history, falling back to Home when no
 * preceding route exists.
 */
export function removeDeletedObjectFromTabs(
  tabs: WorkspaceTab[],
  deletedObjectId: string,
  describe: (route: AppRoute) => TabRouteMeta,
): WorkspaceTab[] {
  let changed = false;

  const nextTabs = tabs.map((tab) => {
    const hasDeleted = tab.history.some((r) => isDeletedObjectRoute(r, deletedObjectId));
    if (!hasDeleted) return tab;

    changed = true;
    const safeIndex = Math.max(0, Math.min(tab.historyIndex, tab.history.length - 1));
    const currentRoute = tab.history[safeIndex];
    const currentWasDeleted = currentRoute ? isDeletedObjectRoute(currentRoute, deletedObjectId) : true;

    const beforeAndCurrent = tab.history
      .slice(0, safeIndex + 1)
      .filter((r) => !isDeletedObjectRoute(r, deletedObjectId));
    const after = tab.history
      .slice(safeIndex + 1)
      .filter((r) => !isDeletedObjectRoute(r, deletedObjectId));

    let nextHistory: AppRoute[];
    let nextIndex: number;

    if (beforeAndCurrent.length === 0) {
      nextHistory = [{ kind: "home" }, ...after];
      nextIndex = 0;
    } else {
      nextHistory = [...beforeAndCurrent, ...after];
      nextIndex = beforeAndCurrent.length - 1;
    }

    if (currentWasDeleted) {
      const meta = describe(nextHistory[nextIndex]);
      return {
        ...tab,
        title: meta.title,
        icon: meta.icon,
        color: meta.color,
        history: nextHistory,
        historyIndex: nextIndex,
      };
    }

    return {
      ...tab,
      history: nextHistory,
      historyIndex: nextIndex,
    };
  });

  return changed ? nextTabs : tabs;
}
