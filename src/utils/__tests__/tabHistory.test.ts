import { describe, expect, it, vi } from "vitest";
import type { AppRoute, WorkspaceTab } from "../../types/models";
import {
  canStepTabHistory,
  getMouseSideButtonDirection,
  MOUSE_BUTTON_BACK,
  MOUSE_BUTTON_FORWARD,
  pushRouteToActiveTab,
  registerSideButtonHistoryNavigation,
  removeDeletedObjectFromTabs,
  removeDraftObjectFromTabs,
  replaceDraftObjectInTabs,
  stepTabHistory,
  type HistoryDirection,
  type MouseEventLike,
  type SideButtonNavigationTarget,
  type TabRouteMeta,
} from "../tabHistory";

function stubDescribe(route: AppRoute): TabRouteMeta {
  switch (route.kind) {
    case "home":
      return { title: "Home", icon: "home", color: "#9333EA" };
    case "object_type":
      return { title: `Type:${route.typeId}`, icon: "file-text", color: "#2563EB" };
    case "object":
      return { title: `Obj:${route.objectId}`, icon: "file", color: "#10B981" };
    case "tag":
      return { title: `Tag:${route.tagId}`, icon: "hash", color: "#4F46E5" };
    default:
      return { title: route.kind, icon: "circle" };
  }
}

describe("removeDeletedObjectFromTabs", () => {
  it("returns to the previous route (e.g., object_type list) and removes the deleted object from history", () => {
    const tabs: WorkspaceTab[] = [
      {
        id: "tab_1",
        title: "Page 1",
        icon: "file",
        color: "#10B981",
        history: [
          { kind: "home" },
          { kind: "object_type", typeId: "type_page" },
          { kind: "object", objectId: "obj_1" },
        ],
        historyIndex: 2,
      },
    ];

    const next = removeDeletedObjectFromTabs(tabs, "obj_1", stubDescribe);
    expect(next).toHaveLength(1);
    expect(next[0].history).toEqual([
      { kind: "home" },
      { kind: "object_type", typeId: "type_page" },
    ]);
    expect(next[0].historyIndex).toBe(1);
    expect(next[0].title).toBe("Type:type_page");
    expect(next[0].icon).toBe("file-text");
    expect(next[0].color).toBe("#2563EB");
  });

  it("returns to the preceding object when navigating object -> object and deleting the second", () => {
    const tabs: WorkspaceTab[] = [
      {
        id: "tab_1",
        title: "Obj 2",
        icon: "file",
        history: [
          { kind: "object_type", typeId: "type_page" },
          { kind: "object", objectId: "obj_1" },
          { kind: "object", objectId: "obj_2" },
        ],
        historyIndex: 2,
      },
    ];

    const next = removeDeletedObjectFromTabs(tabs, "obj_2", stubDescribe);
    expect(next[0].history).toEqual([
      { kind: "object_type", typeId: "type_page" },
      { kind: "object", objectId: "obj_1" },
    ]);
    expect(next[0].historyIndex).toBe(1);
    expect(next[0].title).toBe("Obj:obj_1");
  });

  it("falls back to home when the deleted object is the first entry in a tab's history", () => {
    const tabs: WorkspaceTab[] = [
      {
        id: "tab_new",
        title: "Obj 1",
        icon: "file",
        history: [{ kind: "object", objectId: "obj_1" }],
        historyIndex: 0,
      },
    ];

    const next = removeDeletedObjectFromTabs(tabs, "obj_1", stubDescribe);
    expect(next[0].history).toEqual([{ kind: "home" }]);
    expect(next[0].historyIndex).toBe(0);
    expect(next[0].title).toBe("Home");
    expect(next[0].icon).toBe("home");
    expect(next[0].color).toBe("#9333EA");
  });

  it("steps back past consecutive/duplicate entries of the deleted object and preserves forward history", () => {
    const tabs: WorkspaceTab[] = [
      {
        id: "tab_1",
        title: "Obj 1",
        icon: "file",
        history: [
          { kind: "home" },
          { kind: "object", objectId: "obj_1" },
          { kind: "object", objectId: "obj_1" },
          { kind: "tag", tagId: "tag_1" },
        ],
        historyIndex: 2,
      },
    ];

    const next = removeDeletedObjectFromTabs(tabs, "obj_1", stubDescribe);
    expect(next[0].history).toEqual([{ kind: "home" }, { kind: "tag", tagId: "tag_1" }]);
    expect(next[0].historyIndex).toBe(0);
    expect(next[0].title).toBe("Home");
  });

  it("keeps the active route and adjusts historyIndex in another tab where the deleted object is in past history", () => {
    const tabs: WorkspaceTab[] = [
      {
        id: "tab_1",
        title: "Tag 1",
        icon: "hash",
        color: "#4F46E5",
        history: [
          { kind: "home" },
          { kind: "object", objectId: "obj_1" },
          { kind: "tag", tagId: "tag_1" },
        ],
        historyIndex: 2,
      },
      {
        id: "tab_2",
        title: "Calendar",
        icon: "calendar",
        history: [{ kind: "calendar" }],
        historyIndex: 0,
      },
    ];

    const next = removeDeletedObjectFromTabs(tabs, "obj_1", stubDescribe);
    expect(next[0].history).toEqual([{ kind: "home" }, { kind: "tag", tagId: "tag_1" }]);
    expect(next[0].historyIndex).toBe(1);
    expect(next[0].title).toBe("Tag 1");
    expect(next[1]).toBe(tabs[1]);
  });

  it("returns the exact same array reference when no tab references the deleted object", () => {
    const tabs: WorkspaceTab[] = [
      {
        id: "tab_1",
        title: "Home",
        icon: "home",
        history: [{ kind: "home" }],
        historyIndex: 0,
      },
    ];

    const next = removeDeletedObjectFromTabs(tabs, "missing", stubDescribe);
    expect(next).toBe(tabs);
  });
});

function createFakeEventTarget() {
  const listeners = new Map<string, Set<{ fn: (event: MouseEventLike) => void; capture: boolean }>>();

  const target: SideButtonNavigationTarget = {
    addEventListener(type, listener, options) {
      const capture = typeof options === "boolean" ? options : Boolean(options?.capture);
      if (!listeners.has(type)) listeners.set(type, new Set());
      listeners.get(type)!.add({ fn: listener, capture });
    },
    removeEventListener(type, listener, options) {
      const capture = typeof options === "boolean" ? options : Boolean(options?.capture);
      const set = listeners.get(type);
      if (!set) return;
      for (const entry of set) {
        if (entry.fn === listener && entry.capture === capture) {
          set.delete(entry);
        }
      }
    },
  };

  const dispatch = (type: "mousedown" | "mouseup" | "auxclick", button: number) => {
    const event: MouseEventLike & { defaultPrevented: boolean; propagationStopped: boolean } = {
      button,
      defaultPrevented: false,
      propagationStopped: false,
      preventDefault() {
        this.defaultPrevented = true;
      },
      stopPropagation() {
        this.propagationStopped = true;
      },
    };
    const set = listeners.get(type);
    if (set) {
      for (const entry of set) {
        expect(entry.capture).toBe(true);
        entry.fn(event);
      }
    }
    return event;
  };

  return { target, dispatch, listeners };
}

describe("tab history stepping & mouse side-button navigation", () => {
  it("maps only DOM mouse buttons 3 and 4 to back and forward", () => {
    expect(getMouseSideButtonDirection(0)).toBeNull();
    expect(getMouseSideButtonDirection(1)).toBeNull();
    expect(getMouseSideButtonDirection(2)).toBeNull();
    expect(getMouseSideButtonDirection(MOUSE_BUTTON_BACK)).toBe("back");
    expect(getMouseSideButtonDirection(MOUSE_BUTTON_FORWARD)).toBe("forward");
    expect(getMouseSideButtonDirection(5)).toBeNull();
  });

  it("checks boundaries and steps active tab history back and forward", () => {
    const tabs: WorkspaceTab[] = [
      {
        id: "tab_1",
        title: "Obj 1",
        icon: "file",
        history: [
          { kind: "home" },
          { kind: "object", objectId: "obj_1" },
          { kind: "tag", tagId: "tag_1" },
        ],
        historyIndex: 1,
      },
      {
        id: "tab_2",
        title: "Home",
        icon: "home",
        history: [{ kind: "home" }],
        historyIndex: 0,
      },
    ];

    expect(canStepTabHistory(tabs, "tab_1", "back")).toBe(true);
    expect(canStepTabHistory(tabs, "tab_1", "forward")).toBe(true);
    expect(canStepTabHistory(tabs, "tab_2", "back")).toBe(false);
    expect(canStepTabHistory(tabs, "tab_2", "forward")).toBe(false);

    const backed = stepTabHistory(tabs, "tab_1", "back", stubDescribe);
    expect(backed[0].historyIndex).toBe(0);
    expect(backed[0].title).toBe("Home");
    expect(backed[0].icon).toBe("home");
    expect(backed[0].color).toBe("#9333EA");
    expect(backed[1]).toBe(tabs[1]);

    // Stepping past start returns original reference
    expect(stepTabHistory(backed, "tab_1", "back", stubDescribe)).toBe(backed);

    const forwarded = stepTabHistory(backed, "tab_1", "forward", stubDescribe);
    expect(forwarded[0].historyIndex).toBe(1);
    expect(forwarded[0].title).toBe("Obj:obj_1");

    const forwardedEnd = stepTabHistory(forwarded, "tab_1", "forward", stubDescribe);
    expect(forwardedEnd[0].historyIndex).toBe(2);
    expect(forwardedEnd[0].title).toBe("Tag:tag_1");

    // Stepping past end returns original reference
    expect(stepTabHistory(forwardedEnd, "tab_1", "forward", stubDescribe)).toBe(forwardedEnd);
  });

  it("navigates on mouseup for side buttons 3/4 and suppresses browser default across mousedown/auxclick/mouseup", () => {
    const { target, dispatch, listeners } = createFakeEventTarget();
    const navigated: HistoryDirection[] = [];
    let allowed = true;

    const cleanup = registerSideButtonHistoryNavigation(target, {
      canNavigate: () => allowed,
      onNavigate: (dir) => navigated.push(dir),
    });

    // mousedown & auxclick are suppressed without triggering navigation
    const downBack = dispatch("mousedown", 3);
    expect(downBack.defaultPrevented).toBe(true);
    expect(downBack.propagationStopped).toBe(true);
    expect(navigated).toEqual([]);

    const auxBack = dispatch("auxclick", 3);
    expect(auxBack.defaultPrevented).toBe(true);
    expect(auxBack.propagationStopped).toBe(true);
    expect(navigated).toEqual([]);

    // mouseup triggers navigation once
    const upBack = dispatch("mouseup", 3);
    expect(upBack.defaultPrevented).toBe(true);
    expect(upBack.propagationStopped).toBe(true);
    expect(navigated).toEqual(["back"]);

    const downFwd = dispatch("mousedown", 4);
    expect(downFwd.defaultPrevented).toBe(true);
    const upFwd = dispatch("mouseup", 4);
    expect(upFwd.defaultPrevented).toBe(true);
    expect(upFwd.propagationStopped).toBe(true);
    expect(navigated).toEqual(["back", "forward"]);

    // Left / middle / right clicks are completely untouched
    for (const btn of [0, 1, 2]) {
      const md = dispatch("mousedown", btn);
      const mu = dispatch("mouseup", btn);
      const ac = dispatch("auxclick", btn);
      expect(md.defaultPrevented).toBe(false);
      expect(mu.defaultPrevented).toBe(false);
      expect(ac.defaultPrevented).toBe(false);
      expect(md.propagationStopped).toBe(false);
      expect(mu.propagationStopped).toBe(false);
      expect(ac.propagationStopped).toBe(false);
    }
    expect(navigated).toEqual(["back", "forward"]);

    // When navigation is blocked (e.g. lock screen or modal), browser default is still suppressed
    allowed = false;
    const blockedUp = dispatch("mouseup", 3);
    expect(blockedUp.defaultPrevented).toBe(true);
    expect(blockedUp.propagationStopped).toBe(true);
    expect(navigated).toEqual(["back", "forward"]);

    // Cleanup removes all capture listeners
    cleanup();
    expect(listeners.get("mousedown")?.size ?? 0).toBe(0);
    expect(listeners.get("mouseup")?.size ?? 0).toBe(0);
    expect(listeners.get("auxclick")?.size ?? 0).toBe(0);

    allowed = true;
    const afterCleanup = dispatch("mouseup", 4);
    expect(afterCleanup.defaultPrevented).toBe(false);
    expect(navigated).toEqual(["back", "forward"]);
  });

  it("handles multiple back/forward side-button transitions end-to-end with stepTabHistory", () => {
    const { target, dispatch } = createFakeEventTarget();
    let tabs: WorkspaceTab[] = [
      {
        id: "tab_1",
        title: "Tag:tag_1",
        icon: "hash",
        history: [
          { kind: "home" },
          { kind: "object", objectId: "obj_1" },
          { kind: "tag", tagId: "tag_1" },
        ],
        historyIndex: 2,
      },
    ];
    const onStep = vi.fn((dir: HistoryDirection) => {
      tabs = stepTabHistory(tabs, "tab_1", dir, stubDescribe);
    });

    const cleanup = registerSideButtonHistoryNavigation(target, {
      canNavigate: () => true,
      onNavigate: onStep,
    });

    dispatch("mousedown", 3);
    dispatch("mouseup", 3);
    expect(tabs[0].historyIndex).toBe(1);
    expect(tabs[0].title).toBe("Obj:obj_1");

    dispatch("mousedown", 3);
    dispatch("mouseup", 3);
    expect(tabs[0].historyIndex).toBe(0);
    expect(tabs[0].title).toBe("Home");

    // Further back is a no-op
    dispatch("mousedown", 3);
    dispatch("mouseup", 3);
    expect(tabs[0].historyIndex).toBe(0);

    dispatch("mousedown", 4);
    dispatch("mouseup", 4);
    expect(tabs[0].historyIndex).toBe(1);
    expect(tabs[0].title).toBe("Obj:obj_1");

    expect(onStep).toHaveBeenCalledTimes(4);
    cleanup();
  });
});

describe("draft object route lifecycle in tab history", () => {
  it("prunes an abandoned draft when navigating to another route or stepping back", () => {
    const startTabs: WorkspaceTab[] = [
      {
        id: "tab_1",
        title: "Home",
        icon: "home",
        history: [{ kind: "home" }],
        historyIndex: 0,
      },
    ];

    // Open draft from Home
    const withDraft = pushRouteToActiveTab(
      startTabs,
      "tab_1",
      { kind: "draft_object", draftId: "draft_1", typeId: "type_page" },
      { title: "Untitled", icon: "file-text" },
    );
    expect(withDraft[0].history).toEqual([
      { kind: "home" },
      { kind: "draft_object", draftId: "draft_1", typeId: "type_page" },
    ]);
    expect(withDraft[0].historyIndex).toBe(1);

    // Stepping back discards draft_1 so Forward does NOT resurface the empty draft
    const steppedBack = stepTabHistory(withDraft, "tab_1", "back", stubDescribe);
    expect(steppedBack[0].history).toEqual([{ kind: "home" }]);
    expect(steppedBack[0].historyIndex).toBe(0);
    expect(canStepTabHistory(steppedBack, "tab_1", "forward")).toBe(false);

    // Navigating away from draft_1 to another view removes draft_1 from history
    const navigatedAway = pushRouteToActiveTab(
      withDraft,
      "tab_1",
      { kind: "tag", tagId: "tag_1" },
      { title: "Tag:tag_1", icon: "hash" },
    );
    expect(navigatedAway[0].history).toEqual([
      { kind: "home" },
      { kind: "tag", tagId: "tag_1" },
    ]);
    expect(navigatedAway[0].historyIndex).toBe(1);
  });

  it("replaces a draft route in-place with a persisted object while preserving sessionKey", () => {
    const tabs: WorkspaceTab[] = [
      {
        id: "tab_1",
        title: "Untitled",
        icon: "file-text",
        history: [
          { kind: "home" },
          { kind: "draft_object", draftId: "draft_abc", typeId: "type_page" },
        ],
        historyIndex: 1,
      },
    ];

    const promoted = replaceDraftObjectInTabs(tabs, "draft_abc", "obj_real_1", {
      title: "My Real Note",
      icon: "file-text",
      color: "#2563EB",
    });

    expect(promoted[0].history).toEqual([
      { kind: "home" },
      { kind: "object", objectId: "obj_real_1", sessionKey: "draft_abc" },
    ]);
    expect(promoted[0].historyIndex).toBe(1);
    expect(promoted[0].title).toBe("My Real Note");
    expect(promoted[0].color).toBe("#2563EB");
  });

  it("discards an active draft and steps back cleanly to the preceding route", () => {
    const tabs: WorkspaceTab[] = [
      {
        id: "tab_1",
        title: "Untitled",
        icon: "file-text",
        history: [
          { kind: "object_type", typeId: "type_page" },
          { kind: "draft_object", draftId: "draft_xyz", typeId: "type_page" },
        ],
        historyIndex: 1,
      },
    ];

    const afterDiscard = removeDraftObjectFromTabs(tabs, "draft_xyz", stubDescribe);
    expect(afterDiscard[0].history).toEqual([{ kind: "object_type", typeId: "type_page" }]);
    expect(afterDiscard[0].historyIndex).toBe(0);
    expect(afterDiscard[0].title).toBe("Type:type_page");
  });
});
