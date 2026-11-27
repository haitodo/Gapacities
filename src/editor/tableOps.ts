import {
  MAX_TABLE_COL_WIDTH,
  MIN_TABLE_COL_WIDTH,
  normalizeTableAlignments,
  normalizeTableColWidths,
  normalizeTableFitMode,
  normalizeTableHeaders,
  normalizeTableRows,
  type TableColumnAlign,
  type TableFitMode,
} from "./schema";
import { stripInlineFormattingToPlainText } from "./serializer";

export interface TableData {
  headers: string[];
  alignments: TableColumnAlign[];
  rows: string[][];
  colWidths: number[];
  fitMode: TableFitMode;
}

export type TableSortDirection = "asc" | "desc";

export interface TableSortState {
  col: number;
  dir: TableSortDirection;
}

export interface TableCellCoord {
  /** -1 indicates header row; >= 0 indicates body row index. */
  row: number;
  col: number;
}

export interface LinearRect {
  start: number;
  end: number;
}

export interface LinearDropTarget {
  /** Insertion gap index in `0..rects.length`. */
  insertIndex: number;
  /** Viewport coordinate (Y for row drag, X for column drag) for the drop bar. */
  indicatorPos: number;
  /** True when dropping at `insertIndex` leaves the item in its original spot. */
  isNoOp: boolean;
}

const DEFAULT_INSERTED_COL_WIDTH = 160;
const AUTO_FIT_MIN_COL_WIDTH = 96;
const AUTO_FIT_MAX_COL_WIDTH = 320;
const FULL_WIDTH_CHAR_RE = /[\u2e80-\u9fff\uac00-\ud7af\uf900-\ufaff\uff00-\uffef]/;

export function clampTableColWidth(width: number): number {
  if (!Number.isFinite(width)) return DEFAULT_INSERTED_COL_WIDTH;
  return Math.max(MIN_TABLE_COL_WIDTH, Math.min(MAX_TABLE_COL_WIDTH, Math.round(width)));
}

export function normalizeTableData(raw: {
  headers: unknown;
  alignments: unknown;
  rows: unknown;
  colWidths?: unknown;
  fitMode?: unknown;
}): TableData {
  const headers = normalizeTableHeaders(raw.headers);
  const colCount = headers.length;
  return {
    headers,
    alignments: normalizeTableAlignments(raw.alignments, colCount),
    rows: normalizeTableRows(raw.rows, colCount),
    colWidths: normalizeTableColWidths(raw.colWidths, colCount),
    fitMode: normalizeTableFitMode(raw.fitMode),
  };
}

/**
 * Estimates crisp, deterministic, content-proportioned fixed pixel column widths
 * so `fitMode: "auto"` wraps tightly around short tables while staying 100%
 * `table-layout: fixed` (zero horizontal jitter on cell focus/edit).
 */
export function estimateAutoColumnWidths(data: TableData): number[] {
  const colCount = Math.max(1, data.headers.length);
  const measureLineWidth = (line: string, isHeader: boolean): number => {
    let w = 0;
    const scale = isHeader ? 1.06 : 1;
    for (const ch of line) {
      if (FULL_WIDTH_CHAR_RE.test(ch)) {
        w += 13.5 * scale;
      } else if (ch >= "A" && ch <= "Z") {
        w += 8.4 * scale;
      } else {
        w += 7.4 * scale;
      }
    }
    return w;
  };

  const out: number[] = [];
  for (let c = 0; c < colCount; c++) {
    const rawHeader = data.headers[c] || `Column ${c + 1}`;
    const headerPlain = stripInlineFormattingToPlainText(rawHeader);
    let maxW = 0;
    for (const line of headerPlain.split("\n")) {
      maxW = Math.max(maxW, measureLineWidth(line, true) + 32);
    }
    for (const row of data.rows) {
      const cellPlain = stripInlineFormattingToPlainText(row[c] ?? "");
      if (!cellPlain) continue;
      for (const line of cellPlain.split("\n")) {
        maxW = Math.max(maxW, measureLineWidth(line, false) + 26);
      }
    }
    const clamped = Math.max(
      AUTO_FIT_MIN_COL_WIDTH,
      Math.min(AUTO_FIT_MAX_COL_WIDTH, Math.ceil(maxW)),
    );
    out.push(clamped);
  }
  return out;
}

export function getTableCellValue(data: TableData, coord: TableCellCoord): string {
  if (coord.row === -1) {
    return data.headers[coord.col] ?? "";
  }
  return data.rows[coord.row]?.[coord.col] ?? "";
}

export function updateTableCell(
  data: TableData,
  coord: TableCellCoord,
  value: string,
): TableData {
  const colCount = Math.max(1, data.headers.length);
  if (coord.col < 0 || coord.col >= colCount) return data;

  if (coord.row === -1) {
    if ((data.headers[coord.col] ?? "") === value) return data;
    const headers = data.headers.slice();
    headers[coord.col] = value;
    return { ...data, headers };
  }

  if (coord.row < 0 || coord.row >= data.rows.length) return data;
  const curRow = data.rows[coord.row] ?? [];
  if ((curRow[coord.col] ?? "") === value) return data;

  const rows = data.rows.map((r, idx) => {
    if (idx !== coord.row) return r;
    const copy = r.slice();
    while (copy.length < colCount) copy.push("");
    copy[coord.col] = value;
    return copy;
  });
  return { ...data, rows };
}

export function insertRowAt(data: TableData, index: number): TableData {
  const colCount = Math.max(1, data.headers.length);
  const clamped = Math.max(0, Math.min(data.rows.length, Math.trunc(index)));
  const rows = data.rows.slice();
  rows.splice(clamped, 0, new Array<string>(colCount).fill(""));
  return { ...data, rows };
}

export function duplicateRowAt(data: TableData, rowIdx: number): TableData {
  if (rowIdx < 0 || rowIdx >= data.rows.length) return data;
  const colCount = Math.max(1, data.headers.length);
  const source = data.rows[rowIdx] ?? [];
  const cloned = new Array<string>(colCount).fill("");
  for (let i = 0; i < colCount; i++) {
    cloned[i] = source[i] ?? "";
  }
  const rows = data.rows.slice();
  rows.splice(rowIdx + 1, 0, cloned);
  return { ...data, rows };
}

export function moveRow(data: TableData, rowIdx: number, delta: -1 | 1): TableData {
  const targetIdx = rowIdx + delta;
  if (rowIdx < 0 || rowIdx >= data.rows.length) return data;
  if (targetIdx < 0 || targetIdx >= data.rows.length) return data;
  const rows = data.rows.slice();
  const [moved] = rows.splice(rowIdx, 1);
  rows.splice(targetIdx, 0, moved);
  return { ...data, rows };
}

/**
 * Reorders row `fromIdx` to gap `insertIndex` (`0..rows.length`) in the original array.
 * Returns the original `data` reference if dropping here is a no-op.
 */
export function reorderRow(data: TableData, fromIdx: number, insertIndex: number): TableData {
  const n = data.rows.length;
  if (n <= 1 || fromIdx < 0 || fromIdx >= n) return data;
  const clampedInsert = Math.max(0, Math.min(n, Math.trunc(insertIndex)));
  if (clampedInsert === fromIdx || clampedInsert === fromIdx + 1) return data;

  const targetIdx = fromIdx < clampedInsert ? clampedInsert - 1 : clampedInsert;
  const rows = data.rows.slice();
  const [moved] = rows.splice(fromIdx, 1);
  rows.splice(targetIdx, 0, moved);
  return { ...data, rows };
}

export function deleteRowAt(data: TableData, rowIdx: number): TableData {
  if (rowIdx < 0 || rowIdx >= data.rows.length) return data;
  const colCount = Math.max(1, data.headers.length);
  if (data.rows.length <= 1) {
    return { ...data, rows: [new Array<string>(colCount).fill("")] };
  }
  return {
    ...data,
    rows: data.rows.filter((_, idx) => idx !== rowIdx),
  };
}

export function insertColumnAt(
  data: TableData,
  index: number,
  headerLabel?: string,
): TableData {
  const colCount = Math.max(1, data.headers.length);
  const clamped = Math.max(0, Math.min(colCount, Math.trunc(index)));
  const label = headerLabel ?? `Column ${colCount + 1}`;

  const headers = data.headers.slice();
  headers.splice(clamped, 0, label);

  const alignments = normalizeTableAlignments(data.alignments, colCount);
  alignments.splice(clamped, 0, "left");

  const rows = data.rows.map((r) => {
    const copy = r.slice();
    while (copy.length < colCount) copy.push("");
    copy.splice(clamped, 0, "");
    return copy;
  });

  let colWidths: number[] = [];
  if (data.colWidths.length === colCount) {
    const avg =
      data.colWidths.reduce((sum, w) => sum + w, 0) / Math.max(1, data.colWidths.length);
    const insertedWidth = clampTableColWidth(Math.max(120, Math.min(220, avg)));
    colWidths = data.colWidths.slice();
    colWidths.splice(clamped, 0, insertedWidth);
  }

  return { ...data, headers, alignments, rows, colWidths };
}

export function moveColumn(data: TableData, colIdx: number, delta: -1 | 1): TableData {
  const colCount = data.headers.length;
  const targetIdx = colIdx + delta;
  if (colIdx < 0 || colIdx >= colCount) return data;
  if (targetIdx < 0 || targetIdx >= colCount) return data;

  const swap = <T,>(arr: readonly T[]): T[] => {
    const copy = arr.slice();
    const [item] = copy.splice(colIdx, 1);
    copy.splice(targetIdx, 0, item);
    return copy;
  };

  const headers = swap(data.headers);
  const alignments = swap(normalizeTableAlignments(data.alignments, colCount));
  const rows = data.rows.map((r) => {
    const padded = r.slice();
    while (padded.length < colCount) padded.push("");
    return swap(padded);
  });
  const colWidths = data.colWidths.length === colCount ? swap(data.colWidths) : [];

  return { ...data, headers, alignments, rows, colWidths };
}

/**
 * Reorders column `fromIdx` to gap `insertIndex` (`0..colCount`) in the original array.
 * Preserves headers, alignments, cell values, and custom `colWidths` in lockstep.
 */
export function reorderColumn(data: TableData, fromIdx: number, insertIndex: number): TableData {
  const colCount = data.headers.length;
  if (colCount <= 1 || fromIdx < 0 || fromIdx >= colCount) return data;
  const clampedInsert = Math.max(0, Math.min(colCount, Math.trunc(insertIndex)));
  if (clampedInsert === fromIdx || clampedInsert === fromIdx + 1) return data;

  const targetIdx = fromIdx < clampedInsert ? clampedInsert - 1 : clampedInsert;
  const moveArr = <T,>(arr: readonly T[]): T[] => {
    const copy = arr.slice();
    const [item] = copy.splice(fromIdx, 1);
    copy.splice(targetIdx, 0, item);
    return copy;
  };

  const headers = moveArr(data.headers);
  const alignments = moveArr(normalizeTableAlignments(data.alignments, colCount));
  const rows = data.rows.map((r) => {
    const padded = r.slice();
    while (padded.length < colCount) padded.push("");
    return moveArr(padded);
  });
  const colWidths = data.colWidths.length === colCount ? moveArr(data.colWidths) : [];

  return { ...data, headers, alignments, rows, colWidths };
}

export function deleteColumnAt(data: TableData, colIdx: number): TableData {
  const colCount = data.headers.length;
  if (colCount <= 1 || colIdx < 0 || colIdx >= colCount) return data;

  const headers = data.headers.filter((_, idx) => idx !== colIdx);
  const alignments = normalizeTableAlignments(data.alignments, colCount).filter(
    (_, idx) => idx !== colIdx,
  );
  const rows = data.rows.map((r) => {
    const padded = r.slice();
    while (padded.length < colCount) padded.push("");
    return padded.filter((_, idx) => idx !== colIdx);
  });
  const colWidths =
    data.colWidths.length === colCount
      ? data.colWidths.filter((_, idx) => idx !== colIdx)
      : [];

  return { ...data, headers, alignments, rows, colWidths };
}

export function setColumnAlignment(
  data: TableData,
  colIdx: number,
  align: TableColumnAlign,
): TableData {
  const colCount = data.headers.length;
  if (colIdx < 0 || colIdx >= colCount) return data;
  const alignments = normalizeTableAlignments(data.alignments, colCount);
  if (alignments[colIdx] === align) return data;
  alignments[colIdx] = align;
  return { ...data, alignments };
}

export function cycleColumnAlignment(data: TableData, colIdx: number): TableData {
  const order: TableColumnAlign[] = ["left", "center", "right"];
  const cur = data.alignments[colIdx] ?? "left";
  const next = order[(order.indexOf(cur) + 1) % order.length];
  return setColumnAlignment(data, colIdx, next);
}

export function setColumnWidth(
  data: TableData,
  colIdx: number,
  nextWidthPx: number,
  measuredCurrentWidths?: readonly number[],
): TableData {
  const colCount = data.headers.length;
  if (colIdx < 0 || colIdx >= colCount) return data;

  let baseWidths: number[];
  if (data.colWidths.length === colCount) {
    baseWidths = data.colWidths.slice();
  } else if (measuredCurrentWidths && measuredCurrentWidths.length === colCount) {
    baseWidths = measuredCurrentWidths.map((w) => clampTableColWidth(w));
  } else {
    baseWidths = estimateAutoColumnWidths(data);
  }

  baseWidths[colIdx] = clampTableColWidth(nextWidthPx);
  return { ...data, colWidths: baseWidths };
}

export function resetColumnWidths(data: TableData): TableData {
  if (data.colWidths.length === 0) return data;
  return { ...data, colWidths: [] };
}

export function setTableFitMode(data: TableData, fitMode: TableFitMode): TableData {
  if (data.fitMode === fitMode && data.colWidths.length === 0) return data;
  return { ...data, fitMode, colWidths: [] };
}

/**
 * Scales all column widths proportionally so their sum equals `targetTotalDataWidth`
 * (clamped within valid per-column `[MIN_TABLE_COL_WIDTH, MAX_TABLE_COL_WIDTH]` bounds).
 * Preserves equal columns as equal and custom ratios as proportional.
 */
export function scaleColumnWidthsToTotal(
  startWidths: readonly number[],
  targetTotalDataWidth: number,
): number[] {
  const n = startWidths.length;
  if (n <= 0) return [];
  const minTotal = n * MIN_TABLE_COL_WIDTH;
  const maxTotal = n * MAX_TABLE_COL_WIDTH;
  const target = Math.max(minTotal, Math.min(maxTotal, Math.round(targetTotalDataWidth)));

  const safeStart = startWidths.map((w) => clampTableColWidth(w));
  const startSum = safeStart.reduce((s, w) => s + w, 0);
  if (startSum <= 0) {
    const base = Math.floor(target / n);
    const rem = target - base * n;
    return Array.from({ length: n }, (_, i) => clampTableColWidth(base + (i < rem ? 1 : 0)));
  }

  // Iterative water-filling distribution so clamped columns never distort the exact target sum
  const result = new Array<number>(n).fill(0);
  const locked = new Array<boolean>(n).fill(false);
  let remainingTarget = target;

  for (let pass = 0; pass < n; pass++) {
    let unlockedWeight = 0;
    for (let i = 0; i < n; i++) {
      if (!locked[i]) unlockedWeight += safeStart[i];
    }
    if (unlockedWeight <= 0) break;

    let clampedAny = false;
    for (let i = 0; i < n; i++) {
      if (locked[i]) continue;
      const ideal = (safeStart[i] / unlockedWeight) * remainingTarget;
      if (ideal < MIN_TABLE_COL_WIDTH) {
        result[i] = MIN_TABLE_COL_WIDTH;
        locked[i] = true;
        remainingTarget -= MIN_TABLE_COL_WIDTH;
        clampedAny = true;
      } else if (ideal > MAX_TABLE_COL_WIDTH) {
        result[i] = MAX_TABLE_COL_WIDTH;
        locked[i] = true;
        remainingTarget -= MAX_TABLE_COL_WIDTH;
        clampedAny = true;
      }
    }
    if (!clampedAny) break;
  }

  const unlockedIndices: number[] = [];
  let unlockedWeight = 0;
  for (let i = 0; i < n; i++) {
    if (!locked[i]) {
      unlockedIndices.push(i);
      unlockedWeight += safeStart[i];
    }
  }

  if (unlockedIndices.length > 0 && unlockedWeight > 0) {
    const raw = unlockedIndices.map((idx) => (safeStart[idx] / unlockedWeight) * remainingTarget);
    const floors = raw.map((v) => clampTableColWidth(Math.floor(v)));
    let leftover = Math.round(remainingTarget) - floors.reduce((s, v) => s + v, 0);
    const order = raw
      .map((v, k) => ({ k, frac: v - Math.floor(v) }))
      .sort((a, b) => b.frac - a.frac);

    for (const item of order) {
      if (leftover > 0 && floors[item.k] < MAX_TABLE_COL_WIDTH) {
        floors[item.k] += 1;
        leftover -= 1;
      } else if (leftover < 0 && floors[item.k] > MIN_TABLE_COL_WIDTH) {
        floors[item.k] -= 1;
        leftover += 1;
      }
    }
    unlockedIndices.forEach((colIdx, k) => {
      result[colIdx] = floors[k];
    });
  }

  return result;
}

/**
 * Sets custom scaled widths for the entire table (snapping `fitMode` to `"auto"` so
 * the table frame wraps snugly around the user's chosen width).
 */
export function setTableCustomWidths(data: TableData, widths: readonly number[]): TableData {
  const colCount = data.headers.length;
  if (widths.length !== colCount || colCount <= 0) return data;
  const clamped = widths.map((w) => clampTableColWidth(w));
  return {
    ...data,
    fitMode: "auto",
    colWidths: clamped,
  };
}

/**
 * Distributes columns evenly WITHIN the table's current total width
 * (neither forcing compact auto-fit nor stretching to full page width).
 */
export function equalizeColumnWidths(
  data: TableData,
  measuredCurrentWidths?: readonly number[],
): TableData {
  const colCount = data.headers.length;
  if (colCount <= 1) return data;

  let baseWidths: number[];
  if (data.colWidths.length === colCount) {
    baseWidths = data.colWidths;
  } else if (measuredCurrentWidths && measuredCurrentWidths.length === colCount) {
    baseWidths = measuredCurrentWidths.map((w) => clampTableColWidth(w));
  } else {
    baseWidths = estimateAutoColumnWidths(data);
  }

  const total = baseWidths.reduce((sum, w) => sum + w, 0);
  const equalWidths = scaleColumnWidthsToTotal(
    new Array<number>(colCount).fill(1),
    total,
  );
  return {
    ...data,
    fitMode: "auto",
    colWidths: equalWidths,
  };
}

/**
 * Computes the linear drop gap (`0..rects.length`) and indicator coordinate
 * for either vertical row dragging or horizontal column dragging.
 */
export function computeLinearDropTarget(
  pointerCoord: number,
  rects: readonly LinearRect[],
  fromIdx: number,
): LinearDropTarget | null {
  const n = rects.length;
  if (n <= 1 || fromIdx < 0 || fromIdx >= n) return null;

  let insertIndex = n;
  for (let i = 0; i < n; i++) {
    const mid = (rects[i].start + rects[i].end) / 2;
    if (pointerCoord < mid) {
      insertIndex = i;
      break;
    }
  }

  let indicatorPos: number;
  if (insertIndex === 0) {
    indicatorPos = rects[0].start;
  } else if (insertIndex >= n) {
    indicatorPos = rects[n - 1].end;
  } else {
    indicatorPos = (rects[insertIndex - 1].end + rects[insertIndex].start) / 2;
  }

  const isNoOp = insertIndex === fromIdx || insertIndex === fromIdx + 1;
  return {
    insertIndex,
    indicatorPos: Math.round(indicatorPos),
    isNoOp,
  };
}

function normalizeFullWidthDigits(input: string): string {
  return input.replace(/[０-９＋－．，]/g, (ch) =>
    String.fromCharCode(ch.charCodeAt(0) - 0xfee0),
  );
}

/**
 * Parses strictly numeric table cell values such as `42`, `-12.5`, `1,250`,
 * `¥3,800`, `$19.99`, `85%`, `1,200円`. Returns null for non-numeric text.
 */
export function parseSortableNumber(plain: string): number | null {
  const trimmed = normalizeFullWidthDigits(plain).trim();
  if (!trimmed) return null;
  const cleaned = trimmed
    .replace(/^[¥￥$€£]\s*/, "")
    .replace(/\s*(%|円)$/, "")
    .replace(/,/g, "");
  if (!/^[+-]?(?:\d+\.?\d*|\.\d+)$/.test(cleaned)) return null;
  const n = Number(cleaned);
  return Number.isFinite(n) ? n : null;
}

/**
 * Parses common ISO, slash, dot, and Japanese date formats into UTC epoch ms:
 * `2026-11-27`, `2026/5/3`, `2026.05.03`, `2026年11月27日`, optional `HH:MM(:SS)`.
 */
export function parseSortableDate(plain: string): number | null {
  const trimmed = normalizeFullWidthDigits(plain).trim();
  if (!trimmed) return null;
  const m = trimmed.match(
    /^(\d{4})[-/.年](\d{1,2})[-/.月](\d{1,2})日?(?:[T\s]+(\d{1,2}):(\d{2})(?::(\d{2}))?)?$/,
  );
  if (!m) return null;
  const year = Number(m[1]);
  const month = Number(m[2]);
  const day = Number(m[3]);
  const hour = m[4] ? Number(m[4]) : 0;
  const min = m[5] ? Number(m[5]) : 0;
  const sec = m[6] ? Number(m[6]) : 0;
  if (month < 1 || month > 12 || day < 1 || day > 31 || hour > 23 || min > 59 || sec > 59) {
    return null;
  }
  const dt = new Date(Date.UTC(year, month - 1, day, hour, min, sec));
  if (
    dt.getUTCFullYear() !== year ||
    dt.getUTCMonth() !== month - 1 ||
    dt.getUTCDate() !== day
  ) {
    return null;
  }
  return dt.getTime();
}

/**
 * Sorts table body rows by `colIdx` using a type-aware, locale-aware, stable comparator:
 * - Strips inline Markdown formatting before comparing (`**bold**`, `[label](url)`, `@[[id|Name]]`).
 * - Empty cells ALWAYS sort last (in both ascending and descending directions).
 * - Compares numbers numerically, dates chronologically, and text with `Intl.Collator(..., { numeric: true })`.
 */
export function sortTableByColumn(
  data: TableData,
  colIdx: number,
  direction: TableSortDirection,
  locale = "ja",
): TableData {
  const colCount = data.headers.length;
  if (colIdx < 0 || colIdx >= colCount || data.rows.length <= 1) return data;

  const collator = new Intl.Collator(locale, { numeric: true, sensitivity: "base" });
  const dirSign = direction === "asc" ? 1 : -1;

  const decorated = data.rows.map((row, idx) => {
    const raw = row[colIdx] ?? "";
    const plain = stripInlineFormattingToPlainText(raw).trim();
    const num = plain ? parseSortableNumber(plain) : null;
    const dateMs = num === null && plain ? parseSortableDate(plain) : null;
    return { row, idx, plain, num, dateMs };
  });

  decorated.sort((a, b) => {
    const aEmpty = a.plain.length === 0;
    const bEmpty = b.plain.length === 0;
    if (aEmpty && bEmpty) return a.idx - b.idx;
    if (aEmpty) return 1;
    if (bEmpty) return -1;

    let cmp = 0;
    if (a.num !== null && b.num !== null) {
      cmp = a.num - b.num;
    } else if (a.dateMs !== null && b.dateMs !== null) {
      cmp = a.dateMs - b.dateMs;
    } else {
      cmp = collator.compare(a.plain, b.plain);
    }

    if (cmp !== 0) return cmp * dirSign;
    return a.idx - b.idx;
  });

  return {
    ...data,
    rows: decorated.map((d) => d.row),
  };
}

export function remapSortStateOnColInsert(
  sortState: TableSortState | null,
  insertIdx: number,
): TableSortState | null {
  if (!sortState) return null;
  if (insertIdx <= sortState.col) {
    return { ...sortState, col: sortState.col + 1 };
  }
  return sortState;
}

export function remapSortStateOnColDelete(
  sortState: TableSortState | null,
  deleteIdx: number,
): TableSortState | null {
  if (!sortState) return null;
  if (deleteIdx === sortState.col) return null;
  if (deleteIdx < sortState.col) {
    return { ...sortState, col: sortState.col - 1 };
  }
  return sortState;
}

export function remapSortStateOnColMove(
  sortState: TableSortState | null,
  fromIdx: number,
  toIdx: number,
): TableSortState | null {
  if (!sortState) return null;
  if (sortState.col === fromIdx) {
    return { ...sortState, col: toIdx };
  }
  if (fromIdx < sortState.col && toIdx >= sortState.col) {
    return { ...sortState, col: sortState.col - 1 };
  }
  if (fromIdx > sortState.col && toIdx <= sortState.col) {
    return { ...sortState, col: sortState.col + 1 };
  }
  return sortState;
}

export function remapSortStateOnColReorder(
  sortState: TableSortState | null,
  fromIdx: number,
  insertIndex: number,
): TableSortState | null {
  if (!sortState) return null;
  if (insertIndex === fromIdx || insertIndex === fromIdx + 1) return sortState;
  const toIdx = fromIdx < insertIndex ? insertIndex - 1 : insertIndex;
  return remapSortStateOnColMove(sortState, fromIdx, toIdx);
}

export type TableNavigationAction =
  | { kind: "move"; coord: TableCellCoord }
  | { kind: "append_row_and_focus"; col: number }
  | { kind: "exit" };

export function resolveCellNavigation(
  current: TableCellCoord,
  rowCount: number,
  colCount: number,
  intent: "tab_next" | "tab_prev" | "enter_down" | "arrow_up" | "arrow_down",
): TableNavigationAction {
  const safeCols = Math.max(1, colCount);
  const safeRows = Math.max(1, rowCount);

  if (intent === "tab_next") {
    if (current.col + 1 < safeCols) {
      return { kind: "move", coord: { row: current.row, col: current.col + 1 } };
    }
    if (current.row + 1 < safeRows) {
      return { kind: "move", coord: { row: current.row + 1, col: 0 } };
    }
    return { kind: "append_row_and_focus", col: 0 };
  }

  if (intent === "tab_prev") {
    if (current.col - 1 >= 0) {
      return { kind: "move", coord: { row: current.row, col: current.col - 1 } };
    }
    if (current.row > -1) {
      return { kind: "move", coord: { row: current.row - 1, col: safeCols - 1 } };
    }
    return { kind: "exit" };
  }

  if (intent === "enter_down") {
    if (current.row + 1 < safeRows) {
      return { kind: "move", coord: { row: current.row + 1, col: current.col } };
    }
    return { kind: "append_row_and_focus", col: current.col };
  }

  if (intent === "arrow_up") {
    if (current.row > -1) {
      return { kind: "move", coord: { row: current.row - 1, col: current.col } };
    }
    return { kind: "move", coord: current };
  }

  // arrow_down
  if (current.row + 1 < safeRows) {
    return { kind: "move", coord: { row: current.row + 1, col: current.col } };
  }
  return { kind: "move", coord: current };
}
