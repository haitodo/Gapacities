import { describe, expect, it } from "vitest";
import {
  detectActiveInlineFormats,
  hasRichMarkup,
  RICH_INLINE_TOKEN_RE,
  toggleInlineFormat,
} from "../richText";
import { computeSelectionToolbarPosition } from "../selectionToolbar";

describe("computeSelectionToolbarPosition (Capacities floating selection toolbar)", () => {
  const viewport = { width: 1440, height: 900 };
  const container = { left: 250, top: 76, right: 1400, bottom: 900 };
  const toolbar = { width: 136, height: 33 };

  it("places toolbar centered directly above a mid-line selection with 8px gap", () => {
    const pos = computeSelectionToolbarPosition(
      [{ left: 600, top: 260, right: 740, bottom: 284 }],
      toolbar,
      container,
      viewport,
    );
    expect(pos).toEqual({
      visible: true,
      left: 602, // (600 + 740) / 2 - 136 / 2 = 670 - 68 = 602
      top: 219, // 260 - 33 - 8 = 219
      placement: "above",
    });
  });

  it("anchors above line 1 and centers horizontally across multi-line selections", () => {
    const pos = computeSelectionToolbarPosition(
      [
        { left: 700, top: 260, right: 1000, bottom: 284 },
        { left: 400, top: 284, right: 1000, bottom: 308 },
        { left: 400, top: 308, right: 620, bottom: 332 },
      ],
      toolbar,
      container,
      viewport,
    );
    expect(pos).toEqual({
      visible: true,
      left: 632, // (400 + 1000) / 2 - 68 = 700 - 68 = 632
      top: 219, // anchored above line 1 (top=260)
      placement: "above",
    });
  });

  it("flips below the selection when too close to the scroll container top edge", () => {
    const pos = computeSelectionToolbarPosition(
      [{ left: 600, top: 88, right: 740, bottom: 112 }],
      toolbar,
      container,
      viewport,
    );
    expect(pos).toEqual({
      visible: true,
      left: 602,
      top: 120, // 112 + 8 = 120
      placement: "below",
    });
  });

  it("flips below the visible line when line 1 scrolls above the topbar", () => {
    const pos = computeSelectionToolbarPosition(
      [
        { left: 500, top: 48, right: 900, bottom: 72 }, // scrolled above container.top=76
        { left: 500, top: 76, right: 720, bottom: 100 }, // visible at top of scroll pane
      ],
      toolbar,
      container,
      viewport,
    );
    expect(pos).toEqual({
      visible: true,
      left: 542, // (500 + 720) / 2 - 68 = 610 - 68 = 542
      top: 108, // 100 + 8 = 108
      placement: "below",
    });
  });

  it("hides toolbar when selection scrolls completely outside visible container bounds", () => {
    const above = computeSelectionToolbarPosition(
      [{ left: 500, top: 20, right: 700, bottom: 44 }],
      toolbar,
      container,
      viewport,
    );
    expect(above.visible).toBe(false);

    const below = computeSelectionToolbarPosition(
      [{ left: 500, top: 920, right: 700, bottom: 944 }],
      toolbar,
      container,
      viewport,
    );
    expect(below.visible).toBe(false);
  });

  it("clamps horizontally within the editor pane near left and right edges", () => {
    const leftEdge = computeSelectionToolbarPosition(
      [{ left: 260, top: 260, right: 280, bottom: 284 }],
      toolbar,
      container,
      viewport,
    );
    expect(leftEdge.visible).toBe(true);
    expect(leftEdge.left).toBe(258); // container.left (250) + paneMargin (8)

    const rightEdge = computeSelectionToolbarPosition(
      [{ left: 1360, top: 260, right: 1390, bottom: 284 }],
      toolbar,
      container,
      viewport,
    );
    expect(rightEdge.visible).toBe(true);
    expect(rightEdge.left).toBe(1256); // container.right (1400) - paneMargin (8) - width (136)
  });

  it("clamps safely inside viewport when a giant selection fills the whole scroll area", () => {
    const pos = computeSelectionToolbarPosition(
      [{ left: 400, top: 60, right: 900, bottom: 920 }],
      toolbar,
      container,
      viewport,
    );
    expect(pos.visible).toBe(true);
    expect(pos.top).toBe(80); // container.top (76) + 4
  });
});

describe("inline format detection & toggling (richText)", () => {
  it("supports bold+italic triple-asterisk markup detection and tokenization", () => {
    expect(hasRichMarkup("***強調テスト***")).toBe(true);
    const matches = Array.from("前 ***強調テスト*** 後".matchAll(RICH_INLINE_TOKEN_RE)).map((m) => m[0]);
    expect(matches).toEqual(["***強調テスト***"]);
  });

  it("wraps and unwraps bold, italic, strikethrough, and code while preserving inner selection", () => {
    const base = "Hello world!";
    // Select "world" [6, 11]
    const b1 = toggleInlineFormat(base, 6, 11, "bold");
    expect(b1).toEqual({ content: "Hello **world**!", selectionStart: 8, selectionEnd: 13 });
    expect(detectActiveInlineFormats(b1.content, b1.selectionStart, b1.selectionEnd)).toEqual({
      bold: true,
      italic: false,
      strike: false,
      code: false,
    });

    // Toggle bold off -> back to original
    const b0 = toggleInlineFormat(b1.content, b1.selectionStart, b1.selectionEnd, "bold");
    expect(b0).toEqual({ content: base, selectionStart: 6, selectionEnd: 11 });

    // Strikethrough & code toggle
    const s1 = toggleInlineFormat(base, 6, 11, "strike");
    expect(s1).toEqual({ content: "Hello ~~world~~!", selectionStart: 8, selectionEnd: 13 });
    expect(detectActiveInlineFormats(s1.content, s1.selectionStart, s1.selectionEnd).strike).toBe(true);
    expect(toggleInlineFormat(s1.content, s1.selectionStart, s1.selectionEnd, "strike")).toEqual({
      content: base,
      selectionStart: 6,
      selectionEnd: 11,
    });

    const c1 = toggleInlineFormat(base, 6, 11, "code");
    expect(c1).toEqual({ content: "Hello `world`!", selectionStart: 7, selectionEnd: 12 });
    expect(detectActiveInlineFormats(c1.content, c1.selectionStart, c1.selectionEnd).code).toBe(true);
    expect(toggleInlineFormat(c1.content, c1.selectionStart, c1.selectionEnd, "code")).toEqual({
      content: base,
      selectionStart: 6,
      selectionEnd: 11,
    });
  });

  it("handles combining and independently untoggling Bold + Italic (***text***)", () => {
    const base = "日本語テキストです";
    // Select "テキスト" [3, 7]
    const bold = toggleInlineFormat(base, 3, 7, "bold");
    expect(bold.content).toBe("日本語**テキスト**です");

    const boldItalic = toggleInlineFormat(bold.content, bold.selectionStart, bold.selectionEnd, "italic");
    expect(boldItalic).toEqual({
      content: "日本語***テキスト***です",
      selectionStart: 6,
      selectionEnd: 10,
    });
    expect(
      detectActiveInlineFormats(boldItalic.content, boldItalic.selectionStart, boldItalic.selectionEnd),
    ).toEqual({
      bold: true,
      italic: true,
      strike: false,
      code: false,
    });

    // Untoggle Bold while keeping Italic
    const onlyItalic = toggleInlineFormat(
      boldItalic.content,
      boldItalic.selectionStart,
      boldItalic.selectionEnd,
      "bold",
    );
    expect(onlyItalic).toEqual({
      content: "日本語*テキスト*です",
      selectionStart: 4,
      selectionEnd: 8,
    });
    expect(
      detectActiveInlineFormats(onlyItalic.content, onlyItalic.selectionStart, onlyItalic.selectionEnd),
    ).toEqual({
      bold: false,
      italic: true,
      strike: false,
      code: false,
    });

    // Untoggle Italic from ***text*** while keeping Bold
    const onlyBold = toggleInlineFormat(
      boldItalic.content,
      boldItalic.selectionStart,
      boldItalic.selectionEnd,
      "italic",
    );
    expect(onlyBold).toEqual({
      content: "日本語**テキスト**です",
      selectionStart: 5,
      selectionEnd: 9,
    });
    expect(detectActiveInlineFormats(onlyBold.content, onlyBold.selectionStart, onlyBold.selectionEnd)).toEqual({
      bold: true,
      italic: false,
      strike: false,
      code: false,
    });
  });

  it("handles nested bold + strikethrough (**~~text~~**) and selecting with markers included", () => {
    const b = toggleInlineFormat("alpha beta", 6, 10, "bold");
    const bs = toggleInlineFormat(b.content, b.selectionStart, b.selectionEnd, "strike");
    expect(bs).toEqual({ content: "alpha **~~beta~~**", selectionStart: 10, selectionEnd: 14 });
    expect(detectActiveInlineFormats(bs.content, bs.selectionStart, bs.selectionEnd)).toEqual({
      bold: true,
      italic: false,
      strike: true,
      code: false,
    });

    // Toggle outer bold off while preserving inner strikethrough
    const onlyStrike = toggleInlineFormat(bs.content, bs.selectionStart, bs.selectionEnd, "bold");
    expect(onlyStrike).toEqual({ content: "alpha ~~beta~~", selectionStart: 8, selectionEnd: 12 });

    // Selecting including markers "**hello**"
    expect(detectActiveInlineFormats("**hello**", 0, 9).bold).toBe(true);
    expect(toggleInlineFormat("**hello**", 0, 9, "bold")).toEqual({
      content: "hello",
      selectionStart: 0,
      selectionEnd: 5,
    });
  });

  it("does not misclassify two separate formatted spans (*a* and *b*) as a single italic span", () => {
    expect(detectActiveInlineFormats("*a* and *b*", 0, 11).italic).toBe(false);
    expect(detectActiveInlineFormats("**a** and **b**", 0, 15).bold).toBe(false);
    expect(detectActiveInlineFormats("~~a~~ and ~~b~~", 0, 15).strike).toBe(false);
    expect(detectActiveInlineFormats("`a` and `b`", 0, 11).code).toBe(false);
  });
});
