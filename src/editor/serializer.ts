import { Fragment, Mark, Node as PMNode } from "prosemirror-model";
import type { Block, BlockInput, BlockType } from "../types/models";
import {
  gapacitiesSchema,
  makeBlockId,
  nodeToBlockType,
  normalizeCalloutTone,
  normalizeEmbedDisplay,
  normalizeIndent,
  normalizeWidthMode,
  sanitizeLinkHref,
} from "./schema";

export interface LocalBlock {
  id: string;
  blockType: BlockType;
  content: string;
  props: Record<string, unknown>;
}

const MARKDOWN_SENSITIVE_RE = /[*_~`=<[\]@#\n]/;

/**
 * Strips inline formatting markers (`**`, `*`, `~~`, `==`, `<u>`, `` ` ``, `[label](url)`, `@[[id|label]]`)
 * into clean human-readable text for outline headings, drag ghosts, and plain previews.
 */
export function stripInlineFormattingToPlainText(input: string): string {
  if (!input) return "";
  let out = input.replace(/@\[\[[^|\]]+\|([^\]]+)\]\]/g, "@$1");
  out = out.replace(/\[([^\]]+)\]\((https?:\/\/[^\s)]+)\)/g, "$1");
  out = out.replace(/<\/?u>/gi, "");
  out = out.replace(/`([^`\n]+)`/g, "$1");
  // Unwrap paired inline markers iteratively to handle nested styles like ***text*** or **~~text~~**
  for (let pass = 0; pass < 3; pass++) {
    const next = out
      .replace(/\*\*\*((?:(?!\*\*\*)[^\n])+)\*\*\*/g, "$1")
      .replace(/\*\*((?:(?!\*\*)[^\n])+)\*\*/g, "$1")
      .replace(/~~((?:(?!~~)[^\n])+)~~/g, "$1")
      .replace(/==((?:(?!==)[^\n])+)==/g, "$1")
      .replace(/\*((?:(?!\*)[^\n])+)\*/g, "$1");
    if (next === out) break;
    out = next;
  }
  return out;
}

const MARK_ORDER = ["link", "bold", "italic", "underline", "strike", "highlight", "code"] as const;

function markOrderIndex(name: string): number {
  const idx = MARK_ORDER.indexOf(name as (typeof MARK_ORDER)[number]);
  return idx >= 0 ? idx : 99;
}

function wrapWithMarkMarkdown(mark: Mark, inner: string): string {
  if (!inner) return "";
  switch (mark.type.name) {
    case "bold":
      return `**${inner}**`;
    case "italic":
      return `*${inner}*`;
    case "underline":
      return `<u>${inner}</u>`;
    case "strike":
      return `~~${inner}~~`;
    case "highlight":
      return `==${inner}==`;
    case "code": {
      if (inner.includes("`")) {
        return `\`\` ${inner} \`\``;
      }
      return `\`${inner}\``;
    }
    case "link": {
      const href = String(mark.attrs.href || "");
      if (!href) return inner;
      if (inner === href) return href;
      return `[${inner}](${href})`;
    }
    default:
      return inner;
  }
}

function sameMark(a: Mark, b: Mark): boolean {
  return a.eq(b);
}

/**
 * Serializes a ProseMirror inline Fragment into clean, human-readable Markdown
 * (merging shared outer marks across contiguous runs so e.g. `**hello *world***` stays clean).
 */
export function serializeInlineFragmentToMarkdown(fragment: Fragment): string {
  const children: PMNode[] = [];
  fragment.forEach((child) => {
    children.push(child);
  });
  return serializeInlineNodeArray(children, []);
}

function serializeInlineNodeArray(nodes: PMNode[], activeOuter: readonly Mark[]): string {
  if (nodes.length === 0) return "";
  let out = "";
  let i = 0;

  while (i < nodes.length) {
    const node = nodes[i];
    if (node.type.name === "hard_break") {
      out += "\n";
      i += 1;
      continue;
    }
    if (node.type.name === "mention") {
      const id = String(node.attrs.objectId || "");
      const label = String(node.attrs.label || "");
      out += id ? `@[[${id}|${label}]]` : `@${label}`;
      i += 1;
      continue;
    }
    if (node.type.name === "tag") {
      const name = String(node.attrs.name || "").replace(/^#/, "");
      out += name ? `#${name}` : "";
      i += 1;
      continue;
    }

    const remainingMarks = node.marks
      .filter((m) => !activeOuter.some((o) => sameMark(o, m)))
      .sort((a, b) => markOrderIndex(a.type.name) - markOrderIndex(b.type.name));

    if (remainingMarks.length === 0) {
      out += node.text || "";
      i += 1;
      continue;
    }

    // Group contiguous text nodes that share the outermost remaining mark
    const pivot = remainingMarks[0];
    let j = i + 1;
    while (
      j < nodes.length &&
      nodes[j].isText &&
      nodes[j].marks.some((m) => sameMark(m, pivot))
    ) {
      j += 1;
    }
    const group = nodes.slice(i, j);
    const inner = serializeInlineNodeArray(group, [...activeOuter, pivot]);
    out += wrapWithMarkMarkdown(pivot, inner);
    i = j;
  }

  return out;
}

function fragmentNeedsRichAst(fragment: Fragment): boolean {
  let needs = false;
  fragment.forEach((child) => {
    if (needs) return;
    if (!child.isText) {
      needs = true;
      return;
    }
    if (child.marks.length > 0) {
      needs = true;
      return;
    }
    if (child.text && MARKDOWN_SENSITIVE_RE.test(child.text)) {
      needs = true;
    }
  });
  return needs;
}

/**
 * Sanitizes untrusted or loaded inline JSON nodes against `gapacitiesSchema`
 * (preventing invalid marks, XSS hrefs, or schema crashes).
 */
function deserializeVerifiedRichFragment(rawRich: unknown, expectedContent: string): Fragment | null {
  if (!Array.isArray(rawRich)) return null;
  try {
    const sanitizedItems: unknown[] = [];
    for (const item of rawRich) {
      if (!item || typeof item !== "object") return null;
      const obj = item as Record<string, unknown>;
      const typeName = obj.type;
      if (
        typeName !== "text" &&
        typeName !== "mention" &&
        typeName !== "tag" &&
        typeName !== "hard_break"
      ) {
        return null;
      }
      if (Array.isArray(obj.marks)) {
        const cleanMarks: unknown[] = [];
        for (const m of obj.marks) {
          if (!m || typeof m !== "object") continue;
          const mObj = m as Record<string, unknown>;
          const mType = String(mObj.type || "");
          if (!gapacitiesSchema.marks[mType]) continue;
          if (mType === "link") {
            const safeHref = sanitizeLinkHref(String((mObj.attrs as Record<string, unknown> | undefined)?.href || ""));
            if (!safeHref) continue;
            cleanMarks.push({ type: "link", attrs: { href: safeHref } });
          } else {
            cleanMarks.push({ type: mType });
          }
        }
        sanitizedItems.push({ ...obj, marks: cleanMarks });
      } else {
        sanitizedItems.push(obj);
      }
    }
    const frag = Fragment.fromJSON(gapacitiesSchema, sanitizedItems);
    // Self-verifying invariant: only trust cached rich AST if its Markdown projection still matches `content`!
    if (serializeInlineFragmentToMarkdown(frag) === expectedContent) {
      return frag;
    }
    return null;
  } catch {
    return null;
  }
}

const INLINE_PARSE_RE =
  /(\n|@\[\[([^|\]]+)\|([^\]]+)\]\]|\[([^\]\n]+)\]\((https?:\/\/[^\s)]+)\)|https?:\/\/[^\s<>"'`)\]]+|`` ([^`\n]+?) ``|`([^`\n]+)`|<u>((?:(?!<\/u>)[^\n])+)<\/u>|\*\*\*((?:(?!\*\*\*)[^\n])+)\*\*\*|\*\*((?:(?!\*\*)[^\n])+)\*\*|~~((?:(?!~~)[^\n])+)~~|==((?:(?!==)[^\n])+)==|(?<!\*)\*((?:(?!\*)[^\n])+)\*(?!\*)|(?:^|(?<=\s))#([a-zA-Z0-9_\-\u3040-\u30ff\u3400-\u9fff]+))/g;

/**
 * Parses a Markdown inline string (including `@[[id|label]]`, `#tag`, `[text](url)`, `https://...`,
 * `**bold**`, `*italic*`, `<u>underline</u>`, `~~strike~~`, `==highlight==`, `` `code` ``, and `\n`)
 * into ProseMirror inline nodes.
 */
export function parseInlineMarkdownToNodes(
  text: string,
  inheritedMarks: readonly Mark[] = [],
  depth = 0,
): PMNode[] {
  if (!text) return [];
  const schema = gapacitiesSchema;
  const nodes: PMNode[] = [];
  const re = new RegExp(INLINE_PARSE_RE.source, "g");
  let lastIndex = 0;
  let match: RegExpExecArray | null;

  const pushText = (value: string, marks: readonly Mark[]) => {
    if (!value) return;
    nodes.push(schema.text(value, marks));
  };

  const addMark = (marks: readonly Mark[], mark: Mark): readonly Mark[] => mark.addToSet(marks);

  while ((match = re.exec(text)) !== null) {
    if (match.index > lastIndex) {
      pushText(text.slice(lastIndex, match.index), inheritedMarks);
    }

    const token = match[0];

    if (token === "\n") {
      nodes.push(schema.nodes.hard_break.create());
    } else if (match[2] && match[3]) {
      // @[[objectId|label]]
      nodes.push(
        schema.nodes.mention.create({
          objectId: match[2],
          label: match[3],
        }),
      );
    } else if (match[4] && match[5]) {
      // [label](https://...)
      const safeHref = sanitizeLinkHref(match[5]);
      if (safeHref) {
        const linkMarks = addMark(inheritedMarks, schema.marks.link.create({ href: safeHref }));
        if (depth < 4) {
          nodes.push(...parseInlineMarkdownToNodes(match[4], linkMarks, depth + 1));
        } else {
          pushText(match[4], linkMarks);
        }
      } else {
        pushText(token, inheritedMarks);
      }
    } else if (/^https?:\/\//i.test(token)) {
      const safeHref = sanitizeLinkHref(token);
      if (safeHref) {
        const linkMarks = addMark(inheritedMarks, schema.marks.link.create({ href: safeHref }));
        pushText(token, linkMarks);
      } else {
        pushText(token, inheritedMarks);
      }
    } else if (match[6] !== undefined || match[7] !== undefined) {
      // `` code `` or `code`
      const codeText = match[6] ?? match[7] ?? "";
      pushText(codeText, [schema.marks.code.create()]);
    } else if (match[8] !== undefined) {
      // <u>...</u>
      const innerMarks = addMark(inheritedMarks, schema.marks.underline.create());
      if (depth < 4) {
        nodes.push(...parseInlineMarkdownToNodes(match[8], innerMarks, depth + 1));
      } else {
        pushText(match[8], innerMarks);
      }
    } else if (match[9] !== undefined) {
      // ***bold italic***
      const innerMarks = addMark(
        addMark(inheritedMarks, schema.marks.bold.create()),
        schema.marks.italic.create(),
      );
      if (depth < 4) {
        nodes.push(...parseInlineMarkdownToNodes(match[9], innerMarks, depth + 1));
      } else {
        pushText(match[9], innerMarks);
      }
    } else if (match[10] !== undefined) {
      // **bold**
      const innerMarks = addMark(inheritedMarks, schema.marks.bold.create());
      if (depth < 4) {
        nodes.push(...parseInlineMarkdownToNodes(match[10], innerMarks, depth + 1));
      } else {
        pushText(match[10], innerMarks);
      }
    } else if (match[11] !== undefined) {
      // ~~strike~~
      const innerMarks = addMark(inheritedMarks, schema.marks.strike.create());
      if (depth < 4) {
        nodes.push(...parseInlineMarkdownToNodes(match[11], innerMarks, depth + 1));
      } else {
        pushText(match[11], innerMarks);
      }
    } else if (match[12] !== undefined) {
      // ==highlight==
      const innerMarks = addMark(inheritedMarks, schema.marks.highlight.create());
      if (depth < 4) {
        nodes.push(...parseInlineMarkdownToNodes(match[12], innerMarks, depth + 1));
      } else {
        pushText(match[12], innerMarks);
      }
    } else if (match[13] !== undefined) {
      // *italic*
      const innerMarks = addMark(inheritedMarks, schema.marks.italic.create());
      if (depth < 4) {
        nodes.push(...parseInlineMarkdownToNodes(match[13], innerMarks, depth + 1));
      } else {
        pushText(match[13], innerMarks);
      }
    } else if (match[14] !== undefined) {
      // #tag
      nodes.push(schema.nodes.tag.create({ name: match[14] }));
    } else {
      pushText(token, inheritedMarks);
    }

    lastIndex = match.index + token.length;
  }

  if (lastIndex < text.length) {
    pushText(text.slice(lastIndex), inheritedMarks);
  }

  return nodes;
}

function parseRichOrMarkdownFragment(content: string, rawRich: unknown): Fragment {
  const verified = deserializeVerifiedRichFragment(rawRich, content);
  if (verified) return verified;
  if (!content) return Fragment.empty;
  return Fragment.fromArray(parseInlineMarkdownToNodes(content));
}

export interface BlockLikeInput {
  id?: string | null;
  blockType: BlockType;
  content: string;
  props?: Record<string, unknown> | null;
}

export function blockToPMNode(block: BlockLikeInput): PMNode {
  const schema = gapacitiesSchema;
  const props = block.props || {};
  const id = block.id && block.id.trim() ? block.id : makeBlockId();
  const width = normalizeWidthMode(props.width);
  const content = typeof block.content === "string" ? block.content : "";

  switch (block.blockType) {
    case "heading1":
    case "heading2":
    case "heading3": {
      const level = block.blockType === "heading1" ? 1 : block.blockType === "heading2" ? 2 : 3;
      return schema.nodes.heading.create(
        { id, level, width },
        parseRichOrMarkdownFragment(content, props.rich),
      );
    }
    case "bullet":
      return schema.nodes.bullet.create(
        { id, indent: normalizeIndent(props.indent), width },
        parseRichOrMarkdownFragment(content, props.rich),
      );
    case "numbered":
      return schema.nodes.numbered.create(
        { id, indent: normalizeIndent(props.indent), width },
        parseRichOrMarkdownFragment(content, props.rich),
      );
    case "todo":
      return schema.nodes.todo.create(
        {
          id,
          checked: Boolean(props.checked),
          priority: typeof props.priority === "string" ? props.priority : "medium",
          dueDate: typeof props.dueDate === "string" ? props.dueDate : null,
          indent: normalizeIndent(props.indent),
          width,
        },
        parseRichOrMarkdownFragment(content, props.rich),
      );
    case "quote":
      return schema.nodes.quote.create(
        { id, width },
        parseRichOrMarkdownFragment(content, props.rich),
      );
    case "callout":
      return schema.nodes.callout.create(
        { id, tone: normalizeCalloutTone(props.tone), width },
        parseRichOrMarkdownFragment(content, props.rich),
      );
    case "toggle": {
      const summaryFrag = parseRichOrMarkdownFragment(content, props.rich);
      const detailsText = typeof props.details === "string" ? props.details : "";
      const detailsFrag = parseRichOrMarkdownFragment(detailsText, props.detailsRich);
      return schema.nodes.toggle.create(
        { id, collapsed: Boolean(props.collapsed), width },
        [
          schema.nodes.toggle_summary.create(null, summaryFrag),
          schema.nodes.toggle_details.create(null, detailsFrag),
        ],
      );
    }
    case "group":
      return schema.nodes.group.create(
        { id, label: typeof props.label === "string" ? props.label : "", width },
        parseRichOrMarkdownFragment(content, props.rich),
      );
    case "code":
      return schema.nodes.code_block.create(
        { id, language: typeof props.language === "string" ? props.language : "plaintext", width },
        content ? schema.text(content) : null,
      );
    case "divider":
      return schema.nodes.divider.create({ id, width });
    case "image":
      return schema.nodes.image.create({
        id,
        mediaId: typeof props.mediaId === "string" ? props.mediaId : "",
        caption: typeof props.caption === "string" ? props.caption : "",
        width,
      });
    case "attachment":
      return schema.nodes.attachment.create({
        id,
        assetId: typeof props.assetId === "string" ? props.assetId : "",
        caption: typeof props.caption === "string" ? props.caption : "",
        width,
      });
    case "object_ref":
      return schema.nodes.object_ref.create({
        id,
        refObjectId: typeof props.refObjectId === "string" ? props.refObjectId : "",
        display: normalizeEmbedDisplay(props.display),
        width,
      });
    case "paragraph":
    default:
      return schema.nodes.paragraph.create(
        { id, width },
        parseRichOrMarkdownFragment(content, props.rich),
      );
  }
}

export function parseBlocksToDoc(blocks: readonly BlockLikeInput[]): PMNode {
  const schema = gapacitiesSchema;
  const seen = new Set<string>();
  const pmNodes: PMNode[] = [];

  for (const b of blocks) {
    let node = blockToPMNode(b);
    const id = String(node.attrs.id || "");
    if (!id || seen.has(id)) {
      node = node.type.create({ ...node.attrs, id: makeBlockId() }, node.content, node.marks);
    }
    seen.add(String(node.attrs.id));
    pmNodes.push(node);
  }

  if (pmNodes.length === 0) {
    pmNodes.push(schema.nodes.paragraph.create({ id: makeBlockId(), width: "standard" }));
  }

  return schema.nodes.doc.create(null, pmNodes);
}

export function pmNodeToLocalBlock(node: PMNode): LocalBlock {
  const blockType = nodeToBlockType(node);
  const id = String(node.attrs.id || "") || makeBlockId();
  const width = normalizeWidthMode(node.attrs.width);
  const props: Record<string, unknown> = {};
  if (width !== "standard") {
    props.width = width;
  }

  switch (node.type.name) {
    case "code_block": {
      props.language = typeof node.attrs.language === "string" ? node.attrs.language : "plaintext";
      return {
        id,
        blockType: "code",
        content: node.textContent,
        props,
      };
    }
    case "divider":
      return { id, blockType: "divider", content: "", props };
    case "image":
      props.mediaId = String(node.attrs.mediaId || "");
      props.caption = String(node.attrs.caption || "");
      return { id, blockType: "image", content: "", props };
    case "attachment":
      props.assetId = String(node.attrs.assetId || "");
      props.caption = String(node.attrs.caption || "");
      return { id, blockType: "attachment", content: "", props };
    case "object_ref":
      props.refObjectId = String(node.attrs.refObjectId || "");
      props.display = normalizeEmbedDisplay(node.attrs.display);
      return { id, blockType: "object_ref", content: "", props };
    case "toggle": {
      const summaryNode = node.childCount >= 1 ? node.child(0) : null;
      const detailsNode = node.childCount >= 2 ? node.child(1) : null;
      const summaryContent = summaryNode ? serializeInlineFragmentToMarkdown(summaryNode.content) : "";
      const detailsContent = detailsNode ? serializeInlineFragmentToMarkdown(detailsNode.content) : "";
      props.collapsed = Boolean(node.attrs.collapsed);
      props.details = detailsContent;
      if (summaryNode && fragmentNeedsRichAst(summaryNode.content)) {
        props.rich = summaryNode.content.toJSON();
      }
      if (detailsNode && fragmentNeedsRichAst(detailsNode.content)) {
        props.detailsRich = detailsNode.content.toJSON();
      }
      return { id, blockType: "toggle", content: summaryContent, props };
    }
    case "todo": {
      props.checked = Boolean(node.attrs.checked);
      props.priority = typeof node.attrs.priority === "string" ? node.attrs.priority : "medium";
      if (typeof node.attrs.dueDate === "string" && node.attrs.dueDate) {
        props.dueDate = node.attrs.dueDate;
      }
      const indent = normalizeIndent(node.attrs.indent);
      if (indent > 0) props.indent = indent;
      const content = serializeInlineFragmentToMarkdown(node.content);
      if (fragmentNeedsRichAst(node.content)) {
        props.rich = node.content.toJSON();
      }
      return { id, blockType: "todo", content, props };
    }
    case "bullet":
    case "numbered": {
      const indent = normalizeIndent(node.attrs.indent);
      if (indent > 0) props.indent = indent;
      const content = serializeInlineFragmentToMarkdown(node.content);
      if (fragmentNeedsRichAst(node.content)) {
        props.rich = node.content.toJSON();
      }
      return { id, blockType, content, props };
    }
    case "callout": {
      props.tone = normalizeCalloutTone(node.attrs.tone);
      const content = serializeInlineFragmentToMarkdown(node.content);
      if (fragmentNeedsRichAst(node.content)) {
        props.rich = node.content.toJSON();
      }
      return { id, blockType: "callout", content, props };
    }
    case "group": {
      if (typeof node.attrs.label === "string" && node.attrs.label) {
        props.label = node.attrs.label;
      }
      const content = serializeInlineFragmentToMarkdown(node.content);
      if (fragmentNeedsRichAst(node.content)) {
        props.rich = node.content.toJSON();
      }
      return { id, blockType: "group", content, props };
    }
    default: {
      const content = serializeInlineFragmentToMarkdown(node.content);
      if (fragmentNeedsRichAst(node.content)) {
        props.rich = node.content.toJSON();
      }
      return { id, blockType, content, props };
    }
  }
}

export function serializeDocToLocalBlocks(doc: PMNode): LocalBlock[] {
  const out: LocalBlock[] = [];
  doc.forEach((child) => {
    out.push(pmNodeToLocalBlock(child));
  });
  return out;
}

/**
 * Computes the Longest Increasing Subsequence (LIS) of known Base-62 fractional `sortKey`s
 * so unmoved blocks preserve their exact `sortKey` while newly inserted or moved blocks
 * receive `null` (instructing the Rust storage engine to generate fresh fractional keys
 * between their neighbors and emit minimal delta-sync log entries).
 */
export function computePreservedSortKeys(
  blocks: readonly { id: string }[],
  knownSortKeys?: ReadonlyMap<string, string>,
): (string | null)[] {
  const n = blocks.length;
  const result: (string | null)[] = new Array(n).fill(null);
  if (!knownSortKeys || knownSortKeys.size === 0 || n === 0) {
    return result;
  }

  const candidateIndices: number[] = [];
  const candidateKeys: string[] = [];
  for (let i = 0; i < n; i++) {
    const sk = knownSortKeys.get(blocks[i].id);
    if (sk && sk.length > 0) {
      candidateIndices.push(i);
      candidateKeys.push(sk);
    }
  }
  const m = candidateKeys.length;
  if (m === 0) return result;

  // Patience-sorting O(m log m) strictly increasing subsequence on ASCII Base-62 keys
  const tailsIdx: number[] = [];
  const prevIdx: number[] = new Array(m).fill(-1);
  for (let i = 0; i < m; i++) {
    const key = candidateKeys[i];
    let lo = 0;
    let hi = tailsIdx.length;
    while (lo < hi) {
      const mid = (lo + hi) >> 1;
      if (candidateKeys[tailsIdx[mid]] < key) {
        lo = mid + 1;
      } else {
        hi = mid;
      }
    }
    if (lo > 0) {
      prevIdx[i] = tailsIdx[lo - 1];
    }
    if (lo === tailsIdx.length) {
      tailsIdx.push(i);
    } else {
      tailsIdx[lo] = i;
    }
  }

  let cur = tailsIdx[tailsIdx.length - 1];
  while (cur >= 0) {
    result[candidateIndices[cur]] = candidateKeys[cur];
    cur = prevIdx[cur];
  }
  return result;
}

export function localBlocksToBlockInputs(
  blocks: readonly LocalBlock[],
  knownSortKeys?: ReadonlyMap<string, string>,
): BlockInput[] {
  const preserved = computePreservedSortKeys(blocks, knownSortKeys);
  return blocks.map((b, idx) => ({
    id: b.id,
    sortKey: preserved[idx],
    blockType: b.blockType,
    content: b.content,
    props: b.props,
  }));
}

export function blocksDifferFromDoc(doc: PMNode, incoming: readonly Block[]): boolean {
  const local = serializeDocToLocalBlocks(doc);
  const normalized: LocalBlock[] =
    incoming.length > 0
      ? incoming.map((b) => ({
          id: b.id,
          blockType: b.blockType,
          content: b.content,
          props: b.props || {},
        }))
      : [{ id: local[0]?.id || "", blockType: "paragraph", content: "", props: {} }];
  if (local.length !== normalized.length) return true;
  for (let i = 0; i < local.length; i++) {
    const a = local[i];
    const b = normalized[i];
    if (
      a.id !== b.id ||
      a.blockType !== b.blockType ||
      a.content !== b.content ||
      JSON.stringify(a.props) !== JSON.stringify(b.props)
    ) {
      return true;
    }
  }
  return false;
}

/**
 * Parses multi-line plain/Markdown clipboard text into structured ProseMirror block nodes
 * so pasting Markdown headings, lists, checkboxes, quotes, code fences, and inline styles
 * immediately renders as rich WYSIWYG blocks.
 */
export function parseMarkdownTextToBlockNodes(rawText: string): PMNode[] {
  const schema = gapacitiesSchema;
  const lines = rawText.replace(/\r\n/g, "\n").replace(/\r/g, "\n").split("\n");
  const result: PMNode[] = [];
  let i = 0;

  while (i < lines.length) {
    const line = lines[i];

    // Fenced code block
    const fenceMatch = line.match(/^```([a-zA-Z0-9_+-]*)\s*$/);
    if (fenceMatch) {
      const language = fenceMatch[1] ? fenceMatch[1].toLowerCase() : "plaintext";
      const codeLines: string[] = [];
      i += 1;
      while (i < lines.length && !/^```\s*$/.test(lines[i])) {
        codeLines.push(lines[i]);
        i += 1;
      }
      if (i < lines.length) i += 1; // skip closing fence
      const codeText = codeLines.join("\n");
      result.push(
        schema.nodes.code_block.create(
          { id: makeBlockId(), language, width: "standard" },
          codeText ? schema.text(codeText) : null,
        ),
      );
      continue;
    }

    if (/^\s*(---|\*\*\*|___)\s*$/.test(line)) {
      result.push(schema.nodes.divider.create({ id: makeBlockId(), width: "standard" }));
      i += 1;
      continue;
    }

    const hMatch = line.match(/^(#{1,3})\s+(.*)$/);
    if (hMatch) {
      const level = hMatch[1].length as 1 | 2 | 3;
      result.push(
        schema.nodes.heading.create(
          { id: makeBlockId(), level, width: "standard" },
          Fragment.fromArray(parseInlineMarkdownToNodes(hMatch[2])),
        ),
      );
      i += 1;
      continue;
    }

    const todoMatch = line.match(/^(\s*)(?:[-*+]\s+)?\[([ xX])\]\s+(.*)$/);
    if (todoMatch) {
      const indent = Math.min(3, Math.floor(todoMatch[1].length / 2));
      const checked = todoMatch[2].toLowerCase() === "x";
      result.push(
        schema.nodes.todo.create(
          { id: makeBlockId(), checked, priority: "medium", dueDate: null, indent, width: "standard" },
          Fragment.fromArray(parseInlineMarkdownToNodes(todoMatch[3])),
        ),
      );
      i += 1;
      continue;
    }

    const bulletMatch = line.match(/^(\s*)[-*+]\s+(.*)$/);
    if (bulletMatch) {
      const indent = Math.min(3, Math.floor(bulletMatch[1].length / 2));
      result.push(
        schema.nodes.bullet.create(
          { id: makeBlockId(), indent, width: "standard" },
          Fragment.fromArray(parseInlineMarkdownToNodes(bulletMatch[2])),
        ),
      );
      i += 1;
      continue;
    }

    const numMatch = line.match(/^(\s*)\d+\.\s+(.*)$/);
    if (numMatch) {
      const indent = Math.min(3, Math.floor(numMatch[1].length / 2));
      result.push(
        schema.nodes.numbered.create(
          { id: makeBlockId(), indent, width: "standard" },
          Fragment.fromArray(parseInlineMarkdownToNodes(numMatch[2])),
        ),
      );
      i += 1;
      continue;
    }

    const quoteMatch = line.match(/^>\s?(.*)$/);
    if (quoteMatch) {
      result.push(
        schema.nodes.quote.create(
          { id: makeBlockId(), width: "standard" },
          Fragment.fromArray(parseInlineMarkdownToNodes(quoteMatch[1])),
        ),
      );
      i += 1;
      continue;
    }

    // Skip duplicate blank lines between pasted blocks if non-empty blocks surround them
    if (line.trim() === "" && lines.length > 1) {
      i += 1;
      continue;
    }

    result.push(
      schema.nodes.paragraph.create(
        { id: makeBlockId(), width: "standard" },
        Fragment.fromArray(parseInlineMarkdownToNodes(line)),
      ),
    );
    i += 1;
  }

  return result;
}
