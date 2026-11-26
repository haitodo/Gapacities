import type { AppRoute, WorkspaceTab } from "../types/models";

export interface TabRouteMeta {
  title: string;
  icon: string;
  color?: string;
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
