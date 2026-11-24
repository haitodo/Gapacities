export interface ViewportRect {
  left: number;
  top: number;
  right: number;
  bottom: number;
}

export interface ToolbarSize {
  width: number;
  height: number;
}

export interface ToolbarPositionResult {
  visible: boolean;
  left: number;
  top: number;
  placement: "above" | "below";
}

export interface ToolbarPositionOptions {
  /** Gap in px between the selected text and the floating toolbar (Capacities ~8px). */
  gap?: number;
  /** Minimum margin in px inside the scroll/pane container. */
  paneMargin?: number;
  /** Minimum margin in px inside the browser viewport. */
  viewportMargin?: number;
}

const MIRROR_STYLE_PROPS = [
  "direction",
  "fontFamily",
  "fontSize",
  "fontStyle",
  "fontVariant",
  "fontWeight",
  "fontStretch",
  "fontKerning",
  "fontFeatureSettings",
  "lineHeight",
  "letterSpacing",
  "wordSpacing",
  "tabSize",
  "textAlign",
  "textIndent",
  "textTransform",
  "textRendering",
  "paddingTop",
  "paddingRight",
  "paddingBottom",
  "paddingLeft",
  "wordBreak",
  "overflowWrap",
  "hyphens",
] as const;

let sharedMirrorEl: HTMLDivElement | null = null;
let lastStyledTextarea: WeakRef<HTMLTextAreaElement> | null = null;
let lastStyledClassName = "";
let lastStyledWidth = -1;
let lastBorderLeft = 0;
let lastBorderTop = 0;

function getTextareaMirror(): HTMLDivElement {
  if (sharedMirrorEl && sharedMirrorEl.isConnected) {
    return sharedMirrorEl;
  }
  const el = document.createElement("div");
  el.setAttribute("aria-hidden", "true");
  el.dataset.selectionMirror = "true";
  el.style.position = "fixed";
  el.style.top = "0px";
  el.style.left = "-99999px";
  el.style.visibility = "hidden";
  el.style.pointerEvents = "none";
  el.style.zIndex = "-1";
  el.style.boxSizing = "border-box";
  el.style.borderWidth = "0px";
  el.style.margin = "0px";
  el.style.overflow = "hidden";
  document.body.appendChild(el);
  sharedMirrorEl = el;
  return el;
}

/**
 * Finds the nearest vertically scrollable ancestor container (e.g. `.view-scroll`)
 * so the floating selection toolbar respects the editor's visible clip bounds and topbar.
 */
export function findScrollContainer(el: HTMLElement | null): HTMLElement | null {
  let cur = el?.parentElement ?? null;
  while (cur && cur !== document.body && cur !== document.documentElement) {
    const style = window.getComputedStyle(cur);
    const overflowY = style.overflowY;
    if (overflowY === "auto" || overflowY === "scroll" || overflowY === "overlay") {
      return cur;
    }
    cur = cur.parentElement;
  }
  return null;
}

/**
 * Measures the exact viewport client rects for each visual line of the selected range
 * `[start, end]` inside an `<textarea>` using a CSS-matched hidden mirror div + DOM Range.
 */
export function measureTextareaSelectionRects(
  textarea: HTMLTextAreaElement,
  start: number,
  end: number,
): ViewportRect[] {
  const value = textarea.value;
  const clampedStart = Math.max(0, Math.min(start, value.length));
  const clampedEnd = Math.max(clampedStart, Math.min(end, value.length));
  if (clampedEnd <= clampedStart) return [];

  const taRect = textarea.getBoundingClientRect();
  if (taRect.width <= 0 || taRect.height <= 0) return [];

  const mirror = getTextareaMirror();
  const innerWidth = textarea.clientWidth > 0 ? textarea.clientWidth : taRect.width;
  const sameStyledTarget =
    lastStyledTextarea?.deref() === textarea &&
    lastStyledClassName === textarea.className &&
    lastStyledWidth === innerWidth;

  if (!sameStyledTarget) {
    const computed = window.getComputedStyle(textarea);
    for (const prop of MIRROR_STYLE_PROPS) {
      mirror.style[prop] = computed[prop];
    }
    mirror.style.width = `${innerWidth}px`;
    mirror.style.whiteSpace = textarea.wrap === "off" ? "pre" : "pre-wrap";
    if (!mirror.style.overflowWrap) {
      mirror.style.overflowWrap = "break-word";
    }
    lastBorderLeft = parseFloat(computed.borderLeftWidth) || 0;
    lastBorderTop = parseFloat(computed.borderTopWidth) || 0;
    lastStyledTextarea = new WeakRef(textarea);
    lastStyledClassName = textarea.className;
    lastStyledWidth = innerWidth;
  }

  // Single text node ensures exact kerning, ligatures, and CJK/ASCII line wrapping.
  mirror.textContent = value;
  const textNode = mirror.firstChild;
  if (!textNode) return [];

  const range = document.createRange();
  range.setStart(textNode, clampedStart);
  range.setEnd(textNode, clampedEnd);

  const mirrorRect = mirror.getBoundingClientRect();
  const rawRects = Array.from(range.getClientRects());
  const fallbackRect = range.getBoundingClientRect();

  // Clear mirror content right after measuring to keep the DOM lightweight.
  mirror.textContent = "";

  const borderLeft = lastBorderLeft;
  const borderTop = lastBorderTop;
  const offsetX = taRect.left + borderLeft - textarea.scrollLeft - mirrorRect.left;
  const offsetY = taRect.top + borderTop - textarea.scrollTop - mirrorRect.top;

  const nonZeroWidth = rawRects.filter((r) => r.width > 0 && r.height > 0);
  const usable =
    nonZeroWidth.length > 0
      ? nonZeroWidth
      : rawRects.filter((r) => r.height > 0).length > 0
        ? rawRects.filter((r) => r.height > 0)
        : fallbackRect.height > 0
          ? [fallbackRect]
          : [];

  if (usable.length === 0) {
    return [
      {
        left: taRect.left,
        top: taRect.top,
        right: taRect.right,
        bottom: taRect.bottom,
      },
    ];
  }

  return usable
    .map((r) => ({
      left: r.left + offsetX,
      top: r.top + offsetY,
      right: r.right + offsetX,
      bottom: r.bottom + offsetY,
    }))
    .sort((a, b) => a.top - b.top || a.left - b.left);
}

/**
 * Measures the exact viewport client rects for the current native DOM text selection
 * inside a ProseMirror WYSIWYG editor, falling back cleanly to ProseMirror `coordsAtPos`.
 */
export function measureDomSelectionRects(
  editorRoot: HTMLElement | null,
  fallbackCoords?: { from: { left: number; right: number; top: number; bottom: number }; to: { left: number; right: number; top: number; bottom: number } } | null,
): ViewportRect[] {
  if (typeof window !== "undefined") {
    const sel = window.getSelection();
    if (sel && sel.rangeCount > 0 && !sel.isCollapsed) {
      const range = sel.getRangeAt(0);
      if (!editorRoot || editorRoot.contains(range.commonAncestorContainer)) {
        const rawRects = Array.from(range.getClientRects()).filter((r) => r.width > 0 && r.height > 0);
        if (rawRects.length > 0) {
          return rawRects
            .map((r) => ({
              left: r.left,
              top: r.top,
              right: r.right,
              bottom: r.bottom,
            }))
            .sort((a, b) => a.top - b.top || a.left - b.left);
        }
        const bounding = range.getBoundingClientRect();
        if (bounding.width > 0 && bounding.height > 0) {
          return [
            {
              left: bounding.left,
              top: bounding.top,
              right: bounding.right,
              bottom: bounding.bottom,
            },
          ];
        }
      }
    }
  }

  if (fallbackCoords) {
    const { from, to } = fallbackCoords;
    return [
      {
        left: Math.min(from.left, to.left),
        top: Math.min(from.top, to.top),
        right: Math.max(from.right, to.right),
        bottom: Math.max(from.bottom, to.bottom),
      },
    ];
  }

  return [];
}

/**
 * Pure Capacities-style floating toolbar coordinate solver:
 * - Centered horizontally over the visible selection bounding box.
 * - Placed directly above line 1 of the selection (8px gap) by default.
 * - Flips below the selection when not enough space remains above the scroll container top edge.
 * - Clamped horizontally within the editor pane & browser viewport bounds.
 * - Hidden when the selection scrolls completely out of the visible scroll container.
 */
export function computeSelectionToolbarPosition(
  lineRects: readonly ViewportRect[],
  toolbar: ToolbarSize,
  containerBounds: ViewportRect,
  viewport: { width: number; height: number },
  options: ToolbarPositionOptions = {},
): ToolbarPositionResult {
  const gap = options.gap ?? 8;
  const paneMargin = options.paneMargin ?? 8;
  const viewportMargin = options.viewportMargin ?? 8;

  if (lineRects.length === 0 || toolbar.width <= 0 || toolbar.height <= 0) {
    return { visible: false, left: 0, top: 0, placement: "above" };
  }

  const clipTop = Math.max(0, containerBounds.top);
  const clipBottom = Math.min(viewport.height, containerBounds.bottom);
  const clipLeft = Math.max(0, containerBounds.left);
  const clipRight = Math.min(viewport.width, containerBounds.right);

  if (clipBottom <= clipTop || clipRight <= clipLeft) {
    return { visible: false, left: 0, top: 0, placement: "above" };
  }

  // Keep only visual lines of the selection that intersect the visible scroll viewport.
  const visibleLines = lineRects.filter((r) => r.bottom > clipTop && r.top < clipBottom);
  if (visibleLines.length === 0) {
    return { visible: false, left: 0, top: 0, placement: "above" };
  }

  let unionLeft = Infinity;
  let unionRight = -Infinity;
  let unionTop = Infinity;
  let unionBottom = -Infinity;
  for (const r of visibleLines) {
    if (r.left < unionLeft) unionLeft = r.left;
    if (r.right > unionRight) unionRight = r.right;
    if (r.top < unionTop) unionTop = r.top;
    if (r.bottom > unionBottom) unionBottom = r.bottom;
  }

  // Horizontal: center over selection, clamped to editor pane & viewport edges.
  const selectionCenterX = (unionLeft + unionRight) / 2;
  const rawLeft = selectionCenterX - toolbar.width / 2;
  const minLeft = Math.max(viewportMargin, clipLeft + paneMargin);
  const maxLeft = Math.min(viewport.width - viewportMargin, clipRight - paneMargin) - toolbar.width;

  let left: number;
  if (maxLeft >= minLeft) {
    left = Math.max(minLeft, Math.min(maxLeft, rawLeft));
  } else {
    const vpMax = Math.max(viewportMargin, viewport.width - toolbar.width - viewportMargin);
    left = Math.max(viewportMargin, Math.min(vpMax, rawLeft));
  }

  // Vertical: prefer above line 1; flip below when too close to top edge of scroll pane.
  const aboveTop = unionTop - toolbar.height - gap;
  const belowTop = unionBottom + gap;
  const minTop = clipTop + 4;
  const maxTop = Math.max(minTop, clipBottom - toolbar.height - 4);

  let top: number;
  let placement: "above" | "below";

  if (aboveTop >= minTop) {
    top = Math.min(aboveTop, maxTop);
    placement = "above";
  } else if (belowTop + toolbar.height <= clipBottom - 4) {
    top = Math.max(minTop, belowTop);
    placement = "below";
  } else {
    // Fallback for giant selections spanning the full scroll viewport height.
    top = minTop;
    placement = "above";
  }

  return {
    visible: true,
    left: Math.round(left),
    top: Math.round(top),
    placement,
  };
}
