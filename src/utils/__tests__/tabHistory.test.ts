import { describe, expect, it } from "vitest";
import type { AppRoute, WorkspaceTab } from "../../types/models";
import { removeDeletedObjectFromTabs, type TabRouteMeta } from "../tabHistory";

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
