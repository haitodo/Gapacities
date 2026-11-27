/** Shared inline markup detection aligned 1-to-1 with RichInlineText tokenizer (supports nested bold/italic!). */
export const RICH_INLINE_TOKEN_RE =
  /(@\[\[([^|\]]+)\|([^\]]+)\]\]|https?:\/\/[^\s<>"'`]+|`[^`]+`|\*\*\*(?:(?!\*\*\*)[^\n])+\*\*\*|\*\*(?:(?!\*\*)[^\n])+\*\*|~~(?:(?!~~)[^\n])+~~|\*(?:(?!\*)[^\n])+\*|(?:^|(?<=[\s。、！？（）()\[\]「」『』【】〈〉《》]))#[a-zA-Z0-9_\-\u3040-\u30ff\u3400-\u9fff]+)/g;

export function hasRichMarkup(text: string): boolean {
  if (!text) return false;
  return (
    text.includes("@[[") ||
    /https?:\/\/[^\s<>"'`]+/.test(text) ||
    /\*\*\*(?:(?!\*\*\*)[^\n])+\*\*\*/.test(text) ||
    /\*\*(?:(?!\*\*)[^\n])+\*\*/.test(text) ||
    /\*(?:(?!\*)[^\n])+\*/.test(text) ||
    /`[^`]+`/.test(text) ||
    /~~(?:(?!~~)[^\n])+~~/.test(text) ||
    /(?:^|[\s。、！？（）()\[\]「」『』【】〈〉《》])#[a-zA-Z0-9_\-\u3040-\u30ff\u3400-\u9fff]+/.test(text)
  );
}

export type InlineFormat = "bold" | "italic" | "strike" | "code";

export interface ActiveInlineFormats {
  bold: boolean;
  italic: boolean;
  strike: boolean;
  code: boolean;
}

export interface FormatToggleResult {
  content: string;
  selectionStart: number;
  selectionEnd: number;
}

interface MatchedWrapper {
  openPos: number;
  closePos: number;
  markerLen: number;
}

const FORMAT_MARKERS: Record<InlineFormat, string> = {
  bold: "**",
  italic: "*",
  strike: "~~",
  code: "`",
};

/**
 * Scan balanced inline formatting spans across the whole content string so plain text
 * sitting between two separate spans (e.g. `*foo* bar *baz*`) is NEVER misclassified as formatted!
 */
interface ParsedSpan {
  format: InlineFormat;
  openPos: number;
  closePos: number;
  markerLen: number;
}

function scanBalancedSpans(content: string): ParsedSpan[] {
  const spans: ParsedSpan[] = [];
  const len = content.length;

  // 1. Code spans (`...`) — highest precedence, no nesting inside
  const codeRanges: Array<[number, number]> = [];
  let i = 0;
  while (i < len) {
    if (content[i] === "`") {
      const close = content.indexOf("`", i + 1);
      if (close > i + 1) {
        spans.push({ format: "code", openPos: i, closePos: close, markerLen: 1 });
        codeRanges.push([i, close + 1]);
        i = close + 1;
        continue;
      }
    }
    i += 1;
  }

  const inCode = (pos: number): boolean =>
    codeRanges.some(([s, e]) => pos >= s && pos < e);

  // 2. Strikethrough spans (~~...~~)
  i = 0;
  while (i + 1 < len) {
    if (!inCode(i) && content[i] === "~" && content[i + 1] === "~") {
      let close = content.indexOf("~~", i + 2);
      while (close !== -1 && inCode(close)) {
        close = content.indexOf("~~", close + 2);
      }
      if (close > i + 2 && !content.slice(i + 2, close).includes("\n")) {
        spans.push({ format: "strike", openPos: i, closePos: close, markerLen: 2 });
        i = close + 2;
        continue;
      }
    }
    i += 1;
  }

  // 3. Star spans (*, **, ***) using stack-based delimiter pairing (supports **hello *world*!**)
  interface StarRun {
    pos: number;
    count: number;
    remaining: number;
    canOpen: boolean;
    canClose: boolean;
  }
  const runs: StarRun[] = [];
  i = 0;
  while (i < len) {
    if (!inCode(i) && content[i] === "*") {
      const startPos = i;
      while (i < len && content[i] === "*" && !inCode(i)) i += 1;
      const count = i - startPos;
      const prevChar = startPos > 0 ? content[startPos - 1] : "";
      const nextChar = i < len ? content[i] : "";
      const canOpen = nextChar !== "" && !/\s/.test(nextChar);
      const canClose = prevChar !== "" && !/\s/.test(prevChar);
      runs.push({ pos: startPos, count, remaining: count, canOpen, canClose });
      continue;
    }
    i += 1;
  }

  const openStack: StarRun[] = [];
  for (const run of runs) {
    while (run.remaining > 0 && run.canClose) {
      // Find nearest matching opener on the same line
      let matchIdx = -1;
      for (let k = openStack.length - 1; k >= 0; k--) {
        const opener = openStack[k];
        if (opener.remaining <= 0) continue;
        if (content.slice(opener.pos + opener.count, run.pos).includes("\n")) break;
        matchIdx = k;
        break;
      }
      if (matchIdx === -1) break;
      const opener = openStack[matchIdx];
      const use = opener.remaining >= 2 && run.remaining >= 2 ? 2 : 1;
      const openPos = opener.pos + opener.remaining - use;
      const closePos = run.pos + (run.count - run.remaining);
      if (closePos > openPos + use) {
        spans.push({
          format: use === 2 ? "bold" : "italic",
          openPos,
          closePos,
          markerLen: use,
        });
      }
      opener.remaining -= use;
      run.remaining -= use;
      if (opener.remaining === 0) {
        openStack.splice(matchIdx, 1);
      }
    }
    if (run.remaining > 0 && run.canOpen) {
      openStack.push(run);
    }
  }

  return spans;
}

function findInlineWrappers(
  content: string,
  start: number,
  end: number,
): Partial<Record<InlineFormat, MatchedWrapper>> {
  const found: Partial<Record<InlineFormat, MatchedWrapper>> = {};
  if (start < 0 || end > content.length || end <= start) return found;

  const spans = scanBalancedSpans(content);
  for (const span of spans) {
    const outerStart = span.openPos;
    const outerEnd = span.closePos + span.markerLen;
    const innerStart = span.openPos + span.markerLen;
    const innerEnd = span.closePos;
    // Match when selection lies inside the span (or includes its wrapper markers)
    const coversSelection =
      (start >= outerStart && end <= outerEnd) &&
      // Selection must overlap actual inner content (not just markers)
      (start < innerEnd && end > innerStart);
    if (!coversSelection) continue;

    // Prefer tightest enclosing span for each format
    const prev = found[span.format];
    if (!prev || (span.closePos - span.openPos) < (prev.closePos - prev.openPos)) {
      found[span.format] = {
        openPos: span.openPos,
        closePos: span.closePos,
        markerLen: span.markerLen,
      };
    }
  }

  return found;
}

/** Detects which Markdown inline formats are currently active on the selection `[start, end]`. */
export function detectActiveInlineFormats(
  content: string,
  start: number,
  end: number,
): ActiveInlineFormats {
  const wrappers = findInlineWrappers(content, start, end);
  return {
    bold: Boolean(wrappers.bold),
    italic: Boolean(wrappers.italic),
    strike: Boolean(wrappers.strike),
    code: Boolean(wrappers.code),
  };
}

function remapOffsetAfterPairRemoval(pos: number, openPos: number, closePos: number, markerLen: number): number {
  if (pos <= openPos) return pos;
  if (pos <= openPos + markerLen) return openPos;
  if (pos <= closePos) return pos - markerLen;
  if (pos <= closePos + markerLen) return closePos - markerLen;
  return pos - markerLen * 2;
}

/**
 * Toggles an inline Markdown format on `[start, end]` — unwrapping cleanly if already active,
 * or wrapping if inactive — while returning the updated selection offsets so the toolbar stays open.
 */
export function toggleInlineFormat(
  content: string,
  start: number,
  end: number,
  format: InlineFormat,
): FormatToggleResult {
  const clampedStart = Math.max(0, Math.min(start, content.length));
  const clampedEnd = Math.max(clampedStart, Math.min(end, content.length));
  if (clampedEnd <= clampedStart) {
    return { content, selectionStart: clampedStart, selectionEnd: clampedEnd };
  }

  const wrappers = findInlineWrappers(content, clampedStart, clampedEnd);
  const existing = wrappers[format];
  if (existing) {
    const { openPos, closePos, markerLen } = existing;
    const nextContent =
      content.slice(0, openPos) +
      content.slice(openPos + markerLen, closePos) +
      content.slice(closePos + markerLen);
    return {
      content: nextContent,
      selectionStart: remapOffsetAfterPairRemoval(clampedStart, openPos, closePos, markerLen),
      selectionEnd: remapOffsetAfterPairRemoval(clampedEnd, openPos, closePos, markerLen),
    };
  }

  const marker = FORMAT_MARKERS[format];
  const selected = content.slice(clampedStart, clampedEnd);
  const nextContent =
    content.slice(0, clampedStart) + marker + selected + marker + content.slice(clampedEnd);
  return {
    content: nextContent,
    selectionStart: clampedStart + marker.length,
    selectionEnd: clampedEnd + marker.length,
  };
}
