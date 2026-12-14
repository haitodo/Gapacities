import { Schema, type MarkSpec, type Node as PMNode, type NodeSpec } from "prosemirror-model";
import type { BlockType } from "../types/models";

export type BlockWidthMode = "standard" | "wide" | "full";
export type CalloutTone = "info" | "tip" | "warning" | "note";
export type EmbedDisplayMode = "inline" | "small_card" | "wide_card" | "embed";
export type TableColumnAlign = "left" | "center" | "right";
export type TableFitMode = "auto" | "full";

export const NON_TEXT_BLOCK_TYPES: ReadonlySet<BlockType> = new Set([
  "image",
  "attachment",
  "object_ref",
  "divider",
  "table",
]);

export const TEXT_BLOCK_TYPES: ReadonlySet<BlockType> = new Set([
  "paragraph",
  "heading1",
  "heading2",
  "heading3",
  "heading4",
  "todo",
  "bullet",
  "numbered",
  "quote",
  "callout",
  "toggle",
]);

let blockIdCounter = 0;

export function makeBlockId(): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return `blk_${crypto.randomUUID().replace(/-/g, "")}`;
  }
  blockIdCounter = (blockIdCounter + 1) % 1_000_000;
  return `blk_${Date.now().toString(36)}_${blockIdCounter.toString(36)}_${Math.random().toString(36).slice(2, 6)}`;
}

export function sanitizeLinkHref(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  try {
    const parsed = new URL(trimmed);
    if (parsed.protocol === "http:" || parsed.protocol === "https:" || parsed.protocol === "mailto:") {
      return parsed.href;
    }
    return null;
  } catch {
    return null;
  }
}

export function normalizeWidthMode(value: unknown): BlockWidthMode {
  if (value === "wide" || value === "full") return value;
  return "standard";
}

export function normalizeIndent(value: unknown): number {
  const n = Number(value);
  if (!Number.isFinite(n)) return 0;
  return Math.max(0, Math.min(4, Math.trunc(n)));
}

export function normalizeTableHeaders(value: unknown): string[] {
  if (Array.isArray(value) && value.length > 0) {
    return value.map((v) => String(v ?? ""));
  }
  return ["Column 1", "Column 2"];
}

export function normalizeTableAlignments(value: unknown, colCount: number): TableColumnAlign[] {
  const raw = Array.isArray(value) ? value : [];
  const out: TableColumnAlign[] = [];
  for (let i = 0; i < colCount; i++) {
    const a = raw[i];
    out.push(a === "center" || a === "right" ? a : "left");
  }
  return out;
}

export function normalizeTableRows(value: unknown, colCount: number): string[][] {
  if (!Array.isArray(value) || value.length === 0) {
    return [new Array(colCount).fill("")];
  }
  return value.map((row) => {
    const arr = Array.isArray(row) ? row : [];
    const normalized: string[] = [];
    for (let i = 0; i < colCount; i++) {
      normalized.push(String(arr[i] ?? ""));
    }
    return normalized;
  });
}

export const MIN_TABLE_COL_WIDTH = 80;
export const MAX_TABLE_COL_WIDTH = 640;

export function normalizeTableColWidths(value: unknown, colCount: number): number[] {
  if (!Array.isArray(value) || value.length !== colCount || colCount <= 0) {
    return [];
  }
  const out: number[] = [];
  for (let i = 0; i < colCount; i++) {
    const n = Number(value[i]);
    if (!Number.isFinite(n) || n <= 0) {
      return [];
    }
    out.push(Math.max(MIN_TABLE_COL_WIDTH, Math.min(MAX_TABLE_COL_WIDTH, Math.round(n))));
  }
  return out;
}

export function normalizeTableFitMode(value: unknown): TableFitMode {
  return value === "full" ? "full" : "auto";
}

export function normalizeCalloutTone(value: unknown): CalloutTone {
  if (value === "tip" || value === "warning" || value === "note") return value;
  return "info";
}

export function normalizeEmbedDisplay(value: unknown): EmbedDisplayMode {
  if (value === "inline" || value === "small_card" || value === "wide_card" || value === "embed") {
    return value;
  }
  return "wide_card";
}

export function nodeToBlockType(node: PMNode): BlockType {
  switch (node.type.name) {
    case "heading": {
      const level = Number(node.attrs.level);
      if (level === 1) return "heading1";
      if (level === 2) return "heading2";
      if (level === 4) return "heading4";
      return "heading3";
    }
    case "todo":
      return "todo";
    case "bullet":
      return "bullet";
    case "numbered":
      return "numbered";
    case "toggle":
      return "toggle";
    case "quote":
      return "quote";
    case "callout":
      return "callout";
    case "code_block":
      return "code";
    case "table":
      return "table";
    case "divider":
      return "divider";
    case "group":
      return "group";
    case "object_ref":
      return "object_ref";
    case "image":
      return "image";
    case "attachment":
      return "attachment";
    default:
      return "paragraph";
  }
}

export function blockRowClassName(node: PMNode): string {
  const bt = nodeToBlockType(node);
  const parts = ["block-row", `block-type-${bt}`];
  const width = normalizeWidthMode(node.attrs.width);
  if (width === "wide") parts.push("width-wide");
  else if (width === "full") parts.push("width-full");

  const indent = normalizeIndent(node.attrs.indent);
  if (indent > 0) parts.push(`indent-${indent}`);
  return parts.join(" ");
}

const nodes: Record<string, NodeSpec> = {
  doc: {
    content: "block+",
  },

  paragraph: {
    group: "block",
    content: "inline*",
    attrs: {
      id: { default: "" },
      indent: { default: 0 },
      width: { default: "standard" },
    },
    parseDOM: [
      {
        tag: "div.block-type-paragraph",
        getAttrs: (el) => {
          const dom = el as HTMLElement;
          return {
            id: dom.getAttribute("data-block-id") || "",
            indent: normalizeIndent(dom.getAttribute("data-indent")),
            width: dom.classList.contains("width-full")
              ? "full"
              : dom.classList.contains("width-wide")
                ? "wide"
                : "standard",
          };
        },
      },
      { tag: "p" },
    ],
    toDOM(node) {
      return [
        "div",
        {
          class: blockRowClassName(node),
          "data-block-id": node.attrs.id || "",
          "data-indent": String(normalizeIndent(node.attrs.indent)),
        },
        [
          "div",
          { class: "block-content-wrap" },
          ["div", { class: "pm-block-text" }, 0],
        ],
      ];
    },
  },

  heading: {
    group: "block",
    content: "inline*",
    defining: true,
    attrs: {
      id: { default: "" },
      level: { default: 1 },
      indent: { default: 0 },
      width: { default: "standard" },
    },
    parseDOM: [
      { tag: "h1", attrs: { level: 1 } },
      { tag: "h2", attrs: { level: 2 } },
      { tag: "h3", attrs: { level: 3 } },
      { tag: "h4", attrs: { level: 4 } },
      { tag: "h5", attrs: { level: 4 } },
      { tag: "h6", attrs: { level: 4 } },
    ],
    toDOM(node) {
      const level = Number(node.attrs.level) || 1;
      const headingClass =
        level === 1
          ? "block-h1"
          : level === 2
            ? "block-h2"
            : level === 4
              ? "block-h4"
              : "block-h3";
      return [
        "div",
        {
          class: blockRowClassName(node),
          "data-block-id": node.attrs.id || "",
          "data-indent": String(normalizeIndent(node.attrs.indent)),
        },
        [
          "div",
          { class: "block-content-wrap" },
          ["div", { class: `pm-block-text ${headingClass}` }, 0],
        ],
      ];
    },
  },

  bullet: {
    group: "block",
    content: "inline*",
    defining: true,
    attrs: {
      id: { default: "" },
      indent: { default: 0 },
      width: { default: "standard" },
    },
    parseDOM: [
      {
        tag: "div.block-type-bullet",
        getAttrs: (el) => {
          const dom = el as HTMLElement;
          return {
            id: dom.getAttribute("data-block-id") || "",
            indent: normalizeIndent(dom.getAttribute("data-indent")),
          };
        },
      },
      {
        tag: "li",
        getAttrs: (el) => {
          const dom = el as HTMLElement;
          if (dom.parentElement?.tagName === "OL") return false;
          if (dom.querySelector('input[type="checkbox"]')) return false;
          return { indent: 0 };
        },
      },
    ],
    toDOM(node) {
      return [
        "div",
        {
          class: blockRowClassName(node),
          "data-block-id": node.attrs.id || "",
          "data-indent": String(normalizeIndent(node.attrs.indent)),
        },
        [
          "div",
          { class: "block-content-wrap" },
          [
            "div",
            { class: "pm-list-item pm-bullet-item" },
            ["div", { class: "pm-block-text" }, 0],
          ],
        ],
      ];
    },
  },

  numbered: {
    group: "block",
    content: "inline*",
    defining: true,
    attrs: {
      id: { default: "" },
      indent: { default: 0 },
      width: { default: "standard" },
    },
    parseDOM: [
      {
        tag: "div.block-type-numbered",
        getAttrs: (el) => {
          const dom = el as HTMLElement;
          return {
            id: dom.getAttribute("data-block-id") || "",
            indent: normalizeIndent(dom.getAttribute("data-indent")),
          };
        },
      },
      {
        tag: "ol > li",
        getAttrs: () => ({ indent: 0 }),
      },
    ],
    toDOM(node) {
      return [
        "div",
        {
          class: blockRowClassName(node),
          "data-block-id": node.attrs.id || "",
          "data-indent": String(normalizeIndent(node.attrs.indent)),
        },
        [
          "div",
          { class: "block-content-wrap" },
          [
            "div",
            { class: "pm-list-item pm-numbered-item" },
            ["div", { class: "pm-block-text" }, 0],
          ],
        ],
      ];
    },
  },

  todo: {
    group: "block",
    content: "inline*",
    defining: true,
    attrs: {
      id: { default: "" },
      checked: { default: false },
      priority: { default: "medium" },
      dueDate: { default: null },
      indent: { default: 0 },
      width: { default: "standard" },
    },
    parseDOM: [
      {
        tag: "div.block-type-todo",
        getAttrs: (el) => {
          const dom = el as HTMLElement;
          return {
            id: dom.getAttribute("data-block-id") || "",
            checked: dom.getAttribute("data-checked") === "true",
            indent: normalizeIndent(dom.getAttribute("data-indent")),
          };
        },
      },
      {
        tag: "li",
        priority: 60,
        getAttrs: (el) => {
          const dom = el as HTMLElement;
          const cb = dom.querySelector('input[type="checkbox"]') as HTMLInputElement | null;
          if (!cb) return false;
          return { checked: cb.checked, indent: 0 };
        },
      },
    ],
    toDOM(node) {
      return [
        "div",
        {
          class: blockRowClassName(node),
          "data-block-id": node.attrs.id || "",
          "data-checked": node.attrs.checked ? "true" : "false",
          "data-indent": String(normalizeIndent(node.attrs.indent)),
        },
        [
          "div",
          { class: "block-content-wrap" },
          [
            "div",
            { class: "block-todo-wrap" },
            [
              "div",
              { class: `pm-block-text ${node.attrs.checked ? "todo-done" : ""}` },
              0,
            ],
          ],
        ],
      ];
    },
  },

  quote: {
    group: "block",
    content: "inline*",
    defining: true,
    attrs: {
      id: { default: "" },
      indent: { default: 0 },
      width: { default: "standard" },
    },
    parseDOM: [
      { tag: "blockquote" },
      { tag: "div.block-type-quote" },
    ],
    toDOM(node) {
      return [
        "div",
        {
          class: blockRowClassName(node),
          "data-block-id": node.attrs.id || "",
          "data-indent": String(normalizeIndent(node.attrs.indent)),
        },
        [
          "div",
          { class: "block-content-wrap" },
          ["div", { class: "block-quote" }, ["div", { class: "pm-block-text" }, 0]],
        ],
      ];
    },
  },

  callout: {
    group: "block",
    content: "inline*",
    defining: true,
    attrs: {
      id: { default: "" },
      tone: { default: "info" },
      indent: { default: 0 },
      width: { default: "standard" },
    },
    parseDOM: [
      {
        tag: "div.block-type-callout",
        getAttrs: (el) => {
          const dom = el as HTMLElement;
          return { tone: normalizeCalloutTone(dom.getAttribute("data-tone")) };
        },
      },
    ],
    toDOM(node) {
      const tone = normalizeCalloutTone(node.attrs.tone);
      return [
        "div",
        {
          class: blockRowClassName(node),
          "data-block-id": node.attrs.id || "",
          "data-tone": tone,
          "data-indent": String(normalizeIndent(node.attrs.indent)),
        },
        [
          "div",
          { class: "block-content-wrap" },
          ["div", { class: `block-callout ${tone}` }, ["div", { class: "pm-block-text" }, 0]],
        ],
      ];
    },
  },

  toggle: {
    group: "block",
    content: "toggle_summary toggle_details",
    defining: true,
    attrs: {
      id: { default: "" },
      collapsed: { default: false },
      indent: { default: 0 },
      width: { default: "standard" },
    },
    parseDOM: [
      {
        tag: "div.block-type-toggle",
        getAttrs: (el) => {
          const dom = el as HTMLElement;
          return { collapsed: dom.getAttribute("data-collapsed") === "true" };
        },
      },
    ],
    toDOM(node) {
      return [
        "div",
        {
          class: `${blockRowClassName(node)}${node.attrs.collapsed ? " is-collapsed" : ""}`,
          "data-block-id": node.attrs.id || "",
          "data-collapsed": node.attrs.collapsed ? "true" : "false",
          "data-indent": String(normalizeIndent(node.attrs.indent)),
        },
        [
          "div",
          { class: "block-content-wrap" },
          ["div", { class: "block-toggle-card" }, 0],
        ],
      ];
    },
  },

  toggle_summary: {
    content: "inline*",
    defining: true,
    parseDOM: [{ tag: "div.pm-toggle-summary" }],
    toDOM() {
      return ["div", { class: "pm-toggle-summary pm-block-text" }, 0];
    },
  },

  toggle_details: {
    content: "inline*",
    defining: true,
    parseDOM: [{ tag: "div.pm-toggle-details" }],
    toDOM() {
      return ["div", { class: "pm-toggle-details pm-block-text" }, 0];
    },
  },

  group: {
    group: "block",
    content: "inline*",
    defining: true,
    attrs: {
      id: { default: "" },
      label: { default: "" },
      indent: { default: 0 },
      width: { default: "standard" },
    },
    parseDOM: [
      {
        tag: "div.block-type-group",
        getAttrs: (el) => ({ label: (el as HTMLElement).getAttribute("data-label") || "" }),
      },
    ],
    toDOM(node) {
      return [
        "div",
        {
          class: blockRowClassName(node),
          "data-block-id": node.attrs.id || "",
          "data-label": String(node.attrs.label || ""),
          "data-indent": String(normalizeIndent(node.attrs.indent)),
        },
        [
          "div",
          { class: "block-content-wrap" },
          ["div", { class: "block-group-box" }, ["div", { class: "pm-block-text" }, 0]],
        ],
      ];
    },
  },

  code_block: {
    group: "block",
    content: "text*",
    marks: "",
    code: true,
    defining: true,
    attrs: {
      id: { default: "" },
      language: { default: "plaintext" },
      indent: { default: 0 },
      width: { default: "standard" },
    },
    parseDOM: [
      {
        tag: "pre",
        preserveWhitespace: "full",
        getAttrs: (el) => {
          const dom = el as HTMLElement;
          const codeEl = dom.querySelector("code");
          const cls = codeEl?.className || dom.className || "";
          const m = cls.match(/language-([a-zA-Z0-9_+-]+)/);
          return { language: m ? m[1].toLowerCase() : "plaintext" };
        },
      },
    ],
    toDOM(node) {
      const lang = String(node.attrs.language || "plaintext");
      return [
        "div",
        {
          class: blockRowClassName(node),
          "data-block-id": node.attrs.id || "",
          "data-language": lang,
          "data-indent": String(normalizeIndent(node.attrs.indent)),
        },
        [
          "div",
          { class: "block-content-wrap" },
          ["pre", { class: "block-code-card" }, ["code", { class: `language-${lang}` }, 0]],
        ],
      ];
    },
  },

  table: {
    group: "block",
    atom: true,
    selectable: true,
    attrs: {
      id: { default: "" },
      headers: { default: ["Column 1", "Column 2"] },
      alignments: { default: ["left", "left"] },
      rows: { default: [["", ""]] },
      colWidths: { default: [] },
      fitMode: { default: "auto" },
      indent: { default: 0 },
      width: { default: "standard" },
    },
    parseDOM: [
      {
        tag: "div.block-type-table",
        getAttrs: (el) => {
          const dom = el as HTMLElement;
          return {
            id: dom.getAttribute("data-block-id") || "",
            indent: normalizeIndent(dom.getAttribute("data-indent")),
          };
        },
      },
    ],
    toDOM(node) {
      return [
        "div",
        {
          class: blockRowClassName(node),
          "data-block-id": node.attrs.id || "",
          "data-indent": String(normalizeIndent(node.attrs.indent)),
        },
        ["div", { class: "block-content-wrap" }],
      ];
    },
  },

  divider: {
    group: "block",
    atom: true,
    selectable: true,
    attrs: {
      id: { default: "" },
      indent: { default: 0 },
      width: { default: "standard" },
    },
    parseDOM: [{ tag: "hr" }, { tag: "div.block-type-divider" }],
    toDOM(node) {
      return [
        "div",
        {
          class: blockRowClassName(node),
          "data-block-id": node.attrs.id || "",
          "data-indent": String(normalizeIndent(node.attrs.indent)),
        },
        ["div", { class: "block-content-wrap" }, ["hr", { class: "block-divider" }]],
      ];
    },
  },

  image: {
    group: "block",
    atom: true,
    selectable: true,
    attrs: {
      id: { default: "" },
      mediaId: { default: "" },
      caption: { default: "" },
      refObjectId: { default: "" },
      refObjectTitle: { default: "" },
      indent: { default: 0 },
      width: { default: "standard" },
    },
    parseDOM: [
      {
        tag: "div.block-type-image[data-media-id]",
        getAttrs: (el) => {
          const dom = el as HTMLElement;
          return {
            mediaId: dom.getAttribute("data-media-id") || "",
            caption: dom.getAttribute("data-caption") || "",
            refObjectId: dom.getAttribute("data-ref-object-id") || "",
            refObjectTitle: dom.getAttribute("data-ref-object-title") || "",
          };
        },
      },
    ],
    toDOM(node) {
      return [
        "div",
        {
          class: blockRowClassName(node),
          "data-block-id": node.attrs.id || "",
          "data-media-id": String(node.attrs.mediaId || ""),
          "data-caption": String(node.attrs.caption || ""),
          "data-ref-object-id": String(node.attrs.refObjectId || ""),
          "data-ref-object-title": String(node.attrs.refObjectTitle || ""),
          "data-indent": String(normalizeIndent(node.attrs.indent)),
        },
        ["div", { class: "block-content-wrap" }],
      ];
    },
  },

  attachment: {
    group: "block",
    atom: true,
    selectable: true,
    attrs: {
      id: { default: "" },
      assetId: { default: "" },
      caption: { default: "" },
      refObjectId: { default: "" },
      refObjectTitle: { default: "" },
      indent: { default: 0 },
      width: { default: "standard" },
    },
    parseDOM: [
      {
        tag: "div.block-type-attachment[data-asset-id]",
        getAttrs: (el) => {
          const dom = el as HTMLElement;
          return {
            assetId: dom.getAttribute("data-asset-id") || "",
            caption: dom.getAttribute("data-caption") || "",
            refObjectId: dom.getAttribute("data-ref-object-id") || "",
            refObjectTitle: dom.getAttribute("data-ref-object-title") || "",
          };
        },
      },
    ],
    toDOM(node) {
      return [
        "div",
        {
          class: blockRowClassName(node),
          "data-block-id": node.attrs.id || "",
          "data-asset-id": String(node.attrs.assetId || ""),
          "data-caption": String(node.attrs.caption || ""),
          "data-ref-object-id": String(node.attrs.refObjectId || ""),
          "data-ref-object-title": String(node.attrs.refObjectTitle || ""),
          "data-indent": String(normalizeIndent(node.attrs.indent)),
        },
        ["div", { class: "block-content-wrap" }],
      ];
    },
  },

  object_ref: {
    group: "block",
    atom: true,
    selectable: true,
    attrs: {
      id: { default: "" },
      refObjectId: { default: "" },
      display: { default: "wide_card" },
      indent: { default: 0 },
      width: { default: "standard" },
    },
    parseDOM: [
      {
        tag: "div.block-type-object_ref[data-ref-object-id]",
        getAttrs: (el) => {
          const dom = el as HTMLElement;
          return {
            refObjectId: dom.getAttribute("data-ref-object-id") || "",
            display: normalizeEmbedDisplay(dom.getAttribute("data-display")),
          };
        },
      },
    ],
    toDOM(node) {
      return [
        "div",
        {
          class: blockRowClassName(node),
          "data-block-id": node.attrs.id || "",
          "data-ref-object-id": String(node.attrs.refObjectId || ""),
          "data-display": normalizeEmbedDisplay(node.attrs.display),
          "data-indent": String(normalizeIndent(node.attrs.indent)),
        },
        ["div", { class: "block-content-wrap" }],
      ];
    },
  },

  text: {
    group: "inline",
  },

  hard_break: {
    inline: true,
    group: "inline",
    selectable: false,
    parseDOM: [{ tag: "br" }],
    toDOM() {
      return ["br"];
    },
  },

  mention: {
    inline: true,
    group: "inline",
    atom: true,
    selectable: true,
    attrs: {
      objectId: { default: "" },
      label: { default: "" },
    },
    parseDOM: [
      {
        tag: "span[data-mention-id]",
        getAttrs: (el) => {
          const dom = el as HTMLElement;
          return {
            objectId: dom.getAttribute("data-mention-id") || "",
            label: dom.getAttribute("data-mention-label") || dom.textContent || "",
          };
        },
      },
    ],
    toDOM(node) {
      return [
        "span",
        {
          class: "inline-mention",
          "data-mention-id": String(node.attrs.objectId || ""),
          "data-mention-label": String(node.attrs.label || ""),
        },
        String(node.attrs.label || ""),
      ];
    },
  },

  tag: {
    inline: true,
    group: "inline",
    atom: true,
    selectable: true,
    attrs: {
      tagId: { default: "" },
      name: { default: "" },
    },
    parseDOM: [
      {
        tag: "span[data-tag-name]",
        getAttrs: (el) => {
          const dom = el as HTMLElement;
          const tagId = dom.getAttribute("data-tag-id") || "";
          const name = (dom.getAttribute("data-tag-name") || dom.textContent || "").replace(/^#/, "");
          return name ? { tagId, name } : false;
        },
      },
    ],
    toDOM(node) {
      const tagId = String(node.attrs.tagId || "");
      const name = String(node.attrs.name || "");
      const domAttrs: Record<string, string> = {
        class: "inline-tag-chip",
        "data-tag-name": name,
      };
      if (tagId) {
        domAttrs["data-tag-id"] = tagId;
      }
      return ["span", domAttrs, `#${name}`];
    },
  },
};

const marks: Record<string, MarkSpec> = {
  bold: {
    parseDOM: [
      { tag: "strong" },
      {
        tag: "b",
        getAttrs: (el) => ((el as HTMLElement).style.fontWeight !== "normal" ? null : false),
      },
      {
        style: "font-weight=400",
        clearMark: (m) => m.type.name === "bold",
      },
      {
        style: "font-weight",
        getAttrs: (val) => (/^(bold(er)?|[5-9]\d{2,})$/.test(String(val)) ? null : false),
      },
    ],
    toDOM() {
      return ["strong", 0];
    },
  },

  italic: {
    parseDOM: [
      { tag: "i" },
      { tag: "em" },
      { style: "font-style=italic" },
      { style: "font-style=normal", clearMark: (m) => m.type.name === "italic" },
    ],
    toDOM() {
      return ["em", 0];
    },
  },

  underline: {
    parseDOM: [
      { tag: "u" },
      {
        style: "text-decoration",
        getAttrs: (val) => (String(val).includes("underline") ? null : false),
      },
    ],
    toDOM() {
      return ["u", 0];
    },
  },

  strike: {
    parseDOM: [
      { tag: "del" },
      { tag: "s" },
      { tag: "strike" },
      {
        style: "text-decoration",
        getAttrs: (val) => (String(val).includes("line-through") ? null : false),
      },
    ],
    toDOM() {
      return ["del", 0];
    },
  },

  highlight: {
    parseDOM: [{ tag: "mark" }],
    toDOM() {
      return ["mark", { class: "inline-highlight" }, 0];
    },
  },

  code: {
    excludes: "_",
    code: true,
    parseDOM: [
      {
        tag: "code",
        getAttrs: (el) => ((el as HTMLElement).parentElement?.tagName === "PRE" ? false : null),
      },
    ],
    toDOM() {
      return ["code", { class: "inline-code-span" }, 0];
    },
  },

  link: {
    inclusive: false,
    attrs: {
      href: { default: "" },
    },
    parseDOM: [
      {
        tag: "a[href]",
        getAttrs: (el) => {
          const href = sanitizeLinkHref((el as HTMLElement).getAttribute("href") || "");
          return href ? { href } : false;
        },
      },
    ],
    toDOM(mark) {
      const safeHref = sanitizeLinkHref(String(mark.attrs.href || "")) || "#";
      return [
        "a",
        {
          class: "inline-url-link",
          href: safeHref,
          rel: "noopener noreferrer",
        },
        0,
      ];
    },
  },
};

export const gapacitiesSchema = new Schema({ nodes, marks });
