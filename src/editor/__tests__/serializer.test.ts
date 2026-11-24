import { describe, expect, it } from "vitest";
import { gapacitiesSchema } from "../schema";
import {
  parseBlocksToDoc,
  parseInlineMarkdownToNodes,
  parseMarkdownTextToBlockNodes,
  serializeDocToLocalBlocks,
  stripInlineFormattingToPlainText,
} from "../serializer";

describe("ProseMirror WYSIWYG serializer (lossless dual AST + Markdown projection)", () => {
  it("preserves Japanese punctuation inside bold marks losslessly without CommonMark flanking bugs", () => {
    const schema = gapacitiesSchema;
    const bold = schema.marks.bold.create();
    const doc = schema.nodes.doc.create(null, [
      schema.nodes.paragraph.create({ id: "b1", width: "standard" }, [
        schema.text("テスト"),
        schema.text("「重要」", [bold]),
        schema.text("確認"),
      ]),
    ]);

    const blocks = serializeDocToLocalBlocks(doc);
    expect(blocks).toHaveLength(1);
    expect(blocks[0].content).toBe("テスト**「重要」**確認");
    expect(Array.isArray(blocks[0].props.rich)).toBe(true);

    // Reload from blocks -> exact lossless ProseMirror doc!
    const reloaded = parseBlocksToDoc(blocks);
    expect(reloaded.toJSON()).toEqual(doc.toJSON());
  });

  it("preserves literal asterisks and special Markdown chars without escaping corruption", () => {
    const schema = gapacitiesSchema;
    const doc = schema.nodes.doc.create(null, [
      schema.nodes.paragraph.create({ id: "b2", width: "standard" }, [
        schema.text("計算式: 2 * 3 * 4 = 24 (**not bold**)"),
      ]),
    ]);

    const blocks = serializeDocToLocalBlocks(doc);
    expect(blocks[0].content).toBe("計算式: 2 * 3 * 4 = 24 (**not bold**)");
    expect(Array.isArray(blocks[0].props.rich)).toBe(true);

    // Reloading uses verified props.rich so literal asterisks do NOT turn into bold/italic!
    const reloaded = parseBlocksToDoc(blocks);
    const para = reloaded.child(0);
    expect(para.childCount).toBe(1);
    expect(para.child(0).marks).toHaveLength(0);
    expect(para.textContent).toBe("計算式: 2 * 3 * 4 = 24 (**not bold**)");
  });

  it("falls back to Markdown parser when external content edit diverges from cached props.rich", () => {
    const schema = gapacitiesSchema;
    const doc = schema.nodes.doc.create(null, [
      schema.nodes.paragraph.create({ id: "b3", width: "standard" }, [
        schema.text("古い", [schema.marks.bold.create()]),
      ]),
    ]);
    const blocks = serializeDocToLocalBlocks(doc);

    // Simulate external Markdown edit modifying content without updating props.rich
    blocks[0].content = "新しい *斜体* テキスト";
    const reloaded = parseBlocksToDoc(blocks);
    const para = reloaded.child(0);
    expect(para.textContent).toBe("新しい 斜体 テキスト");
    const serializedAgain = serializeDocToLocalBlocks(reloaded);
    expect(serializedAgain[0].content).toBe("新しい *斜体* テキスト");
  });

  it("round-trips all inline marks (bold, italic, underline, strike, highlight, code, link) and inline atoms (mention, tag, hard_break)", () => {
    const schema = gapacitiesSchema;
    const doc = schema.nodes.doc.create(null, [
      schema.nodes.paragraph.create({ id: "b4", width: "standard" }, [
        schema.text("太字", [schema.marks.bold.create()]),
        schema.text(" "),
        schema.text("斜体", [schema.marks.italic.create()]),
        schema.text(" "),
        schema.text("下線", [schema.marks.underline.create()]),
        schema.text(" "),
        schema.text("取消", [schema.marks.strike.create()]),
        schema.text(" "),
        schema.text("強調", [schema.marks.highlight.create()]),
        schema.text(" "),
        schema.text("let x = 1", [schema.marks.code.create()]),
        schema.text(" "),
        schema.text("Docs", [schema.marks.link.create({ href: "https://example.com/docs" })]),
        schema.text(" "),
        schema.nodes.mention.create({ objectId: "obj-123", label: "設計メモ" }),
        schema.text(" "),
        schema.nodes.tag.create({ name: "重要" }),
        schema.nodes.hard_break.create(),
        schema.text("2行目"),
      ]),
    ]);

    const blocks = serializeDocToLocalBlocks(doc);
    expect(blocks[0].content).toBe(
      "**太字** *斜体* <u>下線</u> ~~取消~~ ==強調== `let x = 1` [Docs](https://example.com/docs) @[[obj-123|設計メモ]] #重要\n2行目",
    );

    const reloaded = parseBlocksToDoc(blocks);
    expect(reloaded.toJSON()).toEqual(doc.toJSON());

    // Also verify parsing from pure Markdown without props.rich produces equivalent doc!
    const fromMarkdownOnly = parseBlocksToDoc([
      { id: "b4", blockType: "paragraph", content: blocks[0].content, props: {} },
    ]);
    expect(fromMarkdownOnly.toJSON()).toEqual(doc.toJSON());
  });

  it("blocks unsafe javascript: URLs during Markdown parsing and rich AST loading", () => {
    const nodes = parseInlineMarkdownToNodes("[evil](javascript:alert(1))");
    expect(nodes.every((n) => !n.marks.some((m) => m.type.name === "link"))).toBe(true);

    const doc = parseBlocksToDoc([
      {
        id: "sec1",
        blockType: "paragraph",
        content: "click",
        props: {
          rich: [{ type: "text", text: "click", marks: [{ type: "link", attrs: { href: "javascript:alert(1)" } }] }],
        },
      },
    ]);
    const textNode = doc.child(0).child(0);
    expect(textNode.marks).toHaveLength(0);
  });

  it("round-trips toggle blocks with rich summary and rich details", () => {
    const doc = parseBlocksToDoc([
      {
        id: "tog1",
        blockType: "toggle",
        content: "**概要**セクション",
        props: { collapsed: true, details: "詳細には *斜体* と @[[id-1|参照]] が含まれる" },
      },
    ]);

    const blocks = serializeDocToLocalBlocks(doc);
    expect(blocks[0].blockType).toBe("toggle");
    expect(blocks[0].content).toBe("**概要**セクション");
    expect(blocks[0].props.collapsed).toBe(true);
    expect(blocks[0].props.details).toBe("詳細には *斜体* と @[[id-1|参照]] が含まれる");

    const reloaded = parseBlocksToDoc(blocks);
    expect(reloaded.toJSON()).toEqual(doc.toJSON());
  });

  it("parses multi-line Markdown clipboard text into structured WYSIWYG block nodes", () => {
    const md = [
      "# 見出し1",
      "- **太字リスト**項目",
      "1. 番号項目",
      "- [x] 完了タスク",
      "> 引用メモ",
      "```rust",
      "fn main() {}",
      "```",
      "---",
    ].join("\n");

    const nodes = parseMarkdownTextToBlockNodes(md);
    expect(nodes.map((n) => n.type.name)).toEqual([
      "heading",
      "bullet",
      "numbered",
      "todo",
      "quote",
      "code_block",
      "divider",
    ]);
    expect(nodes[0].attrs.level).toBe(1);
    expect(nodes[3].attrs.checked).toBe(true);
    expect(nodes[5].attrs.language).toBe("rust");
    expect(nodes[5].textContent).toBe("fn main() {}");
  });

  it("strips inline formatting cleanly to plain text for outlines and previews", () => {
    expect(
      stripInlineFormattingToPlainText(
        "これは**太字**と*斜体*と<u>下線</u>と~~取消~~と==強調==と[リンク](https://example.com)と@[[uuid-1|設計書]]",
      ),
    ).toBe("これは太字と斜体と下線と取消と強調とリンクと@設計書");
  });
});
