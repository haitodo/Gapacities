import { Fragment, type MarkType, type Node as PMNode } from "prosemirror-model";
import { NodeSelection, TextSelection, type Command, type EditorState } from "prosemirror-state";
import type { EditorView } from "prosemirror-view";
import type { BlockType } from "../types/models";
import { reorderBlocksByIds } from "../utils/blockDnd";
import {
  gapacitiesSchema,
  makeBlockId,
  nodeToBlockType,
  NON_TEXT_BLOCK_TYPES,
  normalizeIndent,
  normalizeWidthMode,
  sanitizeLinkHref,
  type BlockWidthMode,
} from "./schema";
import { serializeInlineFragmentToMarkdown } from "./serializer";

export type InlineMarkName = "bold" | "italic" | "underline" | "strike" | "highlight" | "code" | "link";

export interface TopLevelBlockEntry {
  node: PMNode;
  id: string;
  index: number;
  pos: number;
  endPos: number;
  blockType: BlockType;
}

export function listTopLevelBlocks(doc: PMNode): TopLevelBlockEntry[] {
  const entries: TopLevelBlockEntry[] = [];
  let pos = 0;
  for (let i = 0; i < doc.childCount; i++) {
    const node = doc.child(i);
    entries.push({
      node,
      id: String(node.attrs.id || ""),
      index: i,
      pos,
      endPos: pos + node.nodeSize,
      blockType: nodeToBlockType(node),
    });
    pos += node.nodeSize;
  }
  return entries;
}

export function findTopLevelBlockByPos(doc: PMNode, pos: number): TopLevelBlockEntry | null {
  const clamped = Math.max(0, Math.min(pos, doc.content.size));
  const $pos = doc.resolve(clamped);
  if ($pos.depth === 0) {
    if (doc.childCount === 0) return null;
    const idx = Math.max(0, Math.min($pos.index(0), doc.childCount - 1));
    const entries = listTopLevelBlocks(doc);
    return entries[idx] ?? null;
  }
  const index = $pos.index(0);
  const startPos = $pos.before(1);
  const node = doc.child(index);
  return {
    node,
    id: String(node.attrs.id || ""),
    index,
    pos: startPos,
    endPos: startPos + node.nodeSize,
    blockType: nodeToBlockType(node),
  };
}

export function findTopLevelBlockById(doc: PMNode, blockId: string): TopLevelBlockEntry | null {
  if (!blockId) return null;
  const entries = listTopLevelBlocks(doc);
  return entries.find((e) => e.id === blockId) ?? null;
}

/**
 * True when the mark covers ALL non-empty text in the current selection
 * (or is active in storedMarks / $from.marks() when collapsed).
 * Matches Capacities / Notion / Google Docs toggling semantics!
 */
export function isMarkActive(state: EditorState, markName: InlineMarkName): boolean {
  const markType = gapacitiesSchema.marks[markName];
  if (!markType) return false;
  const { from, to, empty, $from } = state.selection;
  if (empty) {
    const activeMarks = state.storedMarks || $from.marks();
    return Boolean(markType.isInSet(activeMarks));
  }
  let hasAnyText = false;
  let allMarked = true;
  state.doc.nodesBetween(from, to, (node) => {
    if (!allMarked) return false;
    if (node.type.name === "code_block") return false;
    if (node.isText && node.text && node.text.length > 0) {
      hasAnyText = true;
      if (!markType.isInSet(node.marks)) {
        allMarked = false;
      }
    }
    return true;
  });
  return hasAnyText && allMarked;
}

export function getActiveLinkRange(state: EditorState): { href: string; from: number; to: number } | null {
  const linkMarkType = gapacitiesSchema.marks.link;
  const { $from, from, to, empty } = state.selection;
  const probePos = empty ? from : from + 1;
  const $probe = state.doc.resolve(Math.min(probePos, state.doc.content.size));
  const mark =
    linkMarkType.isInSet($from.marks()) ||
    linkMarkType.isInSet($probe.marks()) ||
    ($from.nodeAfter ? linkMarkType.isInSet($from.nodeAfter.marks) : null) ||
    ($from.nodeBefore ? linkMarkType.isInSet($from.nodeBefore.marks) : null);
  if (!mark) return null;

  const href = String(mark.attrs.href || "");
  if (!href) return null;

  const parentStart = $from.start();
  const parent = $from.parent;
  let linkFrom = from;
  let linkTo = to;

  // Expand to full contiguous span carrying the same link mark inside this block
  let offset = 0;
  let foundSpan: { from: number; to: number } | null = null;
  for (let i = 0; i < parent.childCount; i++) {
    const child = parent.child(i);
    const childFrom = parentStart + offset;
    const childTo = childFrom + child.nodeSize;
    const childLink = linkMarkType.isInSet(child.marks);
    if (childLink && childLink.attrs.href === href) {
      if (foundSpan && foundSpan.to === childFrom) {
        foundSpan.to = childTo;
      } else {
        foundSpan = { from: childFrom, to: childTo };
      }
    } else if (foundSpan) {
      if (foundSpan.from <= from && foundSpan.to >= from) {
        break;
      }
      foundSpan = null;
    }
    offset += child.nodeSize;
  }

  if (foundSpan && foundSpan.from <= from && foundSpan.to >= from) {
    linkFrom = foundSpan.from;
    linkTo = foundSpan.to;
  }

  return { href, from: linkFrom, to: linkTo };
}

/**
 * Toggles an inline mark using Capacities/Notion/Google Docs semantics:
 * - Collapsed selection: toggles storedMark so subsequent typing uses the mark.
 * - Range selection: removes mark only when the ENTIRE selection already has it;
 *   otherwise applies the mark cleanly across the full selection (even across blocks!).
 * - Never modifies `code` blocks.
 */
export function createToggleMarkCommand(markName: Exclude<InlineMarkName, "link">): Command {
  return (state, dispatch) => {
    const markType: MarkType | undefined = gapacitiesSchema.marks[markName];
    if (!markType) return false;
    const { from, to, empty, $from } = state.selection;
    if ($from.parent.type.spec.code) return false;

    if (empty) {
      const active = Boolean(markType.isInSet(state.storedMarks || $from.marks()));
      if (dispatch) {
        const tr = active
          ? state.tr.removeStoredMark(markType)
          : state.tr.addStoredMark(markType.create());
        dispatch(tr);
      }
      return true;
    }

    const active = isMarkActive(state, markName);
    if (dispatch) {
      const tr = state.tr;
      state.doc.nodesBetween(from, to, (node, pos) => {
        if (!node.isTextblock || node.type.spec.code) return true;
        const start = Math.max(from, pos + 1);
        const end = Math.min(to, pos + node.nodeSize - 1);
        if (end > start) {
          if (active) {
            tr.removeMark(start, end, markType);
          } else {
            tr.addMark(start, end, markType.create());
          }
        }
        return false;
      });
      dispatch(tr.scrollIntoView());
    }
    return true;
  };
}

export function setOrUpdateLink(view: EditorView, rawUrl: string): boolean {
  const safeHref = sanitizeLinkHref(rawUrl);
  if (!safeHref) return false;
  const linkMark = gapacitiesSchema.marks.link.create({ href: safeHref });
  const { state } = view;
  const { from, to, empty } = state.selection;

  if (empty) {
    const existing = getActiveLinkRange(state);
    if (existing) {
      const tr = state.tr
        .removeMark(existing.from, existing.to, gapacitiesSchema.marks.link)
        .addMark(existing.from, existing.to, linkMark);
      view.dispatch(tr);
      return true;
    }
    return false;
  }

  const tr = state.tr;
  state.doc.nodesBetween(from, to, (node, pos) => {
    if (!node.isTextblock || node.type.spec.code) return true;
    const start = Math.max(from, pos + 1);
    const end = Math.min(to, pos + node.nodeSize - 1);
    if (end > start) {
      tr.addMark(start, end, linkMark);
    }
    return false;
  });
  view.dispatch(tr);
  return true;
}

export function removeLink(view: EditorView): boolean {
  const { state } = view;
  const { from, to, empty } = state.selection;
  const linkType = gapacitiesSchema.marks.link;

  if (empty) {
    const existing = getActiveLinkRange(state);
    if (!existing) return false;
    view.dispatch(state.tr.removeMark(existing.from, existing.to, linkType));
    return true;
  }

  view.dispatch(state.tr.removeMark(from, to, linkType));
  return true;
}

function extractInlineContentForConversion(node: PMNode): Fragment {
  if (node.type.name === "toggle") {
    const summary = node.childCount >= 1 ? node.child(0).content : Fragment.empty;
    const details = node.childCount >= 2 ? node.child(1).content : Fragment.empty;
    if (details.size === 0) return summary;
    if (summary.size === 0) return details;
    return summary
      .append(Fragment.from(gapacitiesSchema.nodes.hard_break.create()))
      .append(details);
  }
  if (node.type.name === "code_block") {
    const txt = node.textContent;
    if (!txt) return Fragment.empty;
    const lines = txt.split("\n");
    const pieces: PMNode[] = [];
    lines.forEach((line, idx) => {
      if (idx > 0) pieces.push(gapacitiesSchema.nodes.hard_break.create());
      if (line) pieces.push(gapacitiesSchema.text(line));
    });
    return Fragment.fromArray(pieces);
  }
  if (node.isAtom) return Fragment.empty;
  return node.content;
}

export function convertBlockNode(node: PMNode, targetType: BlockType, defaultGroupLabel = "Block Group"): PMNode {
  const schema = gapacitiesSchema;
  const currentType = nodeToBlockType(node);
  if (NON_TEXT_BLOCK_TYPES.has(currentType) && targetType !== "divider") {
    return node;
  }
  if (currentType === targetType) return node;

  const id = String(node.attrs.id || "") || makeBlockId();
  const width = normalizeWidthMode(node.attrs.width);
  const preservedIndent = normalizeIndent(node.attrs.indent);

  if (targetType === "divider") {
    return schema.nodes.divider.create({ id, indent: preservedIndent, width });
  }

  if (targetType === "table") {
    const firstCell =
      node.type.name === "code_block"
        ? node.textContent
        : serializeInlineFragmentToMarkdown(extractInlineContentForConversion(node));
    return schema.nodes.table.create({
      id,
      headers: ["Column 1", "Column 2"],
      alignments: ["left", "left"],
      rows: [[firstCell || "", ""]],
      indent: preservedIndent,
      width,
    });
  }

  if (targetType === "code") {
    const rawText =
      node.type.name === "toggle"
        ? [
            node.childCount >= 1 ? serializeInlineFragmentToMarkdown(node.child(0).content) : "",
            node.childCount >= 2 ? serializeInlineFragmentToMarkdown(node.child(1).content) : "",
          ]
            .filter(Boolean)
            .join("\n")
        : node.type.name === "code_block"
          ? node.textContent
          : serializeInlineFragmentToMarkdown(node.content);
    return schema.nodes.code_block.create(
      {
        id,
        language: typeof node.attrs.language === "string" ? node.attrs.language : "plaintext",
        indent: preservedIndent,
        width,
      },
      rawText ? schema.text(rawText) : null,
    );
  }

  const inlineFrag = extractInlineContentForConversion(node);

  switch (targetType) {
    case "heading1":
    case "heading2":
    case "heading3":
    case "heading4":
      return schema.nodes.heading.create(
        {
          id,
          level:
            targetType === "heading1"
              ? 1
              : targetType === "heading2"
                ? 2
                : targetType === "heading4"
                  ? 4
                  : 3,
          indent: preservedIndent,
          width,
        },
        inlineFrag,
      );
    case "bullet":
      return schema.nodes.bullet.create({ id, indent: preservedIndent, width }, inlineFrag);
    case "numbered":
      return schema.nodes.numbered.create({ id, indent: preservedIndent, width }, inlineFrag);
    case "todo":
      return schema.nodes.todo.create(
        {
          id,
          checked: Boolean(node.attrs.checked),
          priority: typeof node.attrs.priority === "string" ? node.attrs.priority : "medium",
          dueDate: typeof node.attrs.dueDate === "string" ? node.attrs.dueDate : null,
          indent: preservedIndent,
          width,
        },
        inlineFrag,
      );
    case "quote":
      return schema.nodes.quote.create({ id, indent: preservedIndent, width }, inlineFrag);
    case "callout":
      return schema.nodes.callout.create(
        { id, tone: typeof node.attrs.tone === "string" ? node.attrs.tone : "info", indent: preservedIndent, width },
        inlineFrag,
      );
    case "toggle":
      return schema.nodes.toggle.create(
        { id, collapsed: false, indent: preservedIndent, width },
        [
          schema.nodes.toggle_summary.create(null, inlineFrag),
          schema.nodes.toggle_details.create(null, Fragment.empty),
        ],
      );
    case "group":
      return schema.nodes.group.create(
        {
          id,
          label: typeof node.attrs.label === "string" && node.attrs.label ? node.attrs.label : defaultGroupLabel,
          indent: preservedIndent,
          width,
        },
        inlineFrag,
      );
    case "paragraph":
    default:
      return schema.nodes.paragraph.create({ id, indent: preservedIndent, width }, inlineFrag);
  }
}

function replaceTopLevelChildren(
  view: EditorView,
  nextChildren: PMNode[],
  selectionBlockId?: string | null,
  caretEdge: "start" | "end" = "end",
): void {
  const { state } = view;
  const safeChildren =
    nextChildren.length > 0
      ? nextChildren
      : [gapacitiesSchema.nodes.paragraph.create({ id: makeBlockId(), width: "standard" })];
  const tr = state.tr.replaceWith(0, state.doc.content.size, Fragment.fromArray(safeChildren));

  if (selectionBlockId) {
    const target = findTopLevelBlockById(tr.doc, selectionBlockId);
    if (target) {
      const sel = createSelectionInBlock(tr.doc, target, caretEdge);
      if (sel) tr.setSelection(sel);
    }
  }
  view.dispatch(tr.scrollIntoView());
}

export function createSelectionInBlock(
  doc: PMNode,
  entry: TopLevelBlockEntry,
  edge: "start" | "end" = "end",
): TextSelection | NodeSelection | null {
  if (entry.node.isAtom) {
    try {
      return NodeSelection.create(doc, entry.pos);
    } catch {
      return null;
    }
  }
  if (entry.node.type.name === "toggle") {
    const summaryStart = entry.pos + 2;
    const summaryEnd = entry.pos + 1 + entry.node.child(0).nodeSize - 1;
    const pos = edge === "start" ? summaryStart : summaryEnd;
    return TextSelection.create(doc, pos);
  }
  const innerStart = entry.pos + 1;
  const innerEnd = entry.endPos - 1;
  return TextSelection.create(doc, edge === "start" ? innerStart : innerEnd);
}

export function focusBlockById(view: EditorView, blockId: string, edge: "start" | "end" = "end"): boolean {
  const entry = findTopLevelBlockById(view.state.doc, blockId);
  if (!entry) return false;
  const sel = createSelectionInBlock(view.state.doc, entry, edge);
  if (!sel) return false;
  view.dispatch(view.state.tr.setSelection(sel).scrollIntoView());
  view.focus();
  return true;
}

export function turnBlocksInto(
  view: EditorView,
  targetIds: ReadonlySet<string>,
  targetType: BlockType,
  defaultGroupLabel?: string,
  keepFocusBlockId?: string | null,
): boolean {
  if (targetIds.size === 0) return false;
  const entries = listTopLevelBlocks(view.state.doc);
  let changed = false;
  const nextChildren = entries.map((e) => {
    if (!targetIds.has(e.id)) return e.node;
    const converted = convertBlockNode(e.node, targetType, defaultGroupLabel);
    if (converted !== e.node) changed = true;
    return converted;
  });
  if (!changed) return false;
  replaceTopLevelChildren(view, nextChildren, keepFocusBlockId ?? null, "end");
  return true;
}

export function toggleBlocksKind(
  view: EditorView,
  targetIds: ReadonlySet<string>,
  kind: "todo" | "quote" | "toggle",
): boolean {
  const entries = listTopLevelBlocks(view.state.doc).filter(
    (e) => targetIds.has(e.id) && !NON_TEXT_BLOCK_TYPES.has(e.blockType),
  );
  if (entries.length === 0) return false;
  const allAlready = entries.every((e) => e.blockType === kind);
  return turnBlocksInto(view, targetIds, allAlready ? "paragraph" : kind);
}

export function setBlocksWidth(
  view: EditorView,
  targetIds: ReadonlySet<string>,
  width: BlockWidthMode,
): boolean {
  if (targetIds.size === 0) return false;
  const entries = listTopLevelBlocks(view.state.doc);
  const tr = view.state.tr;
  let changed = false;
  for (const e of entries) {
    if (!targetIds.has(e.id)) continue;
    if (normalizeWidthMode(e.node.attrs.width) === width) continue;
    tr.setNodeMarkup(e.pos, undefined, { ...e.node.attrs, width });
    changed = true;
  }
  if (!changed) return false;
  view.dispatch(tr);
  return true;
}

export function indentBlocks(
  view: EditorView,
  targetIds: ReadonlySet<string>,
  delta: -1 | 1,
): boolean {
  if (targetIds.size === 0) return false;
  const entries = listTopLevelBlocks(view.state.doc);
  const tr = view.state.tr;
  let changed = false;
  for (const e of entries) {
    if (!targetIds.has(e.id)) continue;
    const cur = normalizeIndent(e.node.attrs.indent);
    const next = Math.max(0, Math.min(4, cur + delta));
    if (next === cur) continue;
    tr.setNodeMarkup(e.pos, undefined, { ...e.node.attrs, indent: next });
    changed = true;
  }
  if (!changed) return false;
  view.dispatch(tr);
  return true;
}

export function reorderBlocksInView(
  view: EditorView,
  movingIds: ReadonlySet<string>,
  insertIndex: number,
  keepFocusBlockId?: string | null,
): boolean {
  const entries = listTopLevelBlocks(view.state.doc);
  const reordered = reorderBlocksByIds(entries, movingIds, insertIndex);
  if (reordered === entries) return false;
  replaceTopLevelChildren(
    view,
    reordered.map((e) => e.node),
    keepFocusBlockId ?? null,
    "end",
  );
  return true;
}

export function moveBlocksByDelta(
  view: EditorView,
  targetIds: ReadonlySet<string>,
  delta: -1 | 1,
  keepFocusBlockId?: string | null,
): boolean {
  const entries = listTopLevelBlocks(view.state.doc);
  let firstIdx = -1;
  let lastIdx = -1;
  for (let i = 0; i < entries.length; i++) {
    if (targetIds.has(entries[i].id)) {
      if (firstIdx === -1) firstIdx = i;
      lastIdx = i;
    }
  }
  if (firstIdx < 0) return false;
  if (delta < 0 && firstIdx === 0) return false;
  if (delta > 0 && lastIdx >= entries.length - 1) return false;
  const insertIndex = delta < 0 ? firstIdx - 1 : Math.min(entries.length, lastIdx + 2);
  return reorderBlocksInView(view, targetIds, insertIndex, keepFocusBlockId);
}

export function duplicateBlocksInView(view: EditorView, targetIds: ReadonlySet<string>): string[] {
  const entries = listTopLevelBlocks(view.state.doc);
  const targets = entries.filter((e) => targetIds.has(e.id));
  if (targets.length === 0) return [];
  let lastIdx = -1;
  for (let i = entries.length - 1; i >= 0; i--) {
    if (targetIds.has(entries[i].id)) {
      lastIdx = i;
      break;
    }
  }
  const clonedIds: string[] = [];
  const clones = targets.map((e) => {
    const cid = makeBlockId();
    clonedIds.push(cid);
    return e.node.type.create({ ...e.node.attrs, id: cid }, e.node.content, e.node.marks);
  });
  const nextChildren = entries.map((e) => e.node);
  nextChildren.splice(lastIdx + 1, 0, ...clones);
  replaceTopLevelChildren(view, nextChildren);
  return clonedIds;
}

export function deleteBlocksInView(view: EditorView, targetIds: ReadonlySet<string>): boolean {
  if (targetIds.size === 0) return false;
  const entries = listTopLevelBlocks(view.state.doc);
  const remaining = entries.filter((e) => !targetIds.has(e.id)).map((e) => e.node);
  if (remaining.length === entries.length) return false;
  replaceTopLevelChildren(view, remaining);
  return true;
}

export function groupBlocksInView(
  view: EditorView,
  targetIds: ReadonlySet<string>,
  label: string,
): string | null {
  const entries = listTopLevelBlocks(view.state.doc);
  const selected = entries.filter((e) => targetIds.has(e.id));
  const firstIdx = entries.findIndex((e) => targetIds.has(e.id));
  if (firstIdx < 0 || selected.length === 0) return null;

  let merged = Fragment.empty;
  for (const e of selected) {
    const frag = extractInlineContentForConversion(e.node);
    if (frag.size === 0) continue;
    if (merged.size > 0) {
      merged = merged.append(Fragment.from(gapacitiesSchema.nodes.hard_break.create()));
    }
    merged = merged.append(frag);
  }

  const groupId = makeBlockId();
  const groupNode = gapacitiesSchema.nodes.group.create(
    { id: groupId, label, width: "standard" },
    merged,
  );
  const remaining = entries.filter((e) => !targetIds.has(e.id)).map((e) => e.node);
  remaining.splice(firstIdx, 0, groupNode);
  replaceTopLevelChildren(view, remaining);
  return groupId;
}

export function insertAdjacentParagraph(
  view: EditorView,
  blockId: string,
  position: "above" | "below",
): string | null {
  const entries = listTopLevelBlocks(view.state.doc);
  const idx = entries.findIndex((e) => e.id === blockId);
  if (idx < 0) return null;
  const newId = makeBlockId();
  const newPara = gapacitiesSchema.nodes.paragraph.create({ id: newId, width: "standard" });
  const nextChildren = entries.map((e) => e.node);
  nextChildren.splice(position === "above" ? idx : idx + 1, 0, newPara);
  replaceTopLevelChildren(view, nextChildren, newId, "start");
  view.focus();
  return newId;
}

export function replaceBlockWithNode(
  view: EditorView,
  blockId: string,
  replacementNode: PMNode,
  appendTrailingParagraph = true,
): string | null {
  const entries = listTopLevelBlocks(view.state.doc);
  const idx = entries.findIndex((e) => e.id === blockId);
  if (idx < 0) return null;

  const nextChildren = entries.map((e) => e.node);
  nextChildren[idx] = replacementNode;
  let focusId: string | null = String(replacementNode.attrs.id || "");

  if (appendTrailingParagraph) {
    const nextParaId = makeBlockId();
    nextChildren.splice(
      idx + 1,
      0,
      gapacitiesSchema.nodes.paragraph.create({ id: nextParaId, width: "standard" }),
    );
    focusId = nextParaId;
  }

  replaceTopLevelChildren(view, nextChildren, focusId, "start");
  view.focus();
  return focusId;
}

export function insertNodeAfterOrReplaceEmptyBlock(
  view: EditorView,
  blockId: string,
  insertedNode: PMNode,
): string | null {
  const entries = listTopLevelBlocks(view.state.doc);
  const idx = entries.findIndex((e) => e.id === blockId);
  const insertAt = idx >= 0 ? idx : Math.max(0, entries.length - 1);
  const cur = entries[insertAt];
  const nextParaId = makeBlockId();
  const trailingPara = gapacitiesSchema.nodes.paragraph.create({ id: nextParaId, width: "standard" });
  const nextChildren = entries.map((e) => e.node);

  if (cur && cur.blockType === "paragraph" && cur.node.content.size === 0) {
    nextChildren[insertAt] = insertedNode;
    nextChildren.splice(insertAt + 1, 0, trailingPara);
  } else {
    nextChildren.splice(insertAt + 1, 0, insertedNode, trailingPara);
  }

  replaceTopLevelChildren(view, nextChildren, nextParaId, "start");
  view.focus();
  return nextParaId;
}

export function replaceRangeWithMention(
  view: EditorView,
  from: number,
  to: number,
  objectId: string,
  label: string,
): void {
  const schema = gapacitiesSchema;
  const mentionNode = schema.nodes.mention.create({ objectId, label });
  const spaceNode = schema.text(" ");
  const tr = view.state.tr.replaceWith(from, to, [mentionNode, spaceNode]);
  const nextPos = from + mentionNode.nodeSize + 1;
  tr.setSelection(TextSelection.create(tr.doc, Math.min(nextPos, tr.doc.content.size)));
  view.dispatch(tr.scrollIntoView());
  view.focus();
}

export function replaceRangeWithTag(
  view: EditorView,
  from: number,
  to: number,
  name: string,
  tagId = "",
): void {
  const schema = gapacitiesSchema;
  const tagNode = schema.nodes.tag.create({ tagId, name });
  const spaceNode = schema.text(" ");
  const tr = view.state.tr.replaceWith(from, to, [tagNode, spaceNode]);
  const nextPos = from + tagNode.nodeSize + 1;
  tr.setSelection(TextSelection.create(tr.doc, Math.min(nextPos, tr.doc.content.size)));
  view.dispatch(tr.scrollIntoView());
  view.focus();
}

export function replaceRangeWithPlainText(
  view: EditorView,
  from: number,
  to: number,
  text: string,
): void {
  const tr = view.state.tr.insertText(text, from, to);
  const nextPos = Math.min(from + text.length, tr.doc.content.size);
  tr.setSelection(TextSelection.create(tr.doc, nextPos));
  view.dispatch(tr.scrollIntoView());
  view.focus();
}

export function insertPlainTextAtSelection(view: EditorView, text: string): void {
  const { state } = view;
  const { selection } = state;
  if (selection.$from.parent.isTextblock) {
    const tr = state.tr.insertText(text, selection.from, selection.to);
    const nextPos = Math.min(selection.from + text.length, tr.doc.content.size);
    tr.setSelection(TextSelection.create(tr.doc, nextPos));
    view.dispatch(tr.scrollIntoView());
    view.focus();
    return;
  }

  // Fallback when an atom/non-text block is selected: insert into last textblock or append a paragraph
  const entries = listTopLevelBlocks(state.doc);
  for (let i = entries.length - 1; i >= 0; i--) {
    const entry = entries[i];
    if (entry.node.isTextblock) {
      const insertPos = entry.pos + entry.node.nodeSize - 1;
      const tr = state.tr.insertText(text, insertPos, insertPos);
      tr.setSelection(TextSelection.create(tr.doc, insertPos + text.length));
      view.dispatch(tr.scrollIntoView());
      view.focus();
      return;
    }
  }

  const newParaId = makeBlockId();
  const newPara = gapacitiesSchema.nodes.paragraph.create(
    { id: newParaId, width: "standard" },
    text ? gapacitiesSchema.text(text) : null,
  );
  const nextChildren = [...entries.map((e) => e.node), newPara];
  replaceTopLevelChildren(view, nextChildren, newParaId, "end");
  view.focus();
}

export interface PopoverTriggerMatch {
  kind: "slash" | "mention" | "tag" | "quick_create" | "template_var";
  blockId: string;
  from: number;
  to: number;
  query: string;
  trigger?: "@" | "[[";
}

/**
 * Inspects the current collapsed caret inside a non-code textblock to detect
 * Capacities `/`, `+`, `@`, `[[`, `#` (and `{{` inside Template Studio) inline triggers cleanly without crossing atom nodes.
 */
export function detectPopoverTrigger(
  state: EditorState,
  options?: { enableTemplateVars?: boolean },
): PopoverTriggerMatch | null {
  const { selection } = state;
  if (!selection.empty || !(selection instanceof TextSelection)) return null;

  const { $from } = selection;
  if ($from.depth < 1) return null;
  if ($from.parent.type.spec.code) return null;

  const topBlock = findTopLevelBlockByPos(state.doc, $from.pos);
  if (!topBlock) return null;

  // Read contiguous plain text directly before the caret (stopping at mentions/tags/hard_breaks)
  const textBeforeNode = $from.nodeBefore;
  if (!textBeforeNode || !textBeforeNode.isText || !textBeforeNode.text) return null;
  const segment = textBeforeNode.text;
  const segmentStartPos = $from.pos - segment.length;
  const isAtBlockStart = $from.parentOffset === segment.length;

  // 0. Template dynamic variable trigger `{{` (only inside Template Studio)
  if (options?.enableTemplateVars) {
    const varIdx = segment.lastIndexOf("{{");
    if (varIdx !== -1) {
      const tail = segment.slice(varIdx + 2);
      if (!tail.includes("}}") && !tail.includes("}") && !tail.includes("\n")) {
        return {
          kind: "template_var",
          blockId: topBlock.id,
          from: segmentStartPos + varIdx,
          to: $from.pos,
          query: tail.toLowerCase(),
        };
      }
    }
  }

  // 1. Slash command (at start of block)
  if (isAtBlockStart && segment.startsWith("/")) {
    const query = segment.slice(1);
    if (!query.includes("\n")) {
      return {
        kind: "slash",
        blockId: topBlock.id,
        from: segmentStartPos,
        to: $from.pos,
        query: query.toLowerCase(),
      };
    }
  }

  // 2. Quick-create command (+ at start of block)
  if (isAtBlockStart && segment.startsWith("+")) {
    const query = segment.slice(1);
    if (!query.includes("\n")) {
      return {
        kind: "quick_create",
        blockId: topBlock.id,
        from: segmentStartPos,
        to: $from.pos,
        query: query.toLowerCase(),
      };
    }
  }

  // 3. Wiki-link mention trigger `[[`
  const wikiIdx = segment.lastIndexOf("[[");
  if (wikiIdx !== -1 && (wikiIdx === 0 || segment[wikiIdx - 1] !== "@")) {
    const tail = segment.slice(wikiIdx + 2);
    if (!tail.includes("]]") && !tail.includes("\n")) {
      return {
        kind: "mention",
        blockId: topBlock.id,
        from: segmentStartPos + wikiIdx,
        to: $from.pos,
        query: tail,
        trigger: "[[",
      };
    }
  }

  // 4. `@` mention trigger (at segment start, after whitespace, or after Japanese punctuation/brackets)
  const atIdx = segment.lastIndexOf("@");
  if (
    atIdx !== -1 &&
    (atIdx === 0 || /[\s。、！？（）()\[\]「」『』【】〈〉《》]/.test(segment[atIdx - 1]))
  ) {
    const tail = segment.slice(atIdx + 1);
    if (!tail.startsWith("[[") && !tail.includes(" ") && !tail.includes("\n")) {
      return {
        kind: "mention",
        blockId: topBlock.id,
        from: segmentStartPos + atIdx,
        to: $from.pos,
        query: tail,
        trigger: "@",
      };
    }
  }

  // 5. `#` inline tag trigger (at segment start, after whitespace, or after Japanese sentence/bracket punctuation, >= 1 char after `#`)
  const hashIdx = segment.lastIndexOf("#");
  if (
    hashIdx !== -1 &&
    (hashIdx === 0 || /[\s。、！？（）()\[\]「」『』【】〈〉《》]/.test(segment[hashIdx - 1]))
  ) {
    const tail = segment.slice(hashIdx + 1);
    if (tail.length > 0 && !tail.startsWith("#") && !tail.includes(" ") && !tail.includes("\n")) {
      return {
        kind: "tag",
        blockId: topBlock.id,
        from: segmentStartPos + hashIdx,
        to: $from.pos,
        query: tail,
      };
    }
  }

  return null;
}
