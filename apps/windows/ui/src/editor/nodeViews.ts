import type { Node as PMNode } from "prosemirror-model";
import type { EditorView, NodeView, ViewMutationRecord } from "prosemirror-view";
import type { Tag } from "../types/models";
import { getTagBadgeStyle } from "../utils/palette";
import {
  normalizeCalloutTone,
  normalizeIndent,
  normalizeWidthMode,
  type CalloutTone,
} from "./schema";

export interface PortalEntry {
  key: string;
  kind: "image" | "attachment" | "object_ref" | "table" | "mention";
  container: HTMLElement;
  node: PMNode;
  getPos: () => number | undefined;
}

export interface NodeViewContext {
  getTags: () => Tag[];
  getTranslation: (key: string) => string;
  mountPortal: (entry: PortalEntry) => void;
  updatePortal: (key: string, node: PMNode) => void;
  unmountPortal: (key: string) => void;
}

let portalSeq = 0;
function nextPortalKey(prefix: string): string {
  portalSeq += 1;
  return `${prefix}_${portalSeq}`;
}

/**
 * Updates only node-owned structural classes & data attributes on a block row DOM element,
 * NEVER clobbering Decoration-applied classes (`selected`, `menu-open`, `is-dragging-source`, `focused`, `is-empty`, `block-flash`).
 */
function syncBlockRowDom(dom: HTMLElement, node: PMNode, blockType: string): void {
  dom.setAttribute("data-block-id", String(node.attrs.id || ""));
  dom.classList.add("block-row", `block-type-${blockType}`);

  const width = normalizeWidthMode(node.attrs.width);
  dom.classList.toggle("width-wide", width === "wide");
  dom.classList.toggle("width-full", width === "full");

  const indent = normalizeIndent(node.attrs.indent);
  dom.classList.toggle("indent-1", indent === 1);
  dom.classList.toggle("indent-2", indent === 2);
  dom.classList.toggle("indent-3", indent === 3);
  dom.classList.toggle("indent-4", indent === 4);
  dom.setAttribute("data-indent", String(indent));
}

function createSvgIcon(paths: string[], size = 15, color = "currentColor"): SVGSVGElement {
  const ns = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(ns, "svg");
  svg.setAttribute("width", String(size));
  svg.setAttribute("height", String(size));
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("fill", "none");
  svg.setAttribute("stroke", color);
  svg.setAttribute("stroke-width", "2");
  svg.setAttribute("stroke-linecap", "round");
  svg.setAttribute("stroke-linejoin", "round");
  for (const d of paths) {
    const p = document.createElementNS(ns, "path");
    p.setAttribute("d", d);
    svg.appendChild(p);
  }
  return svg;
}

const ICON_PATHS = {
  info: ["M12 16v-4", "M12 8h.01", "M12 22c5.523 0 10-4.477 10-10S17.523 2 12 2 2 6.477 2 12s4.477 10 10 10z"],
  tip: [
    "M15 14c.2-1 .7-1.7 1.5-2.5 1-.9 1.5-2.2 1.5-3.5A6 6 0 0 0 6 8c0 1 .2 2.2 1.5 3.5.7.7 1.3 1.5 1.5 2.5",
    "M9 18h6",
    "M10 22h4",
  ],
  warning: [
    "m21.73 18-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3Z",
    "M12 9v4",
    "M12 17h.01",
  ],
  chevronRight: ["m9 18 6-6-6-6"],
  chevronDown: ["m6 9 6 6 6-6"],
  copy: [
    "M8 4H6a2 2 0 0 0-2 2v12a2 2 0 0 0 2 2h8a2 2 0 0 0 2-2v-2",
    "M16 4h2a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2h-6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h4Z",
  ],
  check: ["M20 6 9 17l-5-5"],
};

const CODE_LANGUAGES = [
  "plaintext",
  "rust",
  "typescript",
  "javascript",
  "sql",
  "json",
  "powershell",
  "python",
  "markdown",
  "html",
  "css",
];

class TodoNodeView implements NodeView {
  dom: HTMLElement;
  contentDOM: HTMLElement;
  private checkbox: HTMLInputElement;
  private node: PMNode;
  private view: EditorView;
  private getPos: () => number | undefined;

  constructor(node: PMNode, view: EditorView, getPos: () => number | undefined) {
    this.node = node;
    this.view = view;
    this.getPos = getPos;

    this.dom = document.createElement("div");
    const contentWrap = document.createElement("div");
    contentWrap.className = "block-content-wrap";

    const todoWrap = document.createElement("div");
    todoWrap.className = "block-todo-wrap";

    this.checkbox = document.createElement("input");
    this.checkbox.type = "checkbox";
    this.checkbox.className = "todo-checkbox";
    this.checkbox.contentEditable = "false";
    this.checkbox.checked = Boolean(node.attrs.checked);
    this.checkbox.addEventListener("change", () => {
      const pos = this.getPos();
      if (pos === undefined) return;
      this.view.dispatch(
        this.view.state.tr.setNodeMarkup(pos, undefined, {
          ...this.node.attrs,
          checked: this.checkbox.checked,
        }),
      );
    });

    this.contentDOM = document.createElement("div");
    this.contentDOM.className = `pm-block-text pm-todo-text${node.attrs.checked ? " todo-done" : ""}`;

    todoWrap.appendChild(this.checkbox);
    todoWrap.appendChild(this.contentDOM);
    contentWrap.appendChild(todoWrap);
    this.dom.appendChild(contentWrap);

    syncBlockRowDom(this.dom, node, "todo");
    this.dom.setAttribute("data-checked", node.attrs.checked ? "true" : "false");
  }

  update(node: PMNode): boolean {
    if (node.type.name !== "todo") return false;
    this.node = node;
    const checked = Boolean(node.attrs.checked);
    this.checkbox.checked = checked;
    this.contentDOM.classList.toggle("todo-done", checked);
    this.dom.setAttribute("data-checked", checked ? "true" : "false");
    syncBlockRowDom(this.dom, node, "todo");
    return true;
  }

  stopEvent(event: Event): boolean {
    return event.target === this.checkbox;
  }

  ignoreMutation(mutation: ViewMutationRecord): boolean {
    if (mutation.type === "selection") return false;
    return !this.contentDOM.contains(mutation.target) && mutation.target !== this.contentDOM;
  }
}

class CalloutNodeView implements NodeView {
  dom: HTMLElement;
  contentDOM: HTMLElement;
  private calloutBox: HTMLElement;
  private toneBtn: HTMLButtonElement;
  private node: PMNode;
  private view: EditorView;
  private getPos: () => number | undefined;

  constructor(node: PMNode, view: EditorView, getPos: () => number | undefined, ctx: NodeViewContext) {
    this.node = node;
    this.view = view;
    this.getPos = getPos;

    this.dom = document.createElement("div");
    const contentWrap = document.createElement("div");
    contentWrap.className = "block-content-wrap";

    this.calloutBox = document.createElement("div");
    this.toneBtn = document.createElement("button");
    this.toneBtn.type = "button";
    this.toneBtn.className = "icon-btn pm-callout-tone-btn";
    this.toneBtn.contentEditable = "false";
    this.toneBtn.title = ctx.getTranslation("editor.calloutSwitchTone");
    this.toneBtn.addEventListener("mousedown", (e) => e.preventDefault());
    this.toneBtn.addEventListener("click", (e) => {
      e.preventDefault();
      e.stopPropagation();
      const pos = this.getPos();
      if (pos === undefined) return;
      const tones: CalloutTone[] = ["info", "tip", "warning", "note"];
      const cur = tones.indexOf(normalizeCalloutTone(this.node.attrs.tone));
      const nextTone = tones[(cur + 1) % tones.length];
      this.view.dispatch(
        this.view.state.tr.setNodeMarkup(pos, undefined, {
          ...this.node.attrs,
          tone: nextTone,
        }),
      );
    });

    this.contentDOM = document.createElement("div");
    this.contentDOM.className = "pm-block-text pm-callout-text";

    this.calloutBox.appendChild(this.toneBtn);
    this.calloutBox.appendChild(this.contentDOM);
    contentWrap.appendChild(this.calloutBox);
    this.dom.appendChild(contentWrap);

    this.syncTone(normalizeCalloutTone(node.attrs.tone));
    syncBlockRowDom(this.dom, node, "callout");
  }

  private syncTone(tone: CalloutTone): void {
    this.calloutBox.className = `block-callout ${tone}`;
    this.dom.setAttribute("data-tone", tone);
    this.toneBtn.replaceChildren(
      tone === "warning"
        ? createSvgIcon(ICON_PATHS.warning, 15, "var(--warning)")
        : tone === "tip"
          ? createSvgIcon(ICON_PATHS.tip, 15, "var(--success)")
          : createSvgIcon(ICON_PATHS.info, 15, "var(--info)"),
    );
  }

  update(node: PMNode): boolean {
    if (node.type.name !== "callout") return false;
    this.node = node;
    this.syncTone(normalizeCalloutTone(node.attrs.tone));
    syncBlockRowDom(this.dom, node, "callout");
    return true;
  }

  stopEvent(event: Event): boolean {
    return this.toneBtn.contains(event.target as Node);
  }

  ignoreMutation(mutation: ViewMutationRecord): boolean {
    if (mutation.type === "selection") return false;
    return !this.contentDOM.contains(mutation.target) && mutation.target !== this.contentDOM;
  }
}

class ToggleNodeView implements NodeView {
  dom: HTMLElement;
  contentDOM: HTMLElement;
  private chevronBtn: HTMLButtonElement;
  private node: PMNode;
  private view: EditorView;
  private getPos: () => number | undefined;

  constructor(node: PMNode, view: EditorView, getPos: () => number | undefined) {
    this.node = node;
    this.view = view;
    this.getPos = getPos;

    this.dom = document.createElement("div");
    const contentWrap = document.createElement("div");
    contentWrap.className = "block-content-wrap";

    const card = document.createElement("div");
    card.className = "block-toggle-card pm-toggle-grid";

    this.chevronBtn = document.createElement("button");
    this.chevronBtn.type = "button";
    this.chevronBtn.className = "icon-btn pm-toggle-chevron-btn";
    this.chevronBtn.contentEditable = "false";
    this.chevronBtn.addEventListener("mousedown", (e) => e.preventDefault());
    this.chevronBtn.addEventListener("click", (e) => {
      e.preventDefault();
      e.stopPropagation();
      const pos = this.getPos();
      if (pos === undefined) return;
      this.view.dispatch(
        this.view.state.tr.setNodeMarkup(pos, undefined, {
          ...this.node.attrs,
          collapsed: !this.node.attrs.collapsed,
        }),
      );
    });

    this.contentDOM = document.createElement("div");
    this.contentDOM.className = "pm-toggle-content";

    card.appendChild(this.chevronBtn);
    card.appendChild(this.contentDOM);
    contentWrap.appendChild(card);
    this.dom.appendChild(contentWrap);

    this.syncCollapsed(Boolean(node.attrs.collapsed));
    syncBlockRowDom(this.dom, node, "toggle");
  }

  private syncCollapsed(collapsed: boolean): void {
    this.dom.classList.toggle("is-collapsed", collapsed);
    this.dom.setAttribute("data-collapsed", collapsed ? "true" : "false");
    this.chevronBtn.replaceChildren(
      createSvgIcon(collapsed ? ICON_PATHS.chevronRight : ICON_PATHS.chevronDown, 14, "currentColor"),
    );
  }

  update(node: PMNode): boolean {
    if (node.type.name !== "toggle") return false;
    this.node = node;
    this.syncCollapsed(Boolean(node.attrs.collapsed));
    syncBlockRowDom(this.dom, node, "toggle");
    return true;
  }

  stopEvent(event: Event): boolean {
    return this.chevronBtn.contains(event.target as Node);
  }

  ignoreMutation(mutation: ViewMutationRecord): boolean {
    if (mutation.type === "selection") return false;
    return !this.contentDOM.contains(mutation.target) && mutation.target !== this.contentDOM;
  }
}

class CodeNodeView implements NodeView {
  dom: HTMLElement;
  contentDOM: HTMLElement;
  private headerEl: HTMLElement;
  private langSelect: HTMLSelectElement;
  private copyBtn: HTMLButtonElement;
  private lineNumbersEl: HTMLElement;
  private lastLineCount = 0;
  private copyTimer: number | null = null;
  private node: PMNode;
  private view: EditorView;
  private getPos: () => number | undefined;
  private ctx: NodeViewContext;

  constructor(node: PMNode, view: EditorView, getPos: () => number | undefined, ctx: NodeViewContext) {
    this.node = node;
    this.view = view;
    this.getPos = getPos;
    this.ctx = ctx;

    this.dom = document.createElement("div");
    const contentWrap = document.createElement("div");
    contentWrap.className = "block-content-wrap";

    const card = document.createElement("div");
    card.className = "block-code-card";

    this.headerEl = document.createElement("div");
    this.headerEl.className = "block-code-header";
    this.headerEl.contentEditable = "false";

    this.langSelect = document.createElement("select");
    this.langSelect.className = "pm-code-lang-select";
    for (const lang of CODE_LANGUAGES) {
      const opt = document.createElement("option");
      opt.value = lang;
      opt.textContent = lang;
      this.langSelect.appendChild(opt);
    }
    this.langSelect.value = this.resolveLanguage(node.attrs.language);
    this.langSelect.addEventListener("change", () => {
      const pos = this.getPos();
      if (pos === undefined) return;
      this.view.dispatch(
        this.view.state.tr.setNodeMarkup(pos, undefined, {
          ...this.node.attrs,
          language: this.langSelect.value,
        }),
      );
    });

    this.copyBtn = document.createElement("button");
    this.copyBtn.type = "button";
    this.copyBtn.className = "btn btn-sm btn-ghost pm-code-copy-btn";
    this.renderCopyBtn(false);
    this.copyBtn.addEventListener("click", (e) => {
      e.preventDefault();
      e.stopPropagation();
      navigator.clipboard?.writeText(this.node.textContent).catch(() => {});
      this.renderCopyBtn(true);
      if (this.copyTimer !== null) window.clearTimeout(this.copyTimer);
      this.copyTimer = window.setTimeout(() => {
        this.copyTimer = null;
        this.renderCopyBtn(false);
      }, 1500);
    });

    this.headerEl.appendChild(this.langSelect);
    this.headerEl.appendChild(this.copyBtn);

    const grid = document.createElement("div");
    grid.className = "code-body-grid";

    this.lineNumbersEl = document.createElement("div");
    this.lineNumbersEl.className = "code-line-numbers";
    this.lineNumbersEl.contentEditable = "false";
    this.lineNumbersEl.setAttribute("aria-hidden", "true");

    const pre = document.createElement("pre");
    pre.className = "pm-code-pre";
    pre.spellcheck = false;

    this.contentDOM = document.createElement("code");
    this.contentDOM.className = "block-code-textarea pm-code-content";
    this.contentDOM.spellcheck = false;

    pre.appendChild(this.contentDOM);
    grid.appendChild(this.lineNumbersEl);
    grid.appendChild(pre);
    card.appendChild(this.headerEl);
    card.appendChild(grid);
    contentWrap.appendChild(card);
    this.dom.appendChild(contentWrap);

    this.syncLineNumbers(node.textContent);
    syncBlockRowDom(this.dom, node, "code");
  }

  private resolveLanguage(raw: unknown): string {
    const str = typeof raw === "string" && raw ? raw.toLowerCase() : "plaintext";
    if (!CODE_LANGUAGES.includes(str)) {
      const opt = document.createElement("option");
      opt.value = str;
      opt.textContent = str;
      this.langSelect.appendChild(opt);
    }
    return str;
  }

  private renderCopyBtn(copied: boolean): void {
    const label = document.createElement("span");
    label.textContent = copied ? this.ctx.getTranslation("common.copied") : this.ctx.getTranslation("common.copy");
    this.copyBtn.replaceChildren(
      createSvgIcon(copied ? ICON_PATHS.check : ICON_PATHS.copy, 12, "currentColor"),
      label,
    );
  }

  private syncLineNumbers(text: string): void {
    const count = Math.max(1, text.split("\n").length);
    if (count === this.lastLineCount) return;
    this.lastLineCount = count;
    const frag = document.createDocumentFragment();
    for (let i = 1; i <= count; i++) {
      const div = document.createElement("div");
      div.textContent = String(i);
      frag.appendChild(div);
    }
    this.lineNumbersEl.replaceChildren(frag);
  }

  update(node: PMNode): boolean {
    if (node.type.name !== "code_block") return false;
    this.node = node;
    const lang = this.resolveLanguage(node.attrs.language);
    if (this.langSelect.value !== lang) this.langSelect.value = lang;
    this.syncLineNumbers(node.textContent);
    syncBlockRowDom(this.dom, node, "code");
    return true;
  }

  stopEvent(event: Event): boolean {
    return this.headerEl.contains(event.target as Node);
  }

  ignoreMutation(mutation: ViewMutationRecord): boolean {
    if (mutation.type === "selection") return false;
    return !this.contentDOM.contains(mutation.target) && mutation.target !== this.contentDOM;
  }

  destroy(): void {
    if (this.copyTimer !== null) {
      window.clearTimeout(this.copyTimer);
      this.copyTimer = null;
    }
  }
}

class GroupNodeView implements NodeView {
  dom: HTMLElement;
  contentDOM: HTMLElement;
  private labelEl: HTMLElement;
  private ctx: NodeViewContext;

  constructor(node: PMNode, ctx: NodeViewContext) {
    this.ctx = ctx;
    this.dom = document.createElement("div");
    const contentWrap = document.createElement("div");
    contentWrap.className = "block-content-wrap";

    const box = document.createElement("div");
    box.className = "block-group-box";

    this.labelEl = document.createElement("div");
    this.labelEl.className = "pm-group-label";
    this.labelEl.contentEditable = "false";
    this.labelEl.textContent = String(node.attrs.label || "") || ctx.getTranslation("editor.blockGroupDefault");

    this.contentDOM = document.createElement("div");
    this.contentDOM.className = "pm-block-text";

    box.appendChild(this.labelEl);
    box.appendChild(this.contentDOM);
    contentWrap.appendChild(box);
    this.dom.appendChild(contentWrap);

    syncBlockRowDom(this.dom, node, "group");
  }

  update(node: PMNode): boolean {
    if (node.type.name !== "group") return false;
    this.labelEl.textContent =
      String(node.attrs.label || "") || this.ctx.getTranslation("editor.blockGroupDefault");
    syncBlockRowDom(this.dom, node, "group");
    return true;
  }

  ignoreMutation(mutation: ViewMutationRecord): boolean {
    if (mutation.type === "selection") return false;
    return !this.contentDOM.contains(mutation.target) && mutation.target !== this.contentDOM;
  }
}

class TagNodeView implements NodeView {
  dom: HTMLElement;
  private ctx: NodeViewContext;

  constructor(node: PMNode, ctx: NodeViewContext) {
    this.ctx = ctx;
    this.dom = document.createElement("span");
    this.dom.className = "inline-tag-chip";
    this.dom.contentEditable = "false";
    this.applyNode(node);
  }

  private applyNode(node: PMNode): void {
    const tagId = String(node.attrs.tagId || "");
    const rawName = String(node.attrs.name || "").replace(/^#/, "");
    const tags = this.ctx.getTags();
    const matched = tagId
      ? tags.find((t) => t.id === tagId) || tags.find((t) => t.name.toLowerCase() === rawName.toLowerCase())
      : tags.find((t) => t.name.toLowerCase() === rawName.toLowerCase());
    const displayName = matched ? matched.name : rawName;
    if (tagId) {
      this.dom.setAttribute("data-tag-id", tagId);
    } else {
      this.dom.removeAttribute("data-tag-id");
    }
    this.dom.setAttribute("data-tag-name", displayName);
    this.dom.textContent = `#${displayName}`;
    if (matched) {
      const style = getTagBadgeStyle(matched.color);
      this.dom.style.background = String(style.background || "");
      this.dom.style.color = String(style.color || "");
      this.dom.style.borderColor = String(style.borderColor || "");
    } else {
      this.dom.style.background = "";
      this.dom.style.color = "";
      this.dom.style.borderColor = "";
    }
  }

  update(node: PMNode): boolean {
    if (node.type.name !== "tag") return false;
    this.applyNode(node);
    return true;
  }

  ignoreMutation(): boolean {
    return true;
  }
}

class ReactPortalBlockNodeView implements NodeView {
  dom: HTMLElement;
  private portalTarget: HTMLElement;
  private portalKey: string;
  private kind: "image" | "attachment" | "object_ref" | "table";
  private ctx: NodeViewContext;

  constructor(
    kind: "image" | "attachment" | "object_ref" | "table",
    node: PMNode,
    getPos: () => number | undefined,
    ctx: NodeViewContext,
  ) {
    this.kind = kind;
    this.ctx = ctx;
    this.portalKey = nextPortalKey(kind);

    this.dom = document.createElement("div");
    this.dom.contentEditable = "false";
    this.portalTarget = document.createElement("div");
    this.portalTarget.className = "block-content-wrap";
    this.dom.appendChild(this.portalTarget);

    syncBlockRowDom(this.dom, node, kind);
    this.ctx.mountPortal({
      key: this.portalKey,
      kind,
      container: this.portalTarget,
      node,
      getPos,
    });
  }

  update(node: PMNode): boolean {
    if (node.type.name !== this.kind) return false;
    syncBlockRowDom(this.dom, node, this.kind);
    this.ctx.updatePortal(this.portalKey, node);
    return true;
  }

  stopEvent(event: Event): boolean {
    const target = event.target as HTMLElement | null;
    if (!target) return false;
    if (this.kind === "table" && target.closest(".table-block-card")) {
      return true;
    }
    if (
      target.tagName === "INPUT" ||
      target.tagName === "TEXTAREA" ||
      target.tagName === "BUTTON" ||
      target.tagName === "SELECT" ||
      Boolean(target.closest("button, a, input, textarea, select"))
    ) {
      return true;
    }
    return false;
  }

  ignoreMutation(): boolean {
    return true;
  }

  destroy(): void {
    this.ctx.unmountPortal(this.portalKey);
  }
}

class ReactPortalMentionNodeView implements NodeView {
  dom: HTMLElement;
  private portalKey: string;
  private ctx: NodeViewContext;

  constructor(node: PMNode, getPos: () => number | undefined, ctx: NodeViewContext) {
    this.ctx = ctx;
    this.portalKey = nextPortalKey("mention");

    this.dom = document.createElement("span");
    this.dom.className = "pm-mention-host";
    this.dom.contentEditable = "false";
    this.dom.setAttribute("data-mention-id", String(node.attrs.objectId || ""));
    this.dom.setAttribute("data-mention-label", String(node.attrs.label || ""));

    this.ctx.mountPortal({
      key: this.portalKey,
      kind: "mention",
      container: this.dom,
      node,
      getPos,
    });
  }

  update(node: PMNode): boolean {
    if (node.type.name !== "mention") return false;
    this.dom.setAttribute("data-mention-id", String(node.attrs.objectId || ""));
    this.dom.setAttribute("data-mention-label", String(node.attrs.label || ""));
    this.ctx.updatePortal(this.portalKey, node);
    return true;
  }

  stopEvent(event: Event): boolean {
    return event.type === "click";
  }

  ignoreMutation(): boolean {
    return true;
  }

  destroy(): void {
    this.ctx.unmountPortal(this.portalKey);
  }
}

export function createGapacitiesNodeViews(ctx: NodeViewContext) {
  return {
    todo(node: PMNode, view: EditorView, getPos: () => number | undefined) {
      return new TodoNodeView(node, view, getPos);
    },
    callout(node: PMNode, view: EditorView, getPos: () => number | undefined) {
      return new CalloutNodeView(node, view, getPos, ctx);
    },
    toggle(node: PMNode, view: EditorView, getPos: () => number | undefined) {
      return new ToggleNodeView(node, view, getPos);
    },
    code_block(node: PMNode, view: EditorView, getPos: () => number | undefined) {
      return new CodeNodeView(node, view, getPos, ctx);
    },
    group(node: PMNode) {
      return new GroupNodeView(node, ctx);
    },
    tag(node: PMNode) {
      return new TagNodeView(node, ctx);
    },
    image(node: PMNode, _view: EditorView, getPos: () => number | undefined) {
      return new ReactPortalBlockNodeView("image", node, getPos, ctx);
    },
    attachment(node: PMNode, _view: EditorView, getPos: () => number | undefined) {
      return new ReactPortalBlockNodeView("attachment", node, getPos, ctx);
    },
    object_ref(node: PMNode, _view: EditorView, getPos: () => number | undefined) {
      return new ReactPortalBlockNodeView("object_ref", node, getPos, ctx);
    },
    table(node: PMNode, _view: EditorView, getPos: () => number | undefined) {
      return new ReactPortalBlockNodeView("table", node, getPos, ctx);
    },
    mention(node: PMNode, _view: EditorView, getPos: () => number | undefined) {
      return new ReactPortalMentionNodeView(node, getPos, ctx);
    },
  };
}
