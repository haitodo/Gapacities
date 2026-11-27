import { describe, expect, it } from "vitest";
import { EditorState, TextSelection } from "prosemirror-state";
import {
  convertBlockNode,
  createToggleMarkCommand,
  detectPopoverTrigger,
  getActiveLinkRange,
  isMarkActive,
} from "../commands";
import {
  buildGapacitiesInputRulesPlugin,
  buildGapacitiesKeymapPlugins,
  createUniqueBlockIdPlugin,
} from "../plugins";
import { gapacitiesSchema } from "../schema";
import { parseBlocksToDoc, serializeDocToLocalBlocks } from "../serializer";

function createTestState(blocks: Parameters<typeof parseBlocksToDoc>[0]) {
  return EditorState.create({
    doc: parseBlocksToDoc(blocks),
    plugins: [createUniqueBlockIdPlugin()],
  });
}

describe("ProseMirror WYSIWYG commands & invariants", () => {
  it("applies, partially removes, and re-applies bold cleanly without exposing Markdown syntax", () => {
    let state = createTestState([
      { id: "p1", blockType: "paragraph", content: "とても長い文章です", props: {} },
    ]);

    // Select "とても長い文章" (positions 1..8 inside paragraph starting at 1)
    state = state.apply(state.tr.setSelection(TextSelection.create(state.doc, 1, 8)));
    expect(isMarkActive(state, "bold")).toBe(false);

    // Toggle bold ON
    createToggleMarkCommand("bold")(state, (tr) => {
      state = state.apply(tr);
    });
    expect(isMarkActive(state, "bold")).toBe(true);
    expect(serializeDocToLocalBlocks(state.doc)[0].content).toBe("**とても長い文章**です");

    // Partial unbold: select only the middle substring "長い" (positions 4..6)
    state = state.apply(state.tr.setSelection(TextSelection.create(state.doc, 4, 6)));
    expect(isMarkActive(state, "bold")).toBe(true);
    createToggleMarkCommand("bold")(state, (tr) => {
      state = state.apply(tr);
    });
    expect(isMarkActive(state, "bold")).toBe(false);
    expect(serializeDocToLocalBlocks(state.doc)[0].content).toBe("**とても**長い**文章**です");

    // Mixed range selection ("とても長い" = partially bold, partially plain) -> toggles whole range ON!
    state = state.apply(state.tr.setSelection(TextSelection.create(state.doc, 1, 6)));
    expect(isMarkActive(state, "bold")).toBe(false);
    createToggleMarkCommand("bold")(state, (tr) => {
      state = state.apply(tr);
    });
    expect(isMarkActive(state, "bold")).toBe(true);
    expect(serializeDocToLocalBlocks(state.doc)[0].content).toBe("**とても長い文章**です");
  });

  it("toggles formatting across multiple blocks seamlessly while skipping code blocks", () => {
    let state = createTestState([
      { id: "p1", blockType: "paragraph", content: "一段落目", props: {} },
      { id: "c1", blockType: "code", content: "const x = 1;", props: { language: "typescript" } },
      { id: "p2", blockType: "paragraph", content: "三段落目", props: {} },
    ]);

    state = state.apply(
      state.tr.setSelection(TextSelection.create(state.doc, 1, state.doc.content.size - 1)),
    );
    createToggleMarkCommand("italic")(state, (tr) => {
      state = state.apply(tr);
    });

    const blocks = serializeDocToLocalBlocks(state.doc);
    expect(blocks[0].content).toBe("*一段落目*");
    expect(blocks[1].content).toBe("const x = 1;");
    expect(blocks[2].content).toBe("*三段落目*");
  });

  it("supports underline, highlight, strike, and code marks cleanly (code excludes other marks)", () => {
    let state = createTestState([
      { id: "p1", blockType: "paragraph", content: "Hello", props: {} },
    ]);
    state = state.apply(state.tr.setSelection(TextSelection.create(state.doc, 1, 6)));

    createToggleMarkCommand("underline")(state, (tr) => {
      state = state.apply(tr);
    });
    createToggleMarkCommand("highlight")(state, (tr) => {
      state = state.apply(tr);
    });
    expect(isMarkActive(state, "underline")).toBe(true);
    expect(isMarkActive(state, "highlight")).toBe(true);
    expect(serializeDocToLocalBlocks(state.doc)[0].content).toBe("<u>==Hello==</u>");

    // Applying inline code excludes other marks cleanly
    createToggleMarkCommand("code")(state, (tr) => {
      state = state.apply(tr);
    });
    expect(isMarkActive(state, "code")).toBe(true);
    expect(isMarkActive(state, "underline")).toBe(false);
    expect(serializeDocToLocalBlocks(state.doc)[0].content).toBe("`Hello`");
  });

  it("detects active link range accurately when caret is collapsed inside a link", () => {
    let state = createTestState([
      { id: "p1", blockType: "paragraph", content: "参照: [公式ドキュメント](https://example.com/guide) です", props: {} },
    ]);
    // Place collapsed caret inside "公式ドキュメント"
    state = state.apply(state.tr.setSelection(TextSelection.create(state.doc, 7)));
    const range = getActiveLinkRange(state);
    expect(range).not.toBeNull();
    expect(range?.href).toBe("https://example.com/guide");
    expect(state.doc.textBetween(range!.from, range!.to)).toBe("公式ドキュメント");
  });

  it("detects /, +, @, [[, and # popover triggers accurately without crossing inline mention atoms", () => {
    const schema = gapacitiesSchema;
    const doc = schema.nodes.doc.create(null, [
      schema.nodes.paragraph.create({ id: "p1" }, [
        schema.nodes.mention.create({ objectId: "id-1", label: "既存リンク" }),
        schema.text(" @検索"),
      ]),
    ]);
    let state = EditorState.create({ doc });
    // Put caret at end of " @検索"
    const endPos = doc.child(0).nodeSize - 1;
    state = state.apply(state.tr.setSelection(TextSelection.create(state.doc, endPos)));
    const match = detectPopoverTrigger(state);
    expect(match).toEqual({
      kind: "mention",
      blockId: "p1",
      from: endPos - 3,
      to: endPos,
      query: "検索",
      trigger: "@",
    });

    // Slash trigger at block start
    let slashState = createTestState([{ id: "p2", blockType: "paragraph", content: "/head", props: {} }]);
    slashState = slashState.apply(
      slashState.tr.setSelection(TextSelection.create(slashState.doc, 6)),
    );
    expect(detectPopoverTrigger(slashState)).toEqual({
      kind: "slash",
      blockId: "p2",
      from: 1,
      to: 6,
      query: "head",
    });

    // Template dynamic variable `{{` trigger (enabled only in Template Studio)
    let varState = createTestState([
      { id: "p3", blockType: "paragraph", content: "定例 {{da", props: {} },
    ]);
    varState = varState.apply(
      varState.tr.setSelection(TextSelection.create(varState.doc, 8)),
    );
    expect(detectPopoverTrigger(varState)).toBeNull();
    expect(detectPopoverTrigger(varState, { enableTemplateVars: true })).toEqual({
      kind: "template_var",
      blockId: "p3",
      from: 4,
      to: 8,
      query: "da",
    });
  });

  it("enforces unique block IDs automatically when duplicate block IDs are inserted", () => {
    let state = createTestState([
      { id: "dup", blockType: "paragraph", content: "A", props: {} },
    ]);
    const dupPara = gapacitiesSchema.nodes.paragraph.create({ id: "dup" }, gapacitiesSchema.text("B"));
    state = state.apply(state.tr.insert(state.doc.content.size, dupPara));
    expect(state.doc.childCount).toBe(2);
    expect(state.doc.child(0).attrs.id).toBe("dup");
    expect(state.doc.child(1).attrs.id).not.toBe("dup");
    expect(String(state.doc.child(1).attrs.id).length).toBeGreaterThan(0);
  });

  it("preserves toggle details when converting a toggle block back to a paragraph", () => {
    const doc = parseBlocksToDoc([
      {
        id: "t1",
        blockType: "toggle",
        content: "見出し",
        props: { collapsed: false, details: "**詳細**" },
      },
    ]);
    const converted = convertBlockNode(doc.child(0), "paragraph");
    const serialized = serializeDocToLocalBlocks(gapacitiesSchema.nodes.doc.create(null, [converted]));
    expect(serialized[0].blockType).toBe("paragraph");
    expect(serialized[0].content).toBe("見出し\n**詳細**");
  });

  it("applies Markdown inline & block input rules cleanly via ProseMirror inputRules plugin", () => {
    const inputPlugin = buildGapacitiesInputRulesPlugin(() => undefined);
    const runTextInput = (state: EditorState, from: number, to: number, text: string): EditorState => {
      let next = state;
      const fakeView = {
        state,
        composing: false,
        dispatch(tr: import("prosemirror-state").Transaction) {
          next = state.apply(tr);
        },
      } as unknown as import("prosemirror-view").EditorView;
      const handled = inputPlugin.props.handleTextInput?.call(inputPlugin, fakeView, from, to, text, () => state.tr);
      if (!handled) {
        next = state.apply(state.tr.insertText(text, from, to));
      }
      return next;
    };

    // 1. Block heading prefix `# `
    let s1 = EditorState.create({
      doc: parseBlocksToDoc([{ id: "p1", blockType: "paragraph", content: "#", props: {} }]),
      plugins: [inputPlugin, createUniqueBlockIdPlugin()],
    });
    s1 = runTextInput(s1, 2, 2, " ");
    expect(serializeDocToLocalBlocks(s1.doc)[0].blockType).toBe("heading1");
    expect(serializeDocToLocalBlocks(s1.doc)[0].content).toBe("");

    // 2. Inline bold `これは**重要**` (Japanese CJK!) + clears storedMark afterwards
    let s2 = EditorState.create({
      doc: gapacitiesSchema.nodes.doc.create(null, [
        gapacitiesSchema.nodes.paragraph.create({ id: "p2" }, gapacitiesSchema.text("これは**重要*")),
      ]),
      plugins: [inputPlugin, createUniqueBlockIdPlugin()],
    });
    const endPos = s2.doc.child(0).nodeSize - 1;
    s2 = runTextInput(s2, endPos, endPos, "*");
    expect(serializeDocToLocalBlocks(s2.doc)[0].content).toBe("これは**重要**");
    expect(s2.doc.child(0).textContent).toBe("これは重要");
    expect(isMarkActive(s2, "bold")).toBe(false); // No sticky bold mark trap!

    // 2b. Inline italic `これは*斜体*` (Japanese CJK!)
    let s2b = EditorState.create({
      doc: gapacitiesSchema.nodes.doc.create(null, [
        gapacitiesSchema.nodes.paragraph.create({ id: "p2b" }, gapacitiesSchema.text("これは*斜体")),
      ]),
      plugins: [inputPlugin, createUniqueBlockIdPlugin()],
    });
    const endPos2b = s2b.doc.child(0).nodeSize - 1;
    s2b = runTextInput(s2b, endPos2b, endPos2b, "*");
    expect(serializeDocToLocalBlocks(s2b.doc)[0].content).toBe("これは*斜体*");
    expect(s2b.doc.child(0).textContent).toBe("これは斜体");
    expect(isMarkActive(s2b, "italic")).toBe(false);

    // 3. Typing first closing `*` of `**bold*` does NOT prematurely convert to italic
    let s3 = EditorState.create({
      doc: parseBlocksToDoc([{ id: "p3", blockType: "paragraph", content: "**bold", props: {} }]),
      plugins: [inputPlugin, createUniqueBlockIdPlugin()],
    });
    const endPos3 = s3.doc.child(0).nodeSize - 1;
    s3 = runTextInput(s3, endPos3, endPos3, "*");
    expect(s3.doc.child(0).textContent).toBe("**bold*");
    expect(s3.doc.child(0).child(0).marks).toHaveLength(0);

    // 4. Keymap plugins instantiate cleanly
    const keymaps = buildGapacitiesKeymapPlugins({
      onRequestLinkEdit: () => {},
      defaultGroupLabel: () => "Group",
    });
    expect(keymaps).toHaveLength(2);

    // 5. `#### ` converts paragraph to heading4
    let s4 = EditorState.create({
      doc: parseBlocksToDoc([{ id: "p4", blockType: "paragraph", content: "####", props: {} }]),
      plugins: [inputPlugin, createUniqueBlockIdPlugin()],
    });
    s4 = runTextInput(s4, 5, 5, " ");
    expect(serializeDocToLocalBlocks(s4.doc)[0].blockType).toBe("heading4");

    // 6. `#tag` trigger works right after Japanese punctuation (`。`, `」`) during live typing, but NOT mid-word (`C#`)
    let tagJp = EditorState.create({
      doc: gapacitiesSchema.nodes.doc.create(null, [
        gapacitiesSchema.nodes.paragraph.create({ id: "p5" }, gapacitiesSchema.text("読了。#漫")),
      ]),
    });
    tagJp = tagJp.apply(tagJp.tr.setSelection(TextSelection.create(tagJp.doc, 6)));
    expect(detectPopoverTrigger(tagJp)).toEqual({
      kind: "tag",
      blockId: "p5",
      from: 4,
      to: 6,
      query: "漫",
    });

    let midWord = createTestState([{ id: "p6", blockType: "paragraph", content: "C#12", props: {} }]);
    midWord = midWord.apply(midWord.tr.setSelection(TextSelection.create(midWord.doc, 5)));
    expect(detectPopoverTrigger(midWord)).toBeNull();
  });
});
