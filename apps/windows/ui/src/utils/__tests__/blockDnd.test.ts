import { describe, expect, it } from "vitest";
import {
  computeBlockDropTarget,
  computeBlockMenuPosition,
  computeSubmenuPosition,
  countSelectedBlockStats,
  isReorderNoOp,
  reorderBlocksByIds,
  serializeBlocksMarkdown,
  serializeBlocksPlainText,
  type BlockLike,
  type BlockRectEntry,
} from "../blockDnd";

describe("reorderBlocksByIds & computeBlockDropTarget", () => {
  const mk = (id: string) => ({ id });

  it("moves a single block down, up, to top, and to tail accurately", () => {
    const list = [mk("a"), mk("b"), mk("c"), mk("d")];

    // Move 'a' (idx 0) after 'c' (insertIndex = 3) -> [b, c, a, d]
    expect(reorderBlocksByIds(list, new Set(["a"]), 3).map((x) => x.id)).toEqual([
      "b",
      "c",
      "a",
      "d",
    ]);

    // Move 'a' to very tail (insertIndex = 4) -> [b, c, d, a]
    expect(reorderBlocksByIds(list, new Set(["a"]), 4).map((x) => x.id)).toEqual([
      "b",
      "c",
      "d",
      "a",
    ]);

    // Move 'd' to top (insertIndex = 0) -> [d, a, b, c]
    expect(reorderBlocksByIds(list, new Set(["d"]), 0).map((x) => x.id)).toEqual([
      "d",
      "a",
      "b",
      "c",
    ]);

    // Move 'c' above 'b' (insertIndex = 1) -> [a, c, b, d]
    expect(reorderBlocksByIds(list, new Set(["c"]), 1).map((x) => x.id)).toEqual([
      "a",
      "c",
      "b",
      "d",
    ]);
  });

  it("returns the exact same array reference when drop is a no-op", () => {
    const list = [mk("a"), mk("b"), mk("c")];

    // Single block 'b' (index 1): inserting at 1 or 2 leaves order unchanged
    expect(reorderBlocksByIds(list, new Set(["b"]), 1)).toBe(list);
    expect(reorderBlocksByIds(list, new Set(["b"]), 2)).toBe(list);
    expect(isReorderNoOp(list, new Set(["b"]), 1)).toBe(true);
    expect(isReorderNoOp(list, new Set(["b"]), 2)).toBe(true);
    expect(isReorderNoOp(list, new Set(["b"]), 0)).toBe(false);
    expect(isReorderNoOp(list, new Set(["b"]), 3)).toBe(false);

    // Contiguous multi-selection {a, b}: inserting at 0, 1, or 2 is a no-op
    expect(reorderBlocksByIds(list, new Set(["a", "b"]), 0)).toBe(list);
    expect(reorderBlocksByIds(list, new Set(["a", "b"]), 1)).toBe(list);
    expect(reorderBlocksByIds(list, new Set(["a", "b"]), 2)).toBe(list);
    expect(reorderBlocksByIds(list, new Set(["a", "b"]), 3).map((x) => x.id)).toEqual([
      "c",
      "a",
      "b",
    ]);
  });

  it("preserves relative order when moving non-contiguous multi-selected blocks", () => {
    const list = [mk("a"), mk("b"), mk("c"), mk("d"), mk("e")];
    // Move {a, d} to before 'c' (insertIndex = 2) -> [b, a, d, c, e]
    expect(reorderBlocksByIds(list, new Set(["a", "d"]), 2).map((x) => x.id)).toEqual([
      "b",
      "a",
      "d",
      "c",
      "e",
    ]);
  });

  it("computes accurate drop slots and indicator coordinates from pointerY", () => {
    const rects: BlockRectEntry[] = [
      { id: "a", top: 100, bottom: 130, left: 300, right: 900 },
      { id: "b", top: 134, bottom: 164, left: 300, right: 900 },
      { id: "c", top: 168, bottom: 198, left: 300, right: 900 },
    ];

    // Hover top half of block 'a' while dragging 'c' -> insertIndex 0
    const topTarget = computeBlockDropTarget(110, rects, new Set(["c"]));
    expect(topTarget).toEqual({
      insertIndex: 0,
      indicatorY: 99,
      indicatorLeft: 300,
      indicatorWidth: 600,
      isNoOp: false,
    });

    // Hover bottom half of block 'a' while dragging 'c' -> insertIndex 1 (midpoint between a & b)
    const midTarget = computeBlockDropTarget(125, rects, new Set(["c"]));
    expect(midTarget).toEqual({
      insertIndex: 1,
      indicatorY: 132,
      indicatorLeft: 300,
      indicatorWidth: 600,
      isNoOp: false,
    });

    // Hover bottom half of block 'c' while dragging 'a' -> insertIndex 3 (tail)
    const tailTarget = computeBlockDropTarget(195, rects, new Set(["a"]));
    expect(tailTarget).toEqual({
      insertIndex: 3,
      indicatorY: 199,
      indicatorLeft: 300,
      indicatorWidth: 600,
      isNoOp: false,
    });

    // Hover own position -> isNoOp = true
    const selfTarget = computeBlockDropTarget(150, rects, new Set(["b"]));
    expect(selfTarget?.isNoOp).toBe(true);
  });
});

describe("computeBlockMenuPosition & computeSubmenuPosition", () => {
  const viewport = { width: 1440, height: 900 };

  it("opens block context menu to the left of the handle when room exists", () => {
    const pos = computeBlockMenuPosition(
      { left: 520, top: 220, right: 538, bottom: 242, width: 18, height: 22 },
      { width: 214, height: 390 },
      viewport,
      { containerLeft: 250 },
    );
    expect(pos).toEqual({
      left: 298, // 520 - 214 - 8
      top: 214, // 220 - 6
      side: "left",
    });
  });

  it("flips block context menu to the right when left margin is too narrow", () => {
    const pos = computeBlockMenuPosition(
      { left: 100, top: 220, right: 118, bottom: 242, width: 18, height: 22 },
      { width: 214, height: 390 },
      viewport,
      { containerLeft: 60 },
    );
    expect(pos).toEqual({
      left: 126, // 118 + 8
      top: 214,
      side: "right",
    });
  });

  it("clamps block context menu vertically within viewport bottom edge", () => {
    const pos = computeBlockMenuPosition(
      { left: 520, top: 760, right: 538, bottom: 782, width: 18, height: 22 },
      { width: 214, height: 390 },
      viewport,
    );
    expect(pos.top).toBe(500); // 900 - 390 - 10
  });

  it("opens flyout submenu to the right and flips left near viewport right edge", () => {
    const rightPos = computeSubmenuPosition(
      { left: 298, top: 220, right: 512, bottom: 252, width: 214, height: 32 },
      { width: 192, height: 150 },
      viewport,
    );
    expect(rightPos).toEqual({
      left: 518, // 512 + 6
      top: 214,
      side: "right",
    });

    const flippedPos = computeSubmenuPosition(
      { left: 1180, top: 220, right: 1394, bottom: 252, width: 214, height: 32 },
      { width: 192, height: 150 },
      viewport,
    );
    expect(flippedPos).toEqual({
      left: 982, // 1180 - 192 - 6
      top: 214,
      side: "left",
    });
  });
});

describe("serializeBlocksPlainText, serializeBlocksMarkdown & countSelectedBlockStats", () => {
  const sampleBlocks: BlockLike[] = [
    { id: "1", blockType: "heading2", content: "Plan for @[[obj_1|Release]]", props: {} },
    { id: "2", blockType: "todo", content: "Ship block D&D", props: { checked: true, indent: 1 } },
    { id: "3", blockType: "numbered", content: "First item", props: {} },
    { id: "4", blockType: "numbered", content: "Second item", props: {} },
    { id: "5", blockType: "toggle", content: "Details", props: { details: "Inner body" } },
  ];

  it("serializes plain text stripping mention syntax and including toggle details", () => {
    expect(serializeBlocksPlainText(sampleBlocks)).toBe(
      "Plan for Release\nShip block D&D\nFirst item\nSecond item\nDetails\nInner body",
    );
  });

  it("serializes markdown preserving headings, indentation, ordinals, and wikilinks", () => {
    expect(serializeBlocksMarkdown(sampleBlocks)).toBe(
      [
        "## Plan for [[Release]]",
        "  - [x] Ship block D&D",
        "1. First item",
        "2. Second item",
        "- **Details**\n  Inner body",
      ].join("\n"),
    );
  });

  it("counts blocks, chars, and words across mixed Japanese and English blocks", () => {
    const stats = countSelectedBlockStats([
      { id: "1", blockType: "paragraph", content: "Hello world", props: {} },
      { id: "2", blockType: "paragraph", content: "日本語テスト", props: {} },
    ]);
    expect(stats.blockCount).toBe(2);
    expect(stats.charCount).toBe(17);
    expect(stats.wordCount).toBe(8); // "Hello", "world", + 6 CJK chars
  });
});
