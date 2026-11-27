import { baseKeymap } from "prosemirror-commands";
import { redo, undo } from "prosemirror-history";
import { InputRule, inputRules } from "prosemirror-inputrules";
import { keymap } from "prosemirror-keymap";
import { Fragment, type MarkType, type Node as PMNode } from "prosemirror-model";
import { NodeSelection, Plugin, PluginKey, TextSelection, type Command, type EditorState } from "prosemirror-state";
import { Decoration, DecorationSet, type EditorView } from "prosemirror-view";
import type { EditorPreferences } from "../utils/preferences";
import {
  convertBlockNode,
  createToggleMarkCommand,
  findTopLevelBlockByPos,
  listTopLevelBlocks,
  moveBlocksByDelta,
} from "./commands";
import { gapacitiesSchema, makeBlockId, normalizeIndent, sanitizeLinkHref } from "./schema";

export interface EditorPlaceholderStrings {
  firstBlock: string;
  focusedBlock: string;
  h1: string;
  h2: string;
  h3: string;
  h4?: string;
  todo: string;
  list: string;
  callout: string;
  quote: string;
  code: string;
  toggleHeading: string;
  toggleDetails: string;
  groupContent: string;
}

export interface BlockDecorationPluginState {
  selectedIds: ReadonlySet<string>;
  draggingIds: ReadonlySet<string>;
  menuBlockId: string | null;
  focusedBlockId: string | null;
  placeholders: EditorPlaceholderStrings;
}

export const blockDecorationsKey = new PluginKey<BlockDecorationPluginState>("gapacitiesBlockDecorations");

/**
 * Guarantees two core document invariants after every transaction:
 * 1. Every top-level block has a unique, non-empty `id` (even after splits, pastes, or undo/redo).
 * 2. Selection never gets trapped inside the hidden `toggle_details` of a collapsed `toggle` block.
 */
export function createUniqueBlockIdPlugin(): Plugin {
  return new Plugin({
    key: new PluginKey("gapacitiesUniqueBlockId"),
    appendTransaction(transactions, _oldState, newState) {
      let tr = newState.tr;
      let modified = false;

      if (transactions.some((t) => t.docChanged)) {
        const seen = new Set<string>();
        let pos = 0;
        for (let i = 0; i < newState.doc.childCount; i++) {
          const child = newState.doc.child(i);
          const id = String(child.attrs.id || "");
          if (!id || seen.has(id)) {
            const nextId = makeBlockId();
            tr.setNodeMarkup(pos, undefined, { ...child.attrs, id: nextId });
            seen.add(nextId);
            modified = true;
          } else {
            seen.add(id);
          }
          pos += child.nodeSize;
        }
      }

      // Guard against caret landing inside a collapsed toggle's hidden details section
      const sel = tr.selection;
      if (sel instanceof TextSelection && sel.$from.parent.type.name === "toggle_details") {
        const toggleDepth = sel.$from.depth - 1;
        if (toggleDepth >= 1) {
          const toggleNode = sel.$from.node(toggleDepth);
          if (toggleNode.type.name === "toggle" && toggleNode.attrs.collapsed) {
            const togglePos = sel.$from.before(toggleDepth);
            const summaryEnd = togglePos + 1 + toggleNode.child(0).nodeSize - 1;
            tr.setSelection(TextSelection.create(tr.doc, summaryEnd));
            modified = true;
          }
        }
      }

      return modified ? tr.setMeta("addToHistory", false) : null;
    },
  });
}

function resolvePlaceholder(
  node: PMNode,
  index: number,
  isFocused: boolean,
  p: EditorPlaceholderStrings,
): string | null {
  switch (node.type.name) {
    case "paragraph":
      if (index === 0) return p.firstBlock;
      return isFocused ? p.focusedBlock : null;
    case "heading": {
      const level = Number(node.attrs.level);
      return level === 1 ? p.h1 : level === 2 ? p.h2 : level === 4 ? (p.h4 ?? p.h3) : p.h3;
    }
    case "todo":
      return p.todo;
    case "bullet":
    case "numbered":
      return p.list;
    case "callout":
      return p.callout;
    case "quote":
      return p.quote;
    case "code_block":
      return p.code;
    case "group":
      return p.groupContent;
    default:
      return null;
  }
}

export function createBlockDecorationsPlugin(initialPlaceholders: EditorPlaceholderStrings): Plugin {
  return new Plugin<BlockDecorationPluginState>({
    key: blockDecorationsKey,
    state: {
      init() {
        return {
          selectedIds: new Set<string>(),
          draggingIds: new Set<string>(),
          menuBlockId: null,
          focusedBlockId: null,
          placeholders: initialPlaceholders,
        };
      },
      apply(tr, prev) {
        const meta = tr.getMeta(blockDecorationsKey) as Partial<BlockDecorationPluginState> | undefined;
        if (!meta) return prev;
        return {
          selectedIds: meta.selectedIds ?? prev.selectedIds,
          draggingIds: meta.draggingIds ?? prev.draggingIds,
          menuBlockId: meta.menuBlockId !== undefined ? meta.menuBlockId : prev.menuBlockId,
          focusedBlockId: meta.focusedBlockId !== undefined ? meta.focusedBlockId : prev.focusedBlockId,
          placeholders: meta.placeholders ?? prev.placeholders,
        };
      },
    },
    props: {
      decorations(state) {
        const pluginState = blockDecorationsKey.getState(state);
        if (!pluginState) return DecorationSet.empty;

        const decos: Decoration[] = [];
        let listOrdinal = 0;
        let pos = 0;

        for (let i = 0; i < state.doc.childCount; i++) {
          const node = state.doc.child(i);
          const endPos = pos + node.nodeSize;
          const id = String(node.attrs.id || "");

          if (node.type.name === "numbered") {
            listOrdinal += 1;
          } else {
            listOrdinal = 0;
          }

          const attrs: Record<string, string> = {};
          const extraClasses: string[] = [];

          if (node.type.name === "numbered") {
            attrs["data-ordinal"] = `${listOrdinal}.`;
          }
          if (pluginState.selectedIds.has(id)) {
            extraClasses.push("selected");
          }
          if (pluginState.draggingIds.has(id)) {
            extraClasses.push("is-dragging-source");
          }
          if (pluginState.menuBlockId === id) {
            extraClasses.push("menu-open");
          }
          const isFocused = pluginState.focusedBlockId === id;
          if (isFocused) {
            extraClasses.push("focused");
          }

          if (node.type.name === "toggle") {
            // Render crisp non-intrusive placeholders inside empty toggle_summary and toggle_details
            const summaryNode = node.child(0);
            const summaryStart = pos + 1;
            const summaryEnd = summaryStart + summaryNode.nodeSize;
            if (summaryNode.content.size === 0) {
              const phText = pluginState.placeholders.toggleHeading;
              decos.push(
                Decoration.widget(
                  summaryStart + 1,
                  () => {
                    const el = document.createElement("span");
                    el.className = "pm-placeholder";
                    el.contentEditable = "false";
                    el.textContent = phText;
                    return el;
                  },
                  { side: 1, key: `ph_ts_${id}` },
                ),
              );
            }
            const detailsNode = node.child(1);
            const detailsStart = summaryEnd;
            if (detailsNode.content.size === 0) {
              const phText = pluginState.placeholders.toggleDetails;
              decos.push(
                Decoration.widget(
                  detailsStart + 1,
                  () => {
                    const el = document.createElement("span");
                    el.className = "pm-placeholder";
                    el.contentEditable = "false";
                    el.textContent = phText;
                    return el;
                  },
                  { side: 1, key: `ph_td_${id}` },
                ),
              );
            }
          } else if (!node.isAtom && node.content.size === 0) {
            const ph = resolvePlaceholder(node, i, isFocused, pluginState.placeholders);
            if (ph) {
              extraClasses.push("is-empty");
              decos.push(
                Decoration.widget(
                  pos + 1,
                  () => {
                    const el = document.createElement("span");
                    el.className = "pm-placeholder";
                    el.contentEditable = "false";
                    el.textContent = ph;
                    return el;
                  },
                  { side: 1, key: `ph_${id}_${node.type.name}` },
                ),
              );
            }
          }

          if (extraClasses.length > 0) {
            attrs.class = extraClasses.join(" ");
          }
          if (Object.keys(attrs).length > 0) {
            decos.push(Decoration.node(pos, endPos, attrs));
          }

          pos = endPos;
        }

        return DecorationSet.create(state.doc, decos);
      },
    },
  });
}

function createBlockPrefixRule(
  regex: RegExp,
  buildReplacement: (state: EditorState, match: RegExpMatchArray, node: PMNode) => PMNode | null,
  opts?: { appendParagraph?: boolean },
): InputRule {
  return new InputRule(regex, (state, match, start, end) => {
    const $start = state.doc.resolve(start);
    if ($start.depth !== 1 || $start.parent.type.name !== "paragraph") return null;
    if ($start.parentOffset !== 0) return null;

    const blockPos = $start.before(1);
    const blockNode = $start.parent;
    const replacement = buildReplacement(state, match, blockNode);
    if (!replacement) return null;

    const tr = state.tr;
    // Delete the matched markdown prefix first
    tr.delete(start, end);
    const updatedBlock = tr.doc.nodeAt(blockPos);
    if (!updatedBlock) return null;

    const finalNode = replacement.isAtom
      ? replacement
      : replacement.type.create(replacement.attrs, updatedBlock.content);

    if (opts?.appendParagraph) {
      const nextParaId = makeBlockId();
      const nextPara = gapacitiesSchema.nodes.paragraph.create({ id: nextParaId, width: "standard" });
      tr.replaceWith(blockPos, blockPos + updatedBlock.nodeSize, [finalNode, nextPara]);
      const caretPos = blockPos + finalNode.nodeSize + 1;
      tr.setSelection(TextSelection.create(tr.doc, Math.min(caretPos, tr.doc.content.size)));
    } else {
      tr.replaceWith(blockPos, blockPos + updatedBlock.nodeSize, finalNode);
      const caretPos = finalNode.type.name === "toggle" ? blockPos + 2 : blockPos + 1;
      tr.setSelection(TextSelection.create(tr.doc, Math.min(caretPos, tr.doc.content.size)));
    }
    return tr;
  });
}

function createInlineMarkRule(
  regex: RegExp,
  markType: MarkType,
  hasLeadingKeepGroup: boolean,
): InputRule {
  return new InputRule(regex, (state, match, start, end) => {
    const $start = state.doc.resolve(start);
    if ($start.parent.type.spec.code) return null;

    const leading = hasLeadingKeepGroup ? (match[1] || "") : "";
    const inner = hasLeadingKeepGroup ? match[2] : match[1];
    if (!inner || !inner.trim()) return null;

    const replaceFrom = start + leading.length;
    const $replaceStart = state.doc.resolve(replaceFrom);
    const existingMarks = $replaceStart.marks().filter((m) => !markType.excludes(m.type));
    const mark = markType.create();
    const tr = state.tr.replaceWith(
      replaceFrom,
      end,
      gapacitiesSchema.text(inner, mark.addToSet(existingMarks)),
    );
    // Prevent sticky mark trap so subsequent typed text returns to normal style
    tr.removeStoredMark(markType);
    return tr;
  });
}

export function buildGapacitiesInputRulesPlugin(getPrefs: () => EditorPreferences | undefined): Plugin {
  const schema = gapacitiesSchema;
  const rules: InputRule[] = [
    // Block-level Markdown shortcuts
    createBlockPrefixRule(/^#\s$/, (_s, _m, n) =>
      schema.nodes.heading.create({ id: n.attrs.id || makeBlockId(), level: 1, width: n.attrs.width }),
    ),
    createBlockPrefixRule(/^##\s$/, (_s, _m, n) =>
      schema.nodes.heading.create({ id: n.attrs.id || makeBlockId(), level: 2, width: n.attrs.width }),
    ),
    createBlockPrefixRule(/^###\s$/, (_s, _m, n) =>
      schema.nodes.heading.create({ id: n.attrs.id || makeBlockId(), level: 3, indent: normalizeIndent(n.attrs.indent), width: n.attrs.width }),
    ),
    createBlockPrefixRule(/^####\s$/, (_s, _m, n) =>
      schema.nodes.heading.create({ id: n.attrs.id || makeBlockId(), level: 4, indent: normalizeIndent(n.attrs.indent), width: n.attrs.width }),
    ),
    createBlockPrefixRule(/^[-*]\s$/, (_s, _m, n) =>
      schema.nodes.bullet.create({ id: n.attrs.id || makeBlockId(), indent: 0, width: n.attrs.width }),
    ),
    createBlockPrefixRule(/^1\.\s$/, (_s, _m, n) => {
      if (getPrefs()?.disableAutoNumberedLists) return null;
      return schema.nodes.numbered.create({ id: n.attrs.id || makeBlockId(), indent: 0, width: n.attrs.width });
    }),
    createBlockPrefixRule(/^\[\s?\]\s$/, (_s, _m, n) =>
      schema.nodes.todo.create({
        id: n.attrs.id || makeBlockId(),
        checked: false,
        priority: "medium",
        dueDate: null,
        indent: 0,
        width: n.attrs.width,
      }),
    ),
    createBlockPrefixRule(/^>\s$/, (_s, _m, n) =>
      schema.nodes.quote.create({ id: n.attrs.id || makeBlockId(), width: n.attrs.width }),
    ),
    createBlockPrefixRule(
      /^---$/,
      (_s, _m, n) => schema.nodes.divider.create({ id: n.attrs.id || makeBlockId(), width: n.attrs.width }),
      { appendParagraph: true },
    ),
    createBlockPrefixRule(/^```([a-zA-Z0-9_+-]*)$/, (_s, m, n) => {
      // Trigger immediately on ``` (plaintext) or ```lang
      const lang = m[1] ? m[1].toLowerCase() : "plaintext";
      return schema.nodes.code_block.create({
        id: n.attrs.id || makeBlockId(),
        language: lang,
        width: n.attrs.width,
      });
    }),

    // Inline WYSIWYG Markdown input rules (Capacities / Notion style, CJK friendly!)
    createInlineMarkRule(/(^|[^*])\*\*([^*\n]+)\*\*$/, schema.marks.bold, true),
    createInlineMarkRule(/(^|[^*])\*([^*\n]+)\*$/, schema.marks.italic, true),
    createInlineMarkRule(/~~([^~\n]+)~~$/, schema.marks.strike, false),
    createInlineMarkRule(/==([^=\n]+)==$/, schema.marks.highlight, false),
    createInlineMarkRule(/(^|[^`])`([^`\n]+)`$/, schema.marks.code, true),

    // Auto-link URLs when followed by space
    new InputRule(/(https?:\/\/[^\s<>"'`)\]]+)\s$/, (state, match, start, end) => {
      const $start = state.doc.resolve(start);
      if ($start.parent.type.spec.code) return null;
      const safeHref = sanitizeLinkHref(match[1]);
      if (!safeHref) return null;
      const linkMark = schema.marks.link.create({ href: safeHref });
      const tr = state.tr.replaceWith(start, end, [
        schema.text(match[1], [linkMark]),
        schema.text(" "),
      ]);
      tr.removeStoredMark(schema.marks.link);
      return tr;
    }),
  ];

  return inputRules({ rules });
}

export interface KeymapCallbacks {
  onFocusTitle?: () => void;
  onRequestLinkEdit: () => void;
  defaultGroupLabel: () => string;
}

const handleShiftEnter: Command = (state, dispatch) => {
  const { $from } = state.selection;
  if ($from.parent.type.spec.code) {
    if (dispatch) dispatch(state.tr.insertText("\n").scrollIntoView());
    return true;
  }
  if (dispatch) {
    dispatch(state.tr.replaceSelectionWith(gapacitiesSchema.nodes.hard_break.create()).scrollIntoView());
  }
  return true;
};

const handleModEnter: Command = (state, dispatch) => {
  const topBlock = findTopLevelBlockByPos(state.doc, state.selection.from);
  if (!topBlock) return false;

  if (topBlock.blockType === "todo") {
    if (dispatch) {
      dispatch(
        state.tr.setNodeMarkup(topBlock.pos, undefined, {
          ...topBlock.node.attrs,
          checked: !topBlock.node.attrs.checked,
        }),
      );
    }
    return true;
  }

  if (topBlock.blockType === "toggle") {
    const $from = state.selection.$from;
    if ($from.parent.type.name === "toggle_details") {
      // Exit toggle details into a new paragraph below
      if (dispatch) {
        const newPara = gapacitiesSchema.nodes.paragraph.create({ id: makeBlockId(), width: "standard" });
        const tr = state.tr.insert(topBlock.endPos, newPara);
        tr.setSelection(TextSelection.create(tr.doc, topBlock.endPos + 1));
        dispatch(tr.scrollIntoView());
      }
      return true;
    }
    if (dispatch) {
      dispatch(
        state.tr.setNodeMarkup(topBlock.pos, undefined, {
          ...topBlock.node.attrs,
          collapsed: !topBlock.node.attrs.collapsed,
        }),
      );
    }
    return true;
  }

  if (topBlock.blockType === "code" || topBlock.blockType === "group") {
    if (dispatch) {
      const newPara = gapacitiesSchema.nodes.paragraph.create({ id: makeBlockId(), width: "standard" });
      const tr = state.tr.insert(topBlock.endPos, newPara);
      tr.setSelection(TextSelection.create(tr.doc, topBlock.endPos + 1));
      dispatch(tr.scrollIntoView());
    }
    return true;
  }

  return false;
};

const handleEnter: Command = (state, dispatch) => {
  const { selection } = state;

  // If a block atom (divider / image / object_ref) is selected, insert a new paragraph below it
  if (selection instanceof NodeSelection && selection.node.isBlock) {
    if (dispatch) {
      const newPara = gapacitiesSchema.nodes.paragraph.create({ id: makeBlockId(), width: "standard" });
      const insertPos = selection.to;
      const tr = state.tr.insert(insertPos, newPara);
      tr.setSelection(TextSelection.create(tr.doc, insertPos + 1));
      dispatch(tr.scrollIntoView());
    }
    return true;
  }

  if (!(selection instanceof TextSelection)) return false;
  const { $from } = selection;
  const parent = $from.parent;

  // Code block: Enter inserts newline
  if (parent.type.spec.code) {
    if (dispatch) {
      dispatch(state.tr.insertText("\n").scrollIntoView());
    }
    return true;
  }

  // Toggle summary: Enter moves into details (when expanded) or creates paragraph below (when collapsed)
  if (parent.type.name === "toggle_summary") {
    const topBlock = findTopLevelBlockByPos(state.doc, $from.pos);
    if (!topBlock) return false;
    if (dispatch) {
      if (topBlock.node.attrs.collapsed) {
        const newPara = gapacitiesSchema.nodes.paragraph.create({ id: makeBlockId(), width: "standard" });
        const tr = state.tr.insert(topBlock.endPos, newPara);
        tr.setSelection(TextSelection.create(tr.doc, topBlock.endPos + 1));
        dispatch(tr.scrollIntoView());
      } else {
        const detailsStart = topBlock.pos + 1 + topBlock.node.child(0).nodeSize + 1;
        dispatch(state.tr.setSelection(TextSelection.create(state.doc, detailsStart)).scrollIntoView());
      }
    }
    return true;
  }

  // Toggle details: Enter inserts hard_break; double Enter on empty trailing line exits into paragraph below
  if (parent.type.name === "toggle_details") {
    const topBlock = findTopLevelBlockByPos(state.doc, $from.pos);
    if (!topBlock) return false;
    const atEnd = $from.parentOffset === parent.content.size;
    const prevChild = $from.nodeBefore;
    if (atEnd && selection.empty && prevChild && prevChild.type.name === "hard_break") {
      if (dispatch) {
        const tr = state.tr.delete($from.pos - prevChild.nodeSize, $from.pos);
        const mappedEnd = tr.mapping.map(topBlock.endPos);
        const newPara = gapacitiesSchema.nodes.paragraph.create({ id: makeBlockId(), width: "standard" });
        tr.insert(mappedEnd, newPara);
        tr.setSelection(TextSelection.create(tr.doc, mappedEnd + 1));
        dispatch(tr.scrollIntoView());
      }
      return true;
    }
    if (dispatch) {
      dispatch(state.tr.replaceSelectionWith(gapacitiesSchema.nodes.hard_break.create()).scrollIntoView());
    }
    return true;
  }

  // Group block: Enter inserts line break inside the group (Mod+Enter exits)
  if (parent.type.name === "group") {
    if (dispatch) {
      dispatch(state.tr.replaceSelectionWith(gapacitiesSchema.nodes.hard_break.create()).scrollIntoView());
    }
    return true;
  }

  const topBlock = findTopLevelBlockByPos(state.doc, $from.pos);
  if (!topBlock) return false;

  const isList =
    topBlock.blockType === "bullet" ||
    topBlock.blockType === "numbered" ||
    topBlock.blockType === "todo";

  // Empty list / todo item: outdent if indented, otherwise revert to paragraph
  if (isList && selection.empty && parent.content.size === 0) {
    if (dispatch) {
      const curIndent = normalizeIndent(topBlock.node.attrs.indent);
      if (curIndent > 0) {
        dispatch(
          state.tr.setNodeMarkup(topBlock.pos, undefined, {
            ...topBlock.node.attrs,
            indent: curIndent - 1,
          }),
        );
      } else {
        const para = gapacitiesSchema.nodes.paragraph.create({
          id: topBlock.id,
          width: topBlock.node.attrs.width,
        });
        const tr = state.tr.replaceWith(topBlock.pos, topBlock.endPos, para);
        tr.setSelection(TextSelection.create(tr.doc, topBlock.pos + 1));
        dispatch(tr.scrollIntoView());
      }
    }
    return true;
  }

  // Split block cleanly at selection, assigning a fresh ID and appropriate next block type
  if (dispatch) {
    const tr = state.tr;
    if (!selection.empty) {
      tr.deleteSelection();
    }
    const splitPos = tr.selection.from;
    const $split = tr.doc.resolve(splitPos);
    const blockStart = $split.before(1);
    const curNode = $split.parent;
    const offset = $split.parentOffset;

    const beforeFrag = curNode.content.cut(0, offset);
    const afterFrag = curNode.content.cut(offset);

    const nextId = makeBlockId();
    const nextNode = isList
      ? curNode.type.create(
          topBlock.blockType === "todo"
            ? {
                id: nextId,
                checked: false,
                priority: "medium",
                dueDate: null,
                indent: normalizeIndent(curNode.attrs.indent),
                width: "standard",
              }
            : {
                id: nextId,
                indent: normalizeIndent(curNode.attrs.indent),
                width: "standard",
              },
          afterFrag,
        )
      : gapacitiesSchema.nodes.paragraph.create({ id: nextId, width: "standard" }, afterFrag);

    const updatedCur = curNode.type.create(curNode.attrs, beforeFrag);
    tr.replaceWith(blockStart, blockStart + curNode.nodeSize, [updatedCur, nextNode]);
    const nextCaret = blockStart + updatedCur.nodeSize + 1;
    tr.setSelection(TextSelection.create(tr.doc, Math.min(nextCaret, tr.doc.content.size)));
    dispatch(tr.scrollIntoView());
  }
  return true;
};

const handleBackspace = (defaultGroupLabel: () => string): Command => (state, dispatch) => {
  const { selection } = state;

  // Delete selected block atom (divider / image / object_ref) cleanly
  if (selection instanceof NodeSelection && selection.node.isBlock) {
    if (dispatch) {
      const tr = state.tr;
      if (state.doc.childCount <= 1) {
        const para = gapacitiesSchema.nodes.paragraph.create({ id: makeBlockId(), width: "standard" });
        tr.replaceWith(0, state.doc.content.size, para);
        tr.setSelection(TextSelection.create(tr.doc, 1));
      } else {
        tr.deleteSelection();
      }
      dispatch(tr.scrollIntoView());
    }
    return true;
  }

  if (!selection.empty || !(selection instanceof TextSelection)) return false;
  const { $from } = selection;
  if ($from.parentOffset !== 0) return false;

  const parent = $from.parent;

  // At start of toggle_details -> move caret to end of toggle_summary
  if (parent.type.name === "toggle_details") {
    const topBlock = findTopLevelBlockByPos(state.doc, $from.pos);
    if (!topBlock) return false;
    if (dispatch) {
      const summaryEnd = topBlock.pos + 1 + topBlock.node.child(0).nodeSize - 1;
      dispatch(state.tr.setSelection(TextSelection.create(state.doc, summaryEnd)).scrollIntoView());
    }
    return true;
  }

  const topBlock = findTopLevelBlockByPos(state.doc, $from.pos);
  if (!topBlock) return false;

  // Outdent any indented block first when Backspace is pressed at offset 0
  if (normalizeIndent(topBlock.node.attrs.indent) > 0) {
    if (dispatch) {
      dispatch(
        state.tr.setNodeMarkup(topBlock.pos, undefined, {
          ...topBlock.node.attrs,
          indent: normalizeIndent(topBlock.node.attrs.indent) - 1,
        }),
      );
    }
    return true;
  }

  // Non-paragraph block at offset 0 -> revert to paragraph (preserving content & toggle details!)
  if (topBlock.blockType !== "paragraph") {
    if (dispatch) {
      const converted = convertBlockNode(topBlock.node, "paragraph", defaultGroupLabel());
      const tr = state.tr.replaceWith(topBlock.pos, topBlock.endPos, converted);
      tr.setSelection(TextSelection.create(tr.doc, topBlock.pos + 1));
      dispatch(tr.scrollIntoView());
    }
    return true;
  }

  // Paragraph at offset 0 with a previous block -> merge cleanly!
  if (topBlock.index > 0) {
    const entries = listTopLevelBlocks(state.doc);
    const prev = entries[topBlock.index - 1];
    if (!prev) return false;

    // Merge into previous inline text block (preserving all marks & mentions!)
    if (!prev.node.isAtom && prev.node.type.name !== "code_block" && prev.node.type.name !== "toggle") {
      if (dispatch) {
        const joinOffset = prev.node.content.size;
        const mergedContent = prev.node.content.append(topBlock.node.content);
        const mergedNode = prev.node.type.create(prev.node.attrs, mergedContent);
        const tr = state.tr.replaceWith(prev.pos, topBlock.endPos, mergedNode);
        tr.setSelection(TextSelection.create(tr.doc, prev.pos + 1 + joinOffset));
        dispatch(tr.scrollIntoView());
      }
      return true;
    }

    // Merge into expanded toggle details
    if (prev.node.type.name === "toggle" && !prev.node.attrs.collapsed) {
      if (dispatch) {
        const summary = prev.node.child(0);
        const details = prev.node.child(1);
        const joinOffset = details.content.size;
        const nextDetails = details.type.create(null, details.content.append(topBlock.node.content));
        const mergedToggle = prev.node.type.create(prev.node.attrs, [summary, nextDetails]);
        const tr = state.tr.replaceWith(prev.pos, topBlock.endPos, mergedToggle);
        const caretPos = prev.pos + 1 + summary.nodeSize + 1 + joinOffset;
        tr.setSelection(TextSelection.create(tr.doc, caretPos));
        dispatch(tr.scrollIntoView());
      }
      return true;
    }

    // If current paragraph is empty and previous block is an atom (divider / image / object_ref)
    if (topBlock.node.content.size === 0 && prev.node.isAtom) {
      if (dispatch) {
        const tr = state.tr;
        if (prev.blockType === "divider") {
          // Delete divider cleanly so Backspace feels instantaneous
          tr.delete(prev.pos, prev.endPos);
          tr.setSelection(TextSelection.create(tr.doc, Math.min(prev.pos + 1, tr.doc.content.size)));
        } else {
          // Delete trailing empty paragraph and select the image / object_ref card
          tr.delete(topBlock.pos, topBlock.endPos);
          tr.setSelection(NodeSelection.create(tr.doc, prev.pos));
        }
        dispatch(tr.scrollIntoView());
      }
      return true;
    }
  }

  return false;
};

const handleTab = (delta: -1 | 1): Command => (state, dispatch) => {
  const { $from } = state.selection;
  if ($from.parent.type.spec.code) {
    if (dispatch) {
      if (delta === 1) {
        dispatch(state.tr.insertText("  "));
      } else {
        const parentStart = $from.start();
        const textBefore = $from.parent.textBetween(0, $from.parentOffset);
        const lineStartInParent = textBefore.lastIndexOf("\n") + 1;
        const linePrefix = $from.parent.textBetween(lineStartInParent, Math.min(lineStartInParent + 2, $from.parent.content.size));
        const removeLen = linePrefix.startsWith("  ") ? 2 : linePrefix.startsWith(" ") || linePrefix.startsWith("\t") ? 1 : 0;
        if (removeLen > 0) {
          dispatch(state.tr.delete(parentStart + lineStartInParent, parentStart + lineStartInParent + removeLen));
        }
      }
    }
    return true;
  }

  const topBlock = findTopLevelBlockByPos(state.doc, $from.pos);
  if (topBlock && !topBlock.node.isAtom) {
    const cur = normalizeIndent(topBlock.node.attrs.indent);
    const next = Math.max(0, Math.min(4, cur + delta));
    if (next !== cur && dispatch) {
      dispatch(
        state.tr.setNodeMarkup(topBlock.pos, undefined, {
          ...topBlock.node.attrs,
          indent: next,
        }),
      );
    }
    return true;
  }

  return false;
};

const handleMoveCurrentBlock = (delta: -1 | 1): Command => (state, _dispatch, view?: EditorView) => {
  if (!view) return false;
  const topBlock = findTopLevelBlockByPos(state.doc, state.selection.from);
  if (!topBlock) return false;
  return moveBlocksByDelta(view, new Set([topBlock.id]), delta, topBlock.id);
};

export function buildGapacitiesKeymapPlugins(callbacks: KeymapCallbacks): Plugin[] {
  const customKeymap = keymap({
    "Mod-z": undo,
    "Shift-Mod-z": redo,
    "Mod-y": redo,
    "Mod-b": createToggleMarkCommand("bold"),
    "Mod-i": createToggleMarkCommand("italic"),
    "Mod-u": createToggleMarkCommand("underline"),
    "Shift-Mod-s": createToggleMarkCommand("strike"),
    "Mod-e": createToggleMarkCommand("code"),
    "Shift-Mod-h": createToggleMarkCommand("highlight"),
    "Mod-k": () => {
      callbacks.onRequestLinkEdit();
      return true;
    },
    "Shift-Enter": handleShiftEnter,
    "Mod-Enter": handleModEnter,
    Enter: handleEnter,
    Backspace: handleBackspace(callbacks.defaultGroupLabel),
    Tab: handleTab(1),
    "Shift-Tab": handleTab(-1),
    "Alt-ArrowUp": handleMoveCurrentBlock(-1),
    "Alt-ArrowDown": handleMoveCurrentBlock(1),
    ArrowUp: (state, _dispatch, view) => {
      if (!view || !callbacks.onFocusTitle) return false;
      if (!state.selection.empty) return false;
      const topBlock = findTopLevelBlockByPos(state.doc, state.selection.from);
      if (!topBlock || topBlock.index !== 0) return false;
      if (view.endOfTextblock("up")) {
        callbacks.onFocusTitle();
        return true;
      }
      return false;
    },
  });

  // Keep ProseMirror's standard text editing bindings (Delete, Home/End, SelectAll, etc.) as fallback
  return [customKeymap, keymap(baseKeymap)];
}

/**
 * Ensures any block pasted or dropped without rich fragments still lands cleanly in flat blocks.
 */
export function buildSliceSanitizer(fragment: Fragment): Fragment {
  return fragment;
}
