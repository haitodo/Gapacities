import type { BlockType } from "../types/models";

export interface BlockRectEntry {
  id: string;
  top: number;
  bottom: number;
  left: number;
  right: number;
}

export interface BlockDropTarget {
  /** Target insertion index in the original `blocks` array (`0..blocks.length`). */
  insertIndex: number;
  /** Viewport Y coordinate for the horizontal drop indicator bar. */
  indicatorY: number;
  /** Viewport left coordinate for the drop indicator bar (aligned to content column). */
  indicatorLeft: number;
  /** Width of the drop indicator bar in px. */
  indicatorWidth: number;
  /** True when dropping here would leave the block order unchanged. */
  isNoOp: boolean;
}

export interface RectBox {
  left: number;
  top: number;
  right: number;
  bottom: number;
  width: number;
  height: number;
}

export interface SizeBox {
  width: number;
  height: number;
}

export interface MenuPosition {
  left: number;
  top: number;
  side: "left" | "right";
}

export interface BlockLike {
  id: string;
  blockType: BlockType;
  content: string;
  props: Record<string, unknown>;
}

/**
 * Checks whether moving `movingIds` to `insertIndex` in `blocks` would be a no-op
 * (i.e., produces the exact same ID order as `blocks`).
 */
export function isReorderNoOp<T extends { id: string }>(
  blocks: readonly T[],
  movingIds: ReadonlySet<string>,
  insertIndex: number,
): boolean {
  if (movingIds.size === 0 || blocks.length <= 1) return true;
  const clamped = Math.max(0, Math.min(blocks.length, insertIndex));
  const reordered = reorderBlocksByIds(blocks, movingIds, clamped);
  return reordered === blocks;
}

/**
 * Reorders one or more blocks (preserving their relative order) to `insertIndex`
 * relative to the original `blocks` array.
 * Returns the original `blocks` reference when the resulting order is unchanged.
 */
export function reorderBlocksByIds<T extends { id: string }>(
  blocks: readonly T[],
  movingIds: ReadonlySet<string>,
  insertIndex: number,
): T[] {
  if (movingIds.size === 0 || blocks.length <= 1) {
    return blocks as T[];
  }
  const clampedInsert = Math.max(0, Math.min(blocks.length, insertIndex));
  const moving: T[] = [];
  const remaining: T[] = [];
  let adjustedInsert = clampedInsert;

  for (let i = 0; i < blocks.length; i++) {
    const item = blocks[i];
    if (movingIds.has(item.id)) {
      moving.push(item);
      if (i < clampedInsert) {
        adjustedInsert -= 1;
      }
    } else {
      remaining.push(item);
    }
  }

  if (moving.length === 0 || remaining.length === 0) {
    return blocks as T[];
  }

  const next = [...remaining];
  next.splice(Math.max(0, Math.min(remaining.length, adjustedInsert)), 0, ...moving);

  let changed = false;
  for (let i = 0; i < blocks.length; i++) {
    if (blocks[i].id !== next[i].id) {
      changed = true;
      break;
    }
  }
  return changed ? next : (blocks as T[]);
}

/**
 * Given the live viewport pointer Y and the measured bounding rects of all block
 * content rows (in array order), computes the exact insertion index (`0..n`),
 * indicator geometry, and no-op flag.
 */
export function computeBlockDropTarget(
  pointerY: number,
  rects: readonly BlockRectEntry[],
  draggingIds: ReadonlySet<string>,
): BlockDropTarget | null {
  const n = rects.length;
  if (n === 0 || draggingIds.size === 0) return null;

  let insertIndex = n;
  for (let i = 0; i < n; i++) {
    const midY = (rects[i].top + rects[i].bottom) / 2;
    if (pointerY < midY) {
      insertIndex = i;
      break;
    }
  }

  let indicatorY: number;
  let refRect: BlockRectEntry;
  if (insertIndex === 0) {
    refRect = rects[0];
    indicatorY = refRect.top - 1;
  } else if (insertIndex >= n) {
    refRect = rects[n - 1];
    indicatorY = refRect.bottom + 1;
  } else {
    const prev = rects[insertIndex - 1];
    const next = rects[insertIndex];
    refRect = next;
    indicatorY = (prev.bottom + next.top) / 2;
  }

  const isNoOp = isReorderNoOp(rects, draggingIds, insertIndex);

  return {
    insertIndex,
    indicatorY: Math.round(indicatorY),
    indicatorLeft: Math.round(refRect.left),
    indicatorWidth: Math.max(40, Math.round(refRect.right - refRect.left)),
    isNoOp,
  };
}

/**
 * Positions the Capacities-style Block Context Menu anchored to the 6-dot handle:
 * - Prefers opening cleanly to the LEFT of the handle so block text stays unobstructed.
 * - Automatically flips to the RIGHT when viewport space on the left is insufficient
 *   (e.g., narrow window, collapsed sidebar, or index-card/calendar layouts).
 * - Clamps vertically inside the viewport with generous padding.
 */
export function computeBlockMenuPosition(
  anchor: RectBox,
  menu: SizeBox,
  viewport: SizeBox,
  opts?: { gap?: number; margin?: number; containerLeft?: number },
): MenuPosition {
  const gap = opts?.gap ?? 8;
  const margin = opts?.margin ?? 10;
  const minLeftBound = Math.max(margin, opts?.containerLeft ?? margin);

  const leftCandidate = anchor.left - menu.width - gap;
  const rightCandidate = anchor.right + gap;

  let left: number;
  let side: "left" | "right";

  if (leftCandidate >= minLeftBound) {
    left = leftCandidate;
    side = "left";
  } else if (rightCandidate + menu.width <= viewport.width - margin) {
    left = rightCandidate;
    side = "right";
  } else if (leftCandidate >= margin) {
    left = leftCandidate;
    side = "left";
  } else {
    left = Math.max(margin, Math.min(viewport.width - menu.width - margin, rightCandidate));
    side = "right";
  }

  const rawTop = anchor.top - 6;
  const maxTop = Math.max(margin, viewport.height - menu.height - margin);
  const top = Math.max(margin, Math.min(maxTop, rawTop));

  return {
    left: Math.round(left),
    top: Math.round(top),
    side,
  };
}

/**
 * Positions a flyout submenu next to its parent menu row:
 * - Prefers opening to the RIGHT of the parent menu (matching Capacities).
 * - Flips to the LEFT if the submenu would overflow the right edge of the viewport.
 */
export function computeSubmenuPosition(
  trigger: RectBox,
  submenu: SizeBox,
  viewport: SizeBox,
  opts?: { gap?: number; margin?: number },
): MenuPosition {
  const gap = opts?.gap ?? 6;
  const margin = opts?.margin ?? 10;

  const rightCandidate = trigger.right + gap;
  const leftCandidate = trigger.left - submenu.width - gap;

  let left: number;
  let side: "left" | "right";

  if (rightCandidate + submenu.width <= viewport.width - margin) {
    left = rightCandidate;
    side = "right";
  } else if (leftCandidate >= margin) {
    left = leftCandidate;
    side = "left";
  } else {
    left = Math.max(margin, viewport.width - submenu.width - margin);
    side = "right";
  }

  const rawTop = trigger.top - 6;
  const maxTop = Math.max(margin, viewport.height - submenu.height - margin);
  const top = Math.max(margin, Math.min(maxTop, rawTop));

  return {
    left: Math.round(left),
    top: Math.round(top),
    side,
  };
}

/**
 * Converts selected blocks into clean plain text for clipboard copy.
 */
export function serializeBlocksPlainText(blocks: readonly BlockLike[]): string {
  return blocks
    .map((b) => {
      const clean = b.content.replace(/@\[\[[^|\]]+\|([^\]]+)\]\]/g, "$1");
      if (b.blockType === "divider") return "---";
      if (b.blockType === "toggle" && typeof b.props.details === "string" && b.props.details.trim()) {
        return `${clean}\n${b.props.details}`;
      }
      return clean;
    })
    .filter((line) => line.length > 0)
    .join("\n");
}

/**
 * Converts selected blocks into clean Markdown for clipboard copy.
 */
export function serializeBlocksMarkdown(blocks: readonly BlockLike[]): string {
  let ordinal = 0;
  return blocks
    .map((b) => {
      if (b.blockType === "numbered") {
        ordinal += 1;
      } else {
        ordinal = 0;
      }
      const clean = b.content.replace(/@\[\[[^|\]]+\|([^\]]+)\]\]/g, "[[$1]]");
      const indent = "  ".repeat(Math.max(0, Number(b.props?.indent || 0)));
      switch (b.blockType) {
        case "heading1":
          return `${indent}# ${clean}`;
        case "heading2":
          return `${indent}## ${clean}`;
        case "heading3":
          return `${indent}### ${clean}`;
        case "heading4":
          return `${indent}#### ${clean}`;
        case "bullet":
          return `${indent}- ${clean}`;
        case "numbered":
          return `${indent}${ordinal}. ${clean}`;
        case "todo":
          return `${indent}- [${b.props?.checked ? "x" : " "}] ${clean}`;
        case "quote":
          return `${indent}> ${clean}`;
        case "callout":
          return `${indent}> [!NOTE] ${clean}`;
        case "code":
          return `\`\`\`${String(b.props?.language || "")}\n${b.content}\n\`\`\``;
        case "table":
          return b.content;
        case "divider":
          return "---";
        case "toggle": {
          const details =
            typeof b.props?.details === "string" && b.props.details.trim()
              ? `\n  ${b.props.details}`
              : "";
          return `${indent}- **${clean}**${details}`;
        }
        default:
          return indent ? `${indent}${clean}` : clean;
      }
    })
    .join("\n");
}

/**
 * Counts characters & words across a set of selected blocks for the bottom action bar.
 */
export function countSelectedBlockStats(blocks: readonly BlockLike[]): {
  blockCount: number;
  charCount: number;
  wordCount: number;
} {
  let charCount = 0;
  let wordCount = 0;
  for (const b of blocks) {
    const clean = b.content.replace(/@\[\[[^|\]]+\|([^\]]+)\]\]/g, "$1");
    const details =
      b.blockType === "toggle" && typeof b.props.details === "string" ? b.props.details : "";
    const combined = details ? `${clean} ${details}` : clean;
    charCount += combined.length;
    const trimmed = combined.trim();
    if (trimmed.length > 0) {
      // Count space-separated tokens + CJK ideographs/kana chunks cleanly
      const tokens = trimmed.match(/[\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff]|[^\s\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff]+/g);
      wordCount += tokens ? tokens.length : 0;
    }
  }
  return {
    blockCount: blocks.length,
    charCount,
    wordCount,
  };
}
