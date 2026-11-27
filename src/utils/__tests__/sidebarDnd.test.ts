import { describe, expect, it } from "vitest";
import type { ObjectType } from "../../types/models";
import {
  applyObjectTypeSortOrder,
  computeSidebarDropTarget,
  evaluateSidebarDragIntent,
  isSidebarReorderNoOp,
  reorderObjectTypesById,
  type SidebarItemRect,
} from "../sidebarDnd";

describe("evaluateSidebarDragIntent (accidental-drag prevention)", () => {
  it("stays pending on normal clicks and sloppy micro-jitter clicks", () => {
    // Crisp click with 1px movement
    expect(evaluateSidebarDragIntent({ dx: 1, dy: 1, elapsedMs: 70 })).toBe("pending");

    // Sloppy fast click with 6px diagonal jitter
    expect(evaluateSidebarDragIntent({ dx: 6, dy: 7, elapsedMs: 110 })).toBe("pending");

    // Slow hesitant click with tiny movement (user pressed down and thought before releasing)
    expect(evaluateSidebarDragIntent({ dx: 2, dy: 3, elapsedMs: 500 })).toBe("pending");

    // Slow click drifting mostly horizontally below cancel threshold
    expect(evaluateSidebarDragIntent({ dx: 12, dy: 5, elapsedMs: 260 })).toBe("pending");
  });

  it("cancels row-body drag candidacy on horizontal glide toward the main canvas", () => {
    expect(evaluateSidebarDragIntent({ dx: 18, dy: 3, elapsedMs: 90 })).toBe("cancel");
    expect(evaluateSidebarDragIntent({ dx: -20, dy: 6, elapsedMs: 250 })).toBe("cancel");
  });

  it("activates immediately on deliberate vertical drag along the row list", () => {
    // Straight downward pull of 14px+ activates without waiting for hold delay
    expect(evaluateSidebarDragIntent({ dx: 2, dy: 15, elapsedMs: 75 })).toBe("activate");
    // Straight upward pull of 14px+ activates
    expect(evaluateSidebarDragIntent({ dx: -4, dy: -16, elapsedMs: 60 })).toBe("activate");
    // Diagonal 14px pull with too much horizontal component stays pending
    expect(evaluateSidebarDragIntent({ dx: 12, dy: 14, elapsedMs: 80 })).toBe("pending");
  });

  it("activates after deliberate press-and-hold followed by intentional vertical movement", () => {
    expect(evaluateSidebarDragIntent({ dx: 2, dy: 8, elapsedMs: 180 })).toBe("activate");
    expect(evaluateSidebarDragIntent({ dx: 7, dy: 6, elapsedMs: 220 })).toBe("activate");
    // Before hold delay expires, 8px vertical move stays pending
    expect(evaluateSidebarDragIntent({ dx: 1, dy: 8, elapsedMs: 140 })).toBe("pending");
  });
});

describe("reorderObjectTypesById, applyObjectTypeSortOrder & computeSidebarDropTarget", () => {
  const mk = (id: string) => ({ id });

  it("reorders items up, down, to head, and to tail cleanly", () => {
    const list = [mk("daily"), mk("page"), mk("project"), mk("book")];

    expect(reorderObjectTypesById(list, "book", 0).map((x) => x.id)).toEqual([
      "book",
      "daily",
      "page",
      "project",
    ]);

    expect(reorderObjectTypesById(list, "daily", 4).map((x) => x.id)).toEqual([
      "page",
      "project",
      "book",
      "daily",
    ]);

    expect(reorderObjectTypesById(list, "page", 3).map((x) => x.id)).toEqual([
      "daily",
      "project",
      "page",
      "book",
    ]);

    expect(reorderObjectTypesById(list, "project", 1).map((x) => x.id)).toEqual([
      "daily",
      "project",
      "page",
      "book",
    ]);
  });

  it("returns the exact same reference on no-op drops", () => {
    const list = [mk("a"), mk("b"), mk("c")];

    expect(reorderObjectTypesById(list, "b", 1)).toBe(list);
    expect(reorderObjectTypesById(list, "b", 2)).toBe(list);
    expect(isSidebarReorderNoOp(list, "b", 1)).toBe(true);
    expect(isSidebarReorderNoOp(list, "b", 2)).toBe(true);
    expect(isSidebarReorderNoOp(list, "b", 0)).toBe(false);
    expect(isSidebarReorderNoOp(list, "b", 3)).toBe(false);
  });

  it("updates sortOrder sequentially on optimistic ObjectType list", () => {
    const mkOt = (id: string, sortOrder: number): ObjectType => ({
      id,
      spaceId: "sp_1",
      slug: id,
      name: id,
      pluralName: `${id}s`,
      description: "",
      icon: "file-text",
      color: "#2563EB",
      layout: "standard",
      isBuiltin: false,
      sortOrder,
      propertiesSchema: [],
      uiConfig: {},
      objectCount: 0,
    });

    const input = [mkOt("book", 4), mkOt("daily", 0), mkOt("page", 1)];
    const updated = applyObjectTypeSortOrder(input);
    expect(updated.map((t) => [t.id, t.sortOrder])).toEqual([
      ["book", 0],
      ["daily", 1],
      ["page", 2],
    ]);
  });

  it("computes drop indicator coordinates and cancels safely when dragged far outside sidebar", () => {
    const rects: SidebarItemRect[] = [
      { id: "a", top: 200, bottom: 229, left: 12, right: 244 },
      { id: "b", top: 229, bottom: 258, left: 12, right: 244 },
      { id: "c", top: 258, bottom: 287, left: 12, right: 244 },
    ];
    const bounds = { top: 120, bottom: 600, left: 4, right: 256 };

    // Drag 'c' above 'a'
    const aboveA = computeSidebarDropTarget(120, 205, rects, "c", bounds);
    expect(aboveA).toEqual({
      insertIndex: 0,
      indicatorY: 200,
      indicatorLeft: 16,
      indicatorWidth: 224,
      isNoOp: false,
      isOutsideBounds: false,
      isIndicatorVisible: true,
    });

    // Drag 'a' below 'c'
    const belowC = computeSidebarDropTarget(120, 280, rects, "a", bounds);
    expect(belowC).toEqual({
      insertIndex: 3,
      indicatorY: 287,
      indicatorLeft: 16,
      indicatorWidth: 224,
      isNoOp: false,
      isOutsideBounds: false,
      isIndicatorVisible: true,
    });

    // Drag 'b' onto its own slot -> no-op
    const ownSlot = computeSidebarDropTarget(120, 240, rects, "b", bounds);
    expect(ownSlot?.isNoOp).toBe(true);
    expect(ownSlot?.isOutsideBounds).toBe(false);

    // Drag 'c' far into the main canvas horizontally -> treated as outside bounds / cancel
    const outsideRight = computeSidebarDropTarget(500, 205, rects, "c", bounds, 120);
    expect(outsideRight?.isOutsideBounds).toBe(true);
    expect(outsideRight?.isNoOp).toBe(true);

    // Indicator outside vertical scroll bounds is marked invisible
    const scrolledBounds = { top: 240, bottom: 270, left: 4, right: 256 };
    const clippedTop = computeSidebarDropTarget(120, 205, rects, "c", scrolledBounds);
    expect(clippedTop?.isIndicatorVisible).toBe(false);
  });
});
