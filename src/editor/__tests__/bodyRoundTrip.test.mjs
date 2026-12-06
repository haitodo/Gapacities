import { readFileSync, writeFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { gapacitiesSchema as schema } from "../schema";
import { localBlocksToBlockInputs, parseBlocksToDoc, serializeDocToLocalBlocks } from "../serializer";

const fixtureUrl = new URL(
  "../../../android/app/src/test/resources/windows-note-body-round-trip.json",
  import.meta.url,
);
const edit = {
  blockId: "aaaaaaaa-aa00-7000-8000-000000000001",
  nodeIndex: 1,
  expectedText: "「重要」",
  replacementText: "UpdatedViaAndroid42",
};
const tableId = "aaaaaaaa-aa00-7000-8000-000000000002";
const toggleId = "aaaaaaaa-aa00-7000-8000-000000000003";
const mentionId = "aaaaaaaa-aa00-7000-8000-000000000101";
const tagId = "aaaaaaaa-aa00-7000-8000-000000000201";
const literal = "Literal **not bold** #not-a-tag and 👩🏽‍💻";
const sortKeys = new Map([[edit.blockId, "I"], [tableId, "a1"], [toggleId, "a2"]]);

function windowsDoc(editedText) {
  const marked = (mark, text, attrs) => schema.text(text, [schema.marks[mark].create(attrs)]);
  return schema.nodes.doc.create(null, [
    schema.nodes.paragraph.create({ id: edit.blockId, width: "wide", indent: 1 }, [
      schema.text("日本語 🧪 "),
      marked("bold", editedText),
      schema.text(" · "),
      marked("italic", "斜体"),
      schema.text(" · "),
      marked("underline", "下線"),
      schema.text(" · "),
      marked("strike", "取消"),
      schema.text(" · "),
      marked("highlight", "強調"),
      schema.text(" · "),
      marked("code", "const x = `y`"),
      schema.text(" · "),
      marked("link", "公式資料", { href: "https://example.com/docs?q=notes#section" }),
      schema.text(" · "),
      schema.nodes.mention.create({ objectId: mentionId, label: "参照メモ" }),
      schema.text(" · "),
      schema.nodes.tag.create({ tagId, name: "設計" }),
      schema.nodes.hard_break.create(),
      schema.text(literal),
    ]),
    schema.nodes.table.create({
      id: tableId,
      headers: ["Service", "X | Y", "Rating"],
      alignments: ["left", "center", "right"],
      rows: [["Alpha", "68 | 90", "R&D"], ["☕", "#literal", "🙂"]],
      colWidths: [150, 220, 140],
      fitMode: "full",
    }),
    schema.nodes.toggle.create({ id: toggleId, collapsed: true }, [
      schema.nodes.toggle_summary.create(null, marked("bold", "概要")),
      schema.nodes.toggle_details.create(null, [
        marked("italic", "詳細"),
        schema.text(" "),
        schema.nodes.mention.create({ objectId: mentionId, label: "関連項目" }),
        schema.nodes.hard_break.create(),
        schema.text("**still literal** #still-literal"),
      ]),
    ]),
  ]);
}

function windowsSave(doc) {
  return localBlocksToBlockInputs(serializeDocToLocalBlocks(doc), sortKeys);
}

function withExtensionProps(blocks) {
  return blocks.map((block) => ({
    ...block,
    props: { ...block.props, extensionMetadata: { source: block.blockType, flags: [true, null] } },
  }));
}

const originalDoc = windowsDoc(edit.expectedText);
const editedDoc = windowsDoc(edit.replacementText);
const windowsBlocks = withExtensionProps(windowsSave(originalDoc));
const expectedAndroidBlock = withExtensionProps(windowsSave(editedDoc))[0];
const literalSibling = " **literal** #not-a-tag";
const nonCanonicalLinks = [
  ["https://EXAMPLE.com/notes", "https://example.com/notes"],
  ["https://example.com", "https://example.com/"],
  ["https://example.com:443/port", "https://example.com/port"],
].map(([href, canonicalHref]) => {
  const paragraph = schema.nodes.paragraph.create({ id: edit.blockId }, [
    schema.text("See", [schema.marks.link.create({ href })]),
    schema.text(literalSibling),
  ]);
  return { href, canonicalHref, block: windowsSave(schema.nodes.doc.create(null, [paragraph]))[0] };
});
if (process.env.GAPACITIES_REGENERATE_BODY_FIXTURE === "1") {
  const output = { windowsBlocks, edit, expectedAndroidBlock, nonCanonicalLinks };
  writeFileSync(fixtureUrl, `${JSON.stringify(output, null, 2)}\n`);
}
const fixture = JSON.parse(readFileSync(fixtureUrl, "utf8"));

function androidSavedBlocks() {
  const outputPath = process.env.GAPACITIES_ANDROID_BODY_OUTPUT;
  if (!outputPath) return [fixture.expectedAndroidBlock, ...fixture.windowsBlocks.slice(1)];
  const output = JSON.parse(readFileSync(outputPath, "utf8").replace(/^\uFEFF/, ""));
  const blocks = Array.isArray(output) ? output : output.blocks;
  return blocks.map(({ id, sortKey, blockType, content, props }) => ({ id, sortKey, blockType, content, props }));
}

describe("Windows and Android note-body round trip", () => {
  it("starts with a body serialized by the Windows editor", () => {
    expect(fixture.windowsBlocks).toEqual(windowsBlocks);
    expect(fixture.edit).toEqual(edit);
    expect(fixture.nonCanonicalLinks).toEqual(nonCanonicalLinks);
    expect(parseBlocksToDoc(fixture.windowsBlocks).toJSON()).toEqual(originalDoc.toJSON());
  });

  it("reopens the Android payload through its exact AST and saves it on Windows", () => {
    const blocks = androidSavedBlocks();
    expect(blocks).toEqual([expectedAndroidBlock, ...windowsBlocks.slice(1)]);
    const reopened = parseBlocksToDoc(blocks);
    expect(reopened.toJSON()).toEqual(editedDoc.toJSON());
    expect(windowsSave(reopened)).toEqual(windowsSave(editedDoc));

    const markdownOnly = [{ ...blocks[0], props: { ...blocks[0].props, rich: undefined } }, ...blocks.slice(1)];
    expect(parseBlocksToDoc(markdownOnly).toJSON()).not.toEqual(reopened.toJSON());
    expect(reopened.firstChild.lastChild.text).toBe(literal);
    expect(reopened.firstChild.lastChild.marks).toEqual([]);
  });

  it.each(nonCanonicalLinks)("falls back when Windows normalizes $href and the AST projection changes", ({ block, canonicalHref }) => {
    const reopened = parseBlocksToDoc([block]);
    const markdownOnly = parseBlocksToDoc([{ ...block, props: {} }]);
    expect(reopened.toJSON()).toEqual(markdownOnly.toJSON());
    expect(reopened.firstChild.lastChild.type.name).toBe("tag");
    expect(windowsSave(reopened)[0].content).toBe(`[See](${canonicalHref})${literalSibling}`);
  });
});
