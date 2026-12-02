import { Fragment, Mark, Node as PMNode } from "prosemirror-model";
import type { Block, BlockInput, BlockType } from "../types/models";
import {
  gapacitiesSchema,
  makeBlockId,
  nodeToBlockType,
  normalizeCalloutTone,
  normalizeEmbedDisplay,
  normalizeIndent,
  normalizeTableAlignments,
  normalizeTableColWidths,
  normalizeTableFitMode,
  normalizeTableHeaders,
  normalizeTableRows,
  normalizeWidthMode,
  sanitizeLinkHref,
  type TableColumnAlign,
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
  out = out.replace(/#\[\[[^|\]]+\|([^\]]+)\]\]/g, "#$1");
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
      const tagId = String(node.attrs.tagId || "");
      const name = String(node.attrs.name || "").replace(/^#/, "");
      out += name ? (tagId ? `#[[${tagId}|${name}]]` : `#${name}`) : "";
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
  /(\n|@\[\[([^|\]]+)\|([^\]]+)\]\]|\[([^\]\n]+)\]\((https?:\/\/[^\s)]+)\)|https?:\/\/[^\s<>"'`)\]]+|`` ([^`\n]+?) ``|`([^`\n]+)`|<u>((?:(?!<\/u>)[^\n])+)<\/u>|\*\*\*((?:(?!\*\*\*)[^\n])+)\*\*\*|\*\*((?:(?!\*\*)[^\n])+)\*\*|~~((?:(?!~~)[^\n])+)~~|==((?:(?!==)[^\n])+)==|(?<!\*)\*((?:(?!\*)[^\n])+)\*(?!\*)|(?:^|(?<=[\s。、！？（）()\[\]「」『』【】〈〉《》]))#([a-zA-Z0-9_\-\u3040-\u30ff\u3400-\u9fff]+)|#\[\[([^|\]]+)\|([^\]]+)\]\])/g;

export interface InlineParseOptions {
  /**
   * When provided (e.g. during external clipboard paste), only `#name` tokens matching an
   * existing tag (case-insensitive) become `tag` nodes; unknown `#words` stay plain text!
   */
  allowedTagNames?: ReadonlySet<string>;
}

/**
 * Parses a Markdown inline string (including `@[[id|label]]`, `#tag`, `[text](url)`, `https://...`,
 * `**bold**`, `*italic*`, `<u>underline</u>`, `~~strike~~`, `==highlight==`, `` `code` ``, and `\n`)
 * into ProseMirror inline nodes.
 */
export function parseInlineMarkdownToNodes(
  text: string,
  options?: InlineParseOptions,
): PMNode[];
export function parseInlineMarkdownToNodes(
  text: string,
  inheritedMarks?: readonly Mark[],
  depth?: number,
  options?: InlineParseOptions,
): PMNode[];
export function parseInlineMarkdownToNodes(
  text: string,
  marksOrOptions: readonly Mark[] | InlineParseOptions = [],
  depth = 0,
  maybeOptions?: InlineParseOptions,
): PMNode[] {
  if (!text) return [];
  const isMarksArray = Array.isArray(marksOrOptions);
  const inheritedMarks: readonly Mark[] = isMarksArray
    ? (marksOrOptions as readonly Mark[])
    : [];
  const options: InlineParseOptions | undefined = isMarksArray
    ? maybeOptions
    : (marksOrOptions as InlineParseOptions | undefined);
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
          nodes.push(...parseInlineMarkdownToNodes(match[4], linkMarks, depth + 1, options));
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
        nodes.push(...parseInlineMarkdownToNodes(match[8], innerMarks, depth + 1, options));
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
        nodes.push(...parseInlineMarkdownToNodes(match[9], innerMarks, depth + 1, options));
      } else {
        pushText(match[9], innerMarks);
      }
    } else if (match[10] !== undefined) {
      // **bold**
      const innerMarks = addMark(inheritedMarks, schema.marks.bold.create());
      if (depth < 4) {
        nodes.push(...parseInlineMarkdownToNodes(match[10], innerMarks, depth + 1, options));
      } else {
        pushText(match[10], innerMarks);
      }
    } else if (match[11] !== undefined) {
      // ~~strike~~
      const innerMarks = addMark(inheritedMarks, schema.marks.strike.create());
      if (depth < 4) {
        nodes.push(...parseInlineMarkdownToNodes(match[11], innerMarks, depth + 1, options));
      } else {
        pushText(match[11], innerMarks);
      }
    } else if (match[12] !== undefined) {
      // ==highlight==
      const innerMarks = addMark(inheritedMarks, schema.marks.highlight.create());
      if (depth < 4) {
        nodes.push(...parseInlineMarkdownToNodes(match[12], innerMarks, depth + 1, options));
      } else {
        pushText(match[12], innerMarks);
      }
    } else if (match[13] !== undefined) {
      // *italic*
      const innerMarks = addMark(inheritedMarks, schema.marks.italic.create());
      if (depth < 4) {
        nodes.push(...parseInlineMarkdownToNodes(match[13], innerMarks, depth + 1, options));
      } else {
        pushText(match[13], innerMarks);
      }
    } else if (match[14] !== undefined) {
      // #tag
      const tagName = match[14];
      if (!options?.allowedTagNames || options.allowedTagNames.has(tagName.toLowerCase())) {
        nodes.push(schema.nodes.tag.create({ name: tagName }));
      } else {
        pushText(token, inheritedMarks);
      }
    } else if (match[15] && match[16]) {
      // #[[tagId|name]]
      nodes.push(schema.nodes.tag.create({ tagId: match[15], name: match[16] }));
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

function splitMarkdownTableRow(line: string): string[] {
  let trimmed = line.trim();
  if (trimmed.startsWith("|")) trimmed = trimmed.slice(1);
  if (trimmed.endsWith("|") && !trimmed.endsWith("\\|")) trimmed = trimmed.slice(0, -1);

  const cells: string[] = [];
  let cur = "";
  let inCode = false;
  let bracketDepth = 0;
  for (let i = 0; i < trimmed.length; i++) {
    const ch = trimmed[i];
    if (ch === "`") {
      inCode = !inCode;
      cur += ch;
      continue;
    }
    if (ch === "\\" && i + 1 < trimmed.length && (trimmed[i + 1] === "|" || trimmed[i + 1] === "\\") && !inCode) {
      cur += trimmed[i + 1];
      i += 1;
      continue;
    }
    if (!inCode) {
      if (ch === "[") {
        bracketDepth += 1;
      } else if (ch === "]") {
        bracketDepth = Math.max(0, bracketDepth - 1);
      } else if (ch === "|" && bracketDepth === 0) {
        cells.push(cur.trim());
        cur = "";
        continue;
      }
    }
    cur += ch;
  }
  cells.push(cur.trim());
  return cells;
}

export function isMarkdownTableDelimiterLine(line: string): boolean {
  const t = line.trim();
  if (!t.includes("|") || !t.includes("-")) return false;
  const cells = splitMarkdownTableRow(t);
  return cells.length > 0 && cells.every((c) => /^:?-+:?$/.test(c));
}

export function parseMarkdownTableLines(lines: readonly string[]): {
  headers: string[];
  alignments: TableColumnAlign[];
  rows: string[][];
} | null {
  if (lines.length < 2) return null;
  if (!isMarkdownTableDelimiterLine(lines[1])) return null;
  const rawHeaders = splitMarkdownTableRow(lines[0]);
  const delimCells = splitMarkdownTableRow(lines[1]);
  const colCount = Math.max(1, rawHeaders.length, delimCells.length);
  const headers: string[] = [];
  const alignments: TableColumnAlign[] = [];
  const unescapeBr = (cell: string): string => cell.replace(/<br\s*\/?>/gi, "\n");
  for (let i = 0; i < colCount; i++) {
    headers.push(unescapeBr(rawHeaders[i] ?? ""));
    const dc = (delimCells[i] ?? "").trim();
    if (dc.startsWith(":") && dc.endsWith(":")) alignments.push("center");
    else if (dc.endsWith(":")) alignments.push("right");
    else alignments.push("left");
  }
  const rows: string[][] = [];
  for (let r = 2; r < lines.length; r++) {
    if (!lines[r].trim()) continue;
    const rawRow = splitMarkdownTableRow(lines[r]);
    const row: string[] = [];
    for (let c = 0; c < colCount; c++) {
      row.push(unescapeBr(rawRow[c] ?? ""));
    }
    rows.push(row);
  }
  if (rows.length === 0) {
    rows.push(new Array(colCount).fill(""));
  }
  return { headers, alignments, rows };
}

function escapeTableCell(cell: string): string {
  const clean = String(cell ?? "").replace(/\r?\n/g, "<br>");
  let out = "";
  let inCode = false;
  let bracketDepth = 0;
  for (let i = 0; i < clean.length; i++) {
    const ch = clean[i];
    if (ch === "`") {
      inCode = !inCode;
      out += ch;
      continue;
    }
    if (!inCode) {
      if (ch === "[") {
        bracketDepth += 1;
      } else if (ch === "]") {
        bracketDepth = Math.max(0, bracketDepth - 1);
      } else if (ch === "|" && bracketDepth === 0) {
        out += "\\|";
        continue;
      }
    }
    out += ch;
  }
  return out;
}

export function formatMarkdownTable(
  headers: readonly string[],
  alignments: readonly TableColumnAlign[],
  rows: readonly (readonly string[])[],
): string {
  const colCount = Math.max(1, headers.length);
  const hCells: string[] = [];
  const dCells: string[] = [];
  for (let i = 0; i < colCount; i++) {
    hCells.push(escapeTableCell(headers[i] ?? ""));
    const al = alignments[i] ?? "left";
    dCells.push(al === "center" ? ":---:" : al === "right" ? "---:" : ":---");
  }
  const outLines = [`| ${hCells.join(" | ")} |`, `| ${dCells.join(" | ")} |`];
  const effectiveRows = rows.length > 0 ? rows : [new Array(colCount).fill("")];
  for (const r of effectiveRows) {
    const rCells: string[] = [];
    for (let i = 0; i < colCount; i++) {
      rCells.push(escapeTableCell(r[i] ?? ""));
    }
    outLines.push(`| ${rCells.join(" | ")} |`);
  }
  return outLines.join("\n");
}

export function blockToPMNode(block: BlockLikeInput): PMNode {
  const schema = gapacitiesSchema;
  const props = block.props || {};
  const id = block.id && block.id.trim() ? block.id : makeBlockId();
  const width = normalizeWidthMode(props.width);
  const indent = normalizeIndent(props.indent);
  const content = typeof block.content === "string" ? block.content : "";

  switch (block.blockType) {
    case "heading1":
    case "heading2":
    case "heading3":
    case "heading4": {
      const level =
        block.blockType === "heading1"
          ? 1
          : block.blockType === "heading2"
            ? 2
            : block.blockType === "heading4"
              ? 4
              : 3;
      return schema.nodes.heading.create(
        { id, level, indent, width },
        parseRichOrMarkdownFragment(content, props.rich),
      );
    }
    case "bullet":
      return schema.nodes.bullet.create(
        { id, indent, width },
        parseRichOrMarkdownFragment(content, props.rich),
      );
    case "numbered":
      return schema.nodes.numbered.create(
        { id, indent, width },
        parseRichOrMarkdownFragment(content, props.rich),
      );
    case "todo":
      return schema.nodes.todo.create(
        {
          id,
          checked: Boolean(props.checked),
          priority: typeof props.priority === "string" ? props.priority : "medium",
          dueDate: typeof props.dueDate === "string" ? props.dueDate : null,
          indent,
          width,
        },
        parseRichOrMarkdownFragment(content, props.rich),
      );
    case "quote":
      return schema.nodes.quote.create(
        { id, indent, width },
        parseRichOrMarkdownFragment(content, props.rich),
      );
    case "callout":
      return schema.nodes.callout.create(
        { id, tone: normalizeCalloutTone(props.tone), indent, width },
        parseRichOrMarkdownFragment(content, props.rich),
      );
    case "toggle": {
      const summaryFrag = parseRichOrMarkdownFragment(content, props.rich);
      const detailsText = typeof props.details === "string" ? props.details : "";
      const detailsFrag = parseRichOrMarkdownFragment(detailsText, props.detailsRich);
      return schema.nodes.toggle.create(
        { id, collapsed: Boolean(props.collapsed), indent, width },
        [
          schema.nodes.toggle_summary.create(null, summaryFrag),
          schema.nodes.toggle_details.create(null, detailsFrag),
        ],
      );
    }
    case "group":
      return schema.nodes.group.create(
        { id, label: typeof props.label === "string" ? props.label : "", indent, width },
        parseRichOrMarkdownFragment(content, props.rich),
      );
    case "code":
      return schema.nodes.code_block.create(
        { id, language: typeof props.language === "string" ? props.language : "plaintext", indent, width },
        content ? schema.text(content) : null,
      );
    case "table": {
      const parsedFromMd = !Array.isArray(props.headers) && content ? parseMarkdownTableLines(content.split("\n")) : null;
      const headers = parsedFromMd ? parsedFromMd.headers : normalizeTableHeaders(props.headers);
      const alignments = parsedFromMd
        ? parsedFromMd.alignments
        : normalizeTableAlignments(props.alignments, headers.length);
      const rows = parsedFromMd ? parsedFromMd.rows : normalizeTableRows(props.rows, headers.length);
      const colWidths = normalizeTableColWidths(props.colWidths, headers.length);
      const fitMode = normalizeTableFitMode(props.fitMode);
      return schema.nodes.table.create({
        id,
        headers,
        alignments,
        rows,
        colWidths,
        fitMode,
        indent,
        width,
      });
    }
    case "divider":
      return schema.nodes.divider.create({ id, indent, width });
    case "image":
      return schema.nodes.image.create({
        id,
        mediaId: typeof props.mediaId === "string" ? props.mediaId : "",
        caption: typeof props.caption === "string" ? props.caption : "",
        refObjectId: typeof props.refObjectId === "string" ? props.refObjectId : "",
        refObjectTitle: typeof props.refObjectTitle === "string" ? props.refObjectTitle : "",
        indent,
        width,
      });
    case "attachment":
      return schema.nodes.attachment.create({
        id,
        assetId: typeof props.assetId === "string" ? props.assetId : "",
        caption: typeof props.caption === "string" ? props.caption : "",
        refObjectId: typeof props.refObjectId === "string" ? props.refObjectId : "",
        refObjectTitle: typeof props.refObjectTitle === "string" ? props.refObjectTitle : "",
        indent,
        width,
      });
    case "object_ref":
      return schema.nodes.object_ref.create({
        id,
        refObjectId: typeof props.refObjectId === "string" ? props.refObjectId : "",
        display: normalizeEmbedDisplay(props.display),
        indent,
        width,
      });
    case "paragraph":
    default:
      return schema.nodes.paragraph.create(
        { id, indent, width },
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
  const indent = normalizeIndent(node.attrs.indent);
  const props: Record<string, unknown> = {};
  if (width !== "standard") {
    props.width = width;
  }
  if (indent > 0) {
    props.indent = indent;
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
    case "table": {
      const headers = normalizeTableHeaders(node.attrs.headers);
      const alignments = normalizeTableAlignments(node.attrs.alignments, headers.length);
      const rows = normalizeTableRows(node.attrs.rows, headers.length);
      const colWidths = normalizeTableColWidths(node.attrs.colWidths, headers.length);
      const fitMode = normalizeTableFitMode(node.attrs.fitMode);
      props.headers = headers;
      props.alignments = alignments;
      props.rows = rows;
      if (colWidths.length === headers.length) {
        props.colWidths = colWidths;
      }
      if (fitMode !== "auto") {
        props.fitMode = fitMode;
      }
      return {
        id,
        blockType: "table",
        content: formatMarkdownTable(headers, alignments, rows),
        props,
      };
    }
    case "divider":
      return { id, blockType: "divider", content: "", props };
    case "image":
      props.mediaId = String(node.attrs.mediaId || "");
      props.caption = String(node.attrs.caption || "");
      if (typeof node.attrs.refObjectId === "string" && node.attrs.refObjectId) {
        props.refObjectId = node.attrs.refObjectId;
      }
      if (typeof node.attrs.refObjectTitle === "string" && node.attrs.refObjectTitle) {
        props.refObjectTitle = node.attrs.refObjectTitle;
      }
      return { id, blockType: "image", content: "", props };
    case "attachment":
      props.assetId = String(node.attrs.assetId || "");
      props.caption = String(node.attrs.caption || "");
      if (typeof node.attrs.refObjectId === "string" && node.attrs.refObjectId) {
        props.refObjectId = node.attrs.refObjectId;
      }
      if (typeof node.attrs.refObjectTitle === "string" && node.attrs.refObjectTitle) {
        props.refObjectTitle = node.attrs.refObjectTitle;
      }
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
      const content = serializeInlineFragmentToMarkdown(node.content);
      if (fragmentNeedsRichAst(node.content)) {
        props.rich = node.content.toJSON();
      }
      return { id, blockType: "todo", content, props };
    }
    case "bullet":
    case "numbered": {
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
export function parseMarkdownTextToBlockNodes(rawText: string, options?: InlineParseOptions): PMNode[] {
  const schema = gapacitiesSchema;
  const lines = rawText.replace(/\r\n/g, "\n").replace(/\r/g, "\n").split("\n");
  const result: PMNode[] = [];
  let i = 0;

  while (i < lines.length) {
    const line = lines[i];

    // Fenced code block
    const fenceMatch = line.match(/^(\s*)```([a-zA-Z0-9_+-]*)\s*$/);
    if (fenceMatch) {
      const indent = Math.min(4, Math.floor(fenceMatch[1].length / 4));
      const language = fenceMatch[2] ? fenceMatch[2].toLowerCase() : "plaintext";
      const codeLines: string[] = [];
      i += 1;
      while (i < lines.length && !/^\s*```\s*$/.test(lines[i])) {
        codeLines.push(lines[i]);
        i += 1;
      }
      if (i < lines.length) i += 1; // skip closing fence
      const codeText = codeLines.join("\n");
      result.push(
        schema.nodes.code_block.create(
          { id: makeBlockId(), language, indent, width: "standard" },
          codeText ? schema.text(codeText) : null,
        ),
      );
      continue;
    }

    // GFM Markdown table (piped `| a | b |` or unpiped `a | b`)
    if (
      line.includes("|") &&
      i + 1 < lines.length &&
      isMarkdownTableDelimiterLine(lines[i + 1]) &&
      splitMarkdownTableRow(line).length === splitMarkdownTableRow(lines[i + 1]).length
    ) {
      const startedWithPipe = line.trim().startsWith("|");
      const tableLines: string[] = [line, lines[i + 1]];
      i += 2;
      while (
        i < lines.length &&
        lines[i].trim() !== "" &&
        (startedWithPipe ? lines[i].trim().startsWith("|") : lines[i].includes("|"))
      ) {
        tableLines.push(lines[i]);
        i += 1;
      }
      const parsedTable = parseMarkdownTableLines(tableLines);
      if (parsedTable) {
        result.push(
          schema.nodes.table.create({
            id: makeBlockId(),
            headers: parsedTable.headers,
            alignments: parsedTable.alignments,
            rows: parsedTable.rows,
            indent: 0,
            width: "standard",
          }),
        );
        continue;
      }
    }

    if (/^\s*(---|\*\*\*|___)\s*$/.test(line)) {
      result.push(schema.nodes.divider.create({ id: makeBlockId(), indent: 0, width: "standard" }));
      i += 1;
      continue;
    }

    const hMatch = line.match(/^(\s*)(#{1,6})\s+(.*)$/);
    if (hMatch) {
      const indent = Math.min(4, Math.floor(hMatch[1].length / 4));
      const level = Math.min(4, hMatch[2].length) as 1 | 2 | 3 | 4;
      result.push(
        schema.nodes.heading.create(
          { id: makeBlockId(), level, indent, width: "standard" },
          Fragment.fromArray(parseInlineMarkdownToNodes(hMatch[3], [], 0, options)),
        ),
      );
      i += 1;
      continue;
    }

    const todoMatch = line.match(/^(\s*)(?:[-*+]\s+)?\[([ xX])\]\s+(.*)$/);
    if (todoMatch) {
      const rawSpaces = todoMatch[1].replace(/\t/g, "    ").length;
      const indent = Math.min(4, rawSpaces >= 4 ? Math.floor(rawSpaces / 4) : Math.floor(rawSpaces / 2));
      const checked = todoMatch[2].toLowerCase() === "x";
      result.push(
        schema.nodes.todo.create(
          { id: makeBlockId(), checked, priority: "medium", dueDate: null, indent, width: "standard" },
          Fragment.fromArray(parseInlineMarkdownToNodes(todoMatch[3], [], 0, options)),
        ),
      );
      i += 1;
      continue;
    }

    const bulletMatch = line.match(/^(\s*)[-*+]\s+(.*)$/);
    if (bulletMatch) {
      const rawSpaces = bulletMatch[1].replace(/\t/g, "    ").length;
      const indent = Math.min(4, rawSpaces >= 4 ? Math.floor(rawSpaces / 4) : Math.floor(rawSpaces / 2));
      result.push(
        schema.nodes.bullet.create(
          { id: makeBlockId(), indent, width: "standard" },
          Fragment.fromArray(parseInlineMarkdownToNodes(bulletMatch[2], [], 0, options)),
        ),
      );
      i += 1;
      continue;
    }

    const numMatch = line.match(/^(\s*)\d+\.\s+(.*)$/);
    if (numMatch) {
      const rawSpaces = numMatch[1].replace(/\t/g, "    ").length;
      const indent = Math.min(4, rawSpaces >= 4 ? Math.floor(rawSpaces / 4) : Math.floor(rawSpaces / 2));
      result.push(
        schema.nodes.numbered.create(
          { id: makeBlockId(), indent, width: "standard" },
          Fragment.fromArray(parseInlineMarkdownToNodes(numMatch[2], [], 0, options)),
        ),
      );
      i += 1;
      continue;
    }

    const quoteMatch = line.match(/^(\s*)>\s?(.*)$/);
    if (quoteMatch) {
      const indent = Math.min(4, Math.floor(quoteMatch[1].length / 4));
      result.push(
        schema.nodes.quote.create(
          { id: makeBlockId(), indent, width: "standard" },
          Fragment.fromArray(parseInlineMarkdownToNodes(quoteMatch[2], [], 0, options)),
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
        { id: makeBlockId(), indent: 0, width: "standard" },
        Fragment.fromArray(parseInlineMarkdownToNodes(line, [], 0, options)),
      ),
    );
    i += 1;
  }

  return result;
}
