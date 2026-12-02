import { describe, expect, it } from "vitest";
import { parseLabeledUrl } from "../../utils/url";
import { gapacitiesSchema } from "../schema";
import {
  computePreservedSortKeys,
  localBlocksToBlockInputs,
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

  it("round-trips attachment blocks with assetId, caption, and width", () => {
    const doc = parseBlocksToDoc([
      {
        id: "att1",
        blockType: "attachment",
        content: "",
        props: { assetId: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef", caption: "仕様書 PDF", width: "wide" },
      },
    ]);
    const serialized = serializeDocToLocalBlocks(doc);
    expect(serialized).toHaveLength(1);
    expect(serialized[0].blockType).toBe("attachment");
    expect(serialized[0].props.assetId).toBe(
      "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
    );
    expect(serialized[0].props.caption).toBe("仕様書 PDF");
    expect(serialized[0].props.width).toBe("wide");

    const reloaded = parseBlocksToDoc(serialized);
    expect(reloaded.toJSON()).toEqual(doc.toJSON());
  });

  it("preserves fractional sortKeys on unmoved blocks via LIS while nulling inserted or moved blocks", () => {
    const known = new Map<string, string>([
      ["b1", "a0"],
      ["b2", "a1"],
      ["b3", "a2"],
      ["b4", "a3"],
    ]);

    // Insert new block "b_new" in the middle -> b1..b4 all keep their sortKey, only b_new gets null
    const withInsert = [
      { id: "b1", blockType: "paragraph" as const, content: "1", props: {} },
      { id: "b2", blockType: "paragraph" as const, content: "2", props: {} },
      { id: "b_new", blockType: "paragraph" as const, content: "new", props: {} },
      { id: "b3", blockType: "paragraph" as const, content: "3", props: {} },
      { id: "b4", blockType: "paragraph" as const, content: "4", props: {} },
    ];
    expect(computePreservedSortKeys(withInsert, known)).toEqual(["a0", "a1", null, "a2", "a3"]);

    // Move b4 to index 1 -> b1, b2, b3 stay strictly increasing ("a0" < "a1" < "a2"), only moved b4 gets null!
    const withMove = [
      { id: "b1", blockType: "paragraph" as const, content: "1", props: {} },
      { id: "b4", blockType: "paragraph" as const, content: "4", props: {} },
      { id: "b2", blockType: "paragraph" as const, content: "2", props: {} },
      { id: "b3", blockType: "paragraph" as const, content: "3", props: {} },
    ];
    const inputs = localBlocksToBlockInputs(withMove, known);
    expect(inputs.map((i) => i.sortKey)).toEqual(["a0", null, "a1", "a2"]);
  });

  it("round-trips GFM Markdown tables, heading4, universal indents (0..4), and media refObjectId", () => {
    const md = [
      "#### 小見出し4",
      "| 項目 | 揃え | リンク |",
      "| :--- | :---: | ---: |",
      "| サンプル項目 | 中央値 | @[[obj-1|参照ノート]] |",
      "| 備考\\|注記 | OK | 100 |",
    ].join("\n");

    const parsedNodes = parseMarkdownTextToBlockNodes(md);
    expect(parsedNodes).toHaveLength(2);
    expect(parsedNodes[0].type.name).toBe("heading");
    expect(parsedNodes[0].attrs.level).toBe(4);
    expect(parsedNodes[1].type.name).toBe("table");
    expect(parsedNodes[1].attrs.headers).toEqual(["項目", "揃え", "リンク"]);
    expect(parsedNodes[1].attrs.alignments).toEqual(["left", "center", "right"]);
    expect(parsedNodes[1].attrs.rows).toEqual([
      ["サンプル項目", "中央値", "@[[obj-1|参照ノート]]"],
      ["備考|注記", "OK", "100"],
    ]);

    const doc = gapacitiesSchema.nodes.doc.create(null, [
      ...parsedNodes,
      gapacitiesSchema.nodes.paragraph.create(
        { id: "ind_p", indent: 4, width: "standard" },
        gapacitiesSchema.text("深いインデント段落"),
      ),
      gapacitiesSchema.nodes.image.create({
        id: "img_ref",
        mediaId: "asset-1",
        caption: "",
        refObjectId: "img-obj-99",
        refObjectTitle: "スクショ",
      }),
    ]);

    const localBlocks = serializeDocToLocalBlocks(doc);
    expect(localBlocks[0].blockType).toBe("heading4");
    expect(localBlocks[1].blockType).toBe("table");
    expect(localBlocks[2].props.indent).toBe(4);
    expect(localBlocks[3].props.refObjectId).toBe("img-obj-99");
    expect(localBlocks[3].props.refObjectTitle).toBe("スクショ");

    const reloaded = parseBlocksToDoc(localBlocks);
    expect(reloaded.toJSON()).toEqual(doc.toJSON());
  });

  it("supports Japanese punctuation #tag boundaries and filters unknown #hashtags on paste via allowedTagNames", () => {
    const allowed = new Set(["映画", "poem"]);
    const nodes = parseInlineMarkdownToNodes(
      "今日は映画を観た。#映画 「名作」#poem 注目: #トピックA #トピックB",
      { allowedTagNames: allowed },
    );
    const tagNodes = nodes.filter((n) => n.type.name === "tag");
    expect(tagNodes.map((n) => n.attrs.name)).toEqual(["映画", "poem"]);
    const fullText = nodes
      .map((n) => (n.type.name === "tag" ? `#${n.attrs.name}` : n.text || ""))
      .join("");
    expect(fullText).toBe(
      "今日は映画を観た。#映画 「名作」#poem 注目: #トピックA #トピックB",
    );
  });

  it("parses Capacities short delimiter tables (`:--`, `:-`) and unpiped GFM tables", () => {
    const shortMd = [
      "| A | B | C |",
      "| :-- | :-: | -: |",
      "| 1 | 2 | 3 |",
    ].join("\n");
    const shortNodes = parseMarkdownTextToBlockNodes(shortMd);
    expect(shortNodes).toHaveLength(1);
    expect(shortNodes[0].type.name).toBe("table");
    expect(shortNodes[0].attrs.alignments).toEqual(["left", "center", "right"]);

    const unpipedMd = ["項目 | 値", "-- | --:", "Alpha | 42"].join("\n");
    const unpipedNodes = parseMarkdownTextToBlockNodes(unpipedMd);
    expect(unpipedNodes).toHaveLength(1);
    expect(unpipedNodes[0].type.name).toBe("table");
    expect(unpipedNodes[0].attrs.headers).toEqual(["項目", "値"]);
    expect(unpipedNodes[0].attrs.alignments).toEqual(["left", "right"]);
    expect(unpipedNodes[0].attrs.rows).toEqual([["Alpha", "42"]]);
  });

  it("parses Capacities Markdown labeled URLs cleanly", () => {
    expect(parseLabeledUrl("[公式サイト](https://example.com/)")).toEqual({
      label: "公式サイト",
      url: "https://example.com/",
    });
    expect(parseLabeledUrl("https://example.com/path")).toEqual({
      label: null,
      url: "https://example.com/path",
    });
  });

  it("round-trips ID-bound #[[tagId|name]] inline tags for zero-rewrite tag renames", () => {
    const schema = gapacitiesSchema;
    const doc = schema.nodes.doc.create(null, [
      schema.nodes.paragraph.create({ id: "b_tag_id", width: "standard" }, [
        schema.text("参照タグ: "),
        schema.nodes.tag.create({ tagId: "tag_abc123", name: "セキュリティ" }),
        schema.text(" と "),
        schema.nodes.tag.create({ name: "旧形式" }),
      ]),
    ]);
    const blocks = serializeDocToLocalBlocks(doc);
    expect(blocks[0].content).toBe("参照タグ: #[[tag_abc123|セキュリティ]] と #旧形式");

    const reloaded = parseBlocksToDoc(blocks);
    expect(reloaded.toJSON()).toEqual(doc.toJSON());

    const fromMarkdown = parseBlocksToDoc([
      { id: "b_tag_id", blockType: "paragraph", content: blocks[0].content, props: {} },
    ]);
    expect(fromMarkdown.toJSON()).toEqual(doc.toJSON());
  });
});
