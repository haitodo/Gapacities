import type { ObjectType } from "../types/models";

export type SidebarDragIntentDecision = "pending" | "activate" | "cancel";

export interface SidebarDragIntentInput {
  dx: number;
  dy: number;
  elapsedMs: number;
}

export interface SidebarDragIntentConfig {
  /** Minimum press duration (ms) for hold-and-drag activation on the row body. */
  rowHoldDelayMs: number;
  /** Minimum total travel (px) after hold delay on the row body. */
  rowHoldDistancePx: number;
  /** Minimum vertical travel (px) after hold delay on the row body. */
  rowHoldMinVerticalPx: number;
  /** Required |dy| / |dx| ratio after hold delay so sideways drift does not activate drag. */
  rowHoldMinVerticalRatio: number;
  /** Minimum vertical travel (px) for immediate deliberate vertical drag on the row body. */
  rowQuickVerticalPx: number;
  /** Required |dy| / |dx| ratio for immediate deliberate vertical drag on the row body. */
  rowQuickVerticalRatio: number;
  /** Horizontal drift (px) that disarms a pending row-body drag when motion is horizontal. */
  rowHorizontalCancelPx: number;
  /** Required |dx| / |dy| ratio to disarm a pending row-body drag as a horizontal glide. */
  rowHorizontalCancelRatio: number;
}

/**
 * Carefully tuned activation thresholds to prevent accidental reordering when a user
 * clicks (even with sloppy micro-jitter or rightward mouse glide) to open an Object Type,
 * while keeping intentional vertical drags responsive and natural.
 */
export const DEFAULT_SIDEBAR_DRAG_INTENT: SidebarDragIntentConfig = {
  rowHoldDelayMs: 180,
  rowHoldDistancePx: 8,
  rowHoldMinVerticalPx: 5,
  rowHoldMinVerticalRatio: 0.6,
  rowQuickVerticalPx: 14,
  rowQuickVerticalRatio: 1.5,
  rowHorizontalCancelPx: 16,
  rowHorizontalCancelRatio: 1.4,
};

export interface SidebarItemRect {
  id: string;
  top: number;
  bottom: number;
  left: number;
  right: number;
}

export interface SidebarContainerBounds {
  top: number;
  bottom: number;
  left: number;
  right: number;
}

export interface SidebarDropTarget {
  /** Target insertion index in the original array (`0..rects.length`). */
  insertIndex: number;
  /** Viewport Y coordinate for the horizontal drop indicator line. */
  indicatorY: number;
  /** Viewport left coordinate for the drop indicator line. */
  indicatorLeft: number;
  /** Width of the drop indicator line in px. */
  indicatorWidth: number;
  /** True when dropping here leaves order unchanged or cancels because pointer is out of bounds. */
  isNoOp: boolean;
  /** True when pointer has moved far outside the sidebar horizontally (drop cancels reorder). */
  isOutsideBounds: boolean;
  /** True when the indicator Y lies inside the visible vertical scroll viewport. */
  isIndicatorVisible: boolean;
}

/**
 * Evaluates whether pointer movement during a press on a sidebar Object Type should:
 * - `"pending"`: stay idle so normal / slightly sloppy clicks still open the Object Type.
 * - `"activate"`: enter active drag-to-reorder mode.
 * - `"cancel"`: permanently disarm drag candidacy for this press (e.g., horizontal glide to canvas).
 */
export function evaluateSidebarDragIntent(
  input: SidebarDragIntentInput,
  config: SidebarDragIntentConfig = DEFAULT_SIDEBAR_DRAG_INTENT,
): SidebarDragIntentDecision {
  const absX = Math.abs(input.dx);
  const absY = Math.abs(input.dy);
  const dist = Math.hypot(absX, absY);

  // Horizontal glide escape: if user moves horizontally before vertical drag activates,
  // disarm drag candidacy completely so gliding toward the main canvas never reorders.
  if (absX >= config.rowHorizontalCancelPx && absX >= absY * config.rowHorizontalCancelRatio) {
    return "cancel";
  }

  // Immediate deliberate vertical drag (nearly half a 29px row height, clearly vertical).
  if (absY >= config.rowQuickVerticalPx && absY >= absX * config.rowQuickVerticalRatio) {
    return "activate";
  }

  // Deliberate press-and-hold followed by intentional vertical movement.
  if (
    input.elapsedMs >= config.rowHoldDelayMs &&
    dist >= config.rowHoldDistancePx &&
    absY >= config.rowHoldMinVerticalPx &&
    absY >= absX * config.rowHoldMinVerticalRatio
  ) {
    return "activate";
  }

  return "pending";
}

/**
 * Checks whether moving `movingId` to `insertIndex` leaves the item order unchanged.
 */
export function isSidebarReorderNoOp<T extends { id: string }>(
  items: readonly T[],
  movingId: string,
  insertIndex: number,
): boolean {
  if (items.length <= 1) return true;
  const fromIdx = items.findIndex((item) => item.id === movingId);
  if (fromIdx < 0) return true;
  const clamped = Math.max(0, Math.min(items.length, insertIndex));
  return clamped === fromIdx || clamped === fromIdx + 1;
}

/**
 * Reorders a single sidebar item (`movingId`) to `insertIndex` relative to the original `items` array.
 * Returns the original `items` reference when the resulting order is unchanged.
 */
export function reorderObjectTypesById<T extends { id: string }>(
  items: readonly T[],
  movingId: string,
  insertIndex: number,
): T[] {
  if (items.length <= 1) return items as T[];
  const fromIdx = items.findIndex((item) => item.id === movingId);
  if (fromIdx < 0) return items as T[];

  const clamped = Math.max(0, Math.min(items.length, insertIndex));
  if (clamped === fromIdx || clamped === fromIdx + 1) {
    return items as T[];
  }

  const next = [...items];
  const [moved] = next.splice(fromIdx, 1);
  const adjustedInsert = fromIdx < clamped ? clamped - 1 : clamped;
  next.splice(adjustedInsert, 0, moved);
  return next;
}

/**
 * Reassigns sequential `sortOrder` values (`0..n-1`) matching array position for optimistic UI updates.
 */
export function applyObjectTypeSortOrder(types: readonly ObjectType[]): ObjectType[] {
  return types.map((ot, idx) => (ot.sortOrder === idx ? ot : { ...ot, sortOrder: idx }));
}

/**
 * Computes the insertion slot, visual indicator geometry, and horizontal bounds safety for
 * dragging a sidebar Object Type row.
 */
export function computeSidebarDropTarget(
  pointerX: number,
  pointerY: number,
  rects: readonly SidebarItemRect[],
  draggingId: string,
  containerBounds?: SidebarContainerBounds,
  horizontalSlackPx = 120,
): SidebarDropTarget | null {
  const n = rects.length;
  if (n <= 1) return null;

  let insertIndex = n;
  for (let i = 0; i < n; i++) {
    const midY = (rects[i].top + rects[i].bottom) / 2;
    if (pointerY < midY) {
      insertIndex = i;
      break;
    }
  }

  let indicatorY: number;
  let refRect: SidebarItemRect;
  if (insertIndex === 0) {
    refRect = rects[0];
    indicatorY = refRect.top;
  } else if (insertIndex >= n) {
    refRect = rects[n - 1];
    indicatorY = refRect.bottom;
  } else {
    const prev = rects[insertIndex - 1];
    const next = rects[insertIndex];
    refRect = next;
    indicatorY = (prev.bottom + next.top) / 2;
  }

  const isOutsideBounds = containerBounds
    ? pointerX < containerBounds.left - horizontalSlackPx ||
      pointerX > containerBounds.right + horizontalSlackPx
    : false;

  const isIndicatorVisible = containerBounds
    ? indicatorY >= containerBounds.top - 2 && indicatorY <= containerBounds.bottom + 2
    : true;

  const isNoOp = isOutsideBounds || isSidebarReorderNoOp(rects, draggingId, insertIndex);

  return {
    insertIndex,
    indicatorY: Math.round(indicatorY),
    indicatorLeft: Math.round(refRect.left + 4),
    indicatorWidth: Math.max(48, Math.round(refRect.right - refRect.left - 8)),
    isNoOp,
    isOutsideBounds,
    isIndicatorVisible,
  };
}
