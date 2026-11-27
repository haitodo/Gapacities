import React, {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { createPortal } from "react-dom";
import {
  AlignCenter,
  AlignLeft,
  AlignRight,
  ArrowDown,
  ArrowLeft,
  ArrowRight,
  ArrowUp,
  ArrowUpDown,
  Check,
  Copy,
  FileText,
  Maximize2,
  Minimize2,
  Plus,
  RotateCcw,
  Trash2,
} from "lucide-react";
import { api } from "../api/client";
import { useI18n } from "../i18n";
import type { Tag } from "../types/models";
import { getTagBadgeStyle } from "../utils/palette";
import {
  sanitizeLinkHref,
  type TableColumnAlign,
  type TableFitMode,
} from "../editor/schema";
import { formatMarkdownTable, stripInlineFormattingToPlainText } from "../editor/serializer";
import {
  clampTableColWidth,
  computeLinearDropTarget,
  deleteColumnAt,
  deleteRowAt,
  duplicateRowAt,
  equalizeColumnWidths,
  estimateAutoColumnWidths,
  getTableCellValue,
  insertColumnAt,
  insertRowAt,
  moveColumn,
  moveRow,
  normalizeTableData,
  remapSortStateOnColDelete,
  remapSortStateOnColInsert,
  remapSortStateOnColMove,
  remapSortStateOnColReorder,
  reorderColumn,
  reorderRow,
  resetColumnWidths,
  resolveCellNavigation,
  scaleColumnWidthsToTotal,
  setColumnAlignment,
  setColumnWidth,
  setTableCustomWidths,
  setTableFitMode,
  sortTableByColumn,
  updateTableCell,
  type TableCellCoord,
  type TableData,
  type TableSortDirection,
  type TableSortState,
} from "../editor/tableOps";
import { CapacitiesSixDotsIcon } from "./BlockHandleIcons";

export interface TableBlockCardProps {
  headers: string[];
  alignments: TableColumnAlign[];
  rows: string[][];
  colWidths?: number[];
  fitMode?: TableFitMode;
  tags?: Tag[];
  readOnly?: boolean;
  onChange: (next: {
    headers: string[];
    alignments: TableColumnAlign[];
    rows: string[][];
    colWidths: number[];
    fitMode: TableFitMode;
  }) => void;
  registerFlusher?: (fn: () => void) => () => void;
  onOpenObject?: (objectId: string, opts?: { newTab?: boolean; sidePanel?: boolean }) => void;
}

type ActiveTableMenu =
  | { kind: "column"; col: number; x: number; y: number }
  | { kind: "row"; row: number; x: number; y: number }
  | { kind: "cell"; row: number; col: number; x: number; y: number };

type TableDragState =
  | {
      kind: "row";
      fromIdx: number;
      insertIndex: number;
      isNoOp: boolean;
      indicatorY: number;
      indicatorLeft: number;
      indicatorWidth: number;
      pointerX: number;
      pointerY: number;
      previewLabel: string;
    }
  | {
      kind: "col";
      fromIdx: number;
      insertIndex: number;
      isNoOp: boolean;
      indicatorX: number;
      indicatorTop: number;
      indicatorHeight: number;
      pointerX: number;
      pointerY: number;
      previewLabel: string;
    };

const ROW_GUTTER_WIDTH = 28;
const FULL_MODE_COL_MIN_WIDTH = 124;

const CELL_TOKEN_RE =
  /(@\[\[([^|\]]+)\|([^\]]+)\]\]|\[([^\]\n]+)\]\((https?:\/\/[^\s)]+)\)|https?:\/\/[^\s<>"'`)\]]+|`([^`\n]+)`|<u>((?:(?!<\/u>)[^\n])+)<\/u>|\*\*\*((?:(?!\*\*\*)[^\n])+)\*\*\*|\*\*((?:(?!\*\*)[^\n])+)\*\*|~~((?:(?!~~)[^\n])+)~~|==((?:(?!==)[^\n])+)==|(?<!\*)\*((?:(?!\*)[^\n])+)\*(?!\*)|(?:^|(?<=[\s。、！？（）()\[\]「」『』【】〈〉《》]))#([a-zA-Z0-9_\-\u3040-\u30ff\u3400-\u9fff]+))/g;

function renderCellRichInline(
  text: string,
  tags: Tag[] | undefined,
  onOpenObject?: (objectId: string, opts?: { newTab?: boolean; sidePanel?: boolean }) => void,
  depth = 0,
): React.ReactNode {
  if (!text) return null;
  if (depth > 3) return text;

  const out: React.ReactNode[] = [];
  const re = new RegExp(CELL_TOKEN_RE.source, "g");
  let last = 0;
  let m: RegExpExecArray | null;
  let k = 0;

  while ((m = re.exec(text)) !== null) {
    if (m.index > last) {
      out.push(text.slice(last, m.index));
    }
    const full = m[0];
    if (m[2] && m[3]) {
      const objId = m[2];
      const lbl = m[3];
      out.push(
        <button
          key={`m_${k++}`}
          type="button"
          className="inline-mention"
          onMouseDown={(e) => e.stopPropagation()}
          onPointerDown={(e) => e.stopPropagation()}
          onClick={(e) => {
            e.preventDefault();
            e.stopPropagation();
            onOpenObject?.(objId, { newTab: e.ctrlKey || e.metaKey, sidePanel: e.shiftKey });
          }}
        >
          <FileText size={11.5} style={{ color: "var(--text-muted)" }} />
          <span>{lbl}</span>
        </button>,
      );
    } else if (m[4] && m[5]) {
      const safe = sanitizeLinkHref(m[5]);
      if (safe) {
        out.push(
          <a
            key={`l_${k++}`}
            href={safe}
            className="inline-url-link"
            onMouseDown={(e) => e.stopPropagation()}
            onPointerDown={(e) => e.stopPropagation()}
            onClick={(e) => {
              e.preventDefault();
              e.stopPropagation();
              api.openExternalUrl(safe).catch(() => {});
            }}
          >
            {renderCellRichInline(m[4], tags, onOpenObject, depth + 1)}
          </a>,
        );
      } else {
        out.push(full);
      }
    } else if (/^https?:\/\//i.test(full)) {
      const safe = sanitizeLinkHref(full);
      if (safe) {
        out.push(
          <a
            key={`u_${k++}`}
            href={safe}
            className="inline-url-link"
            onMouseDown={(e) => e.stopPropagation()}
            onPointerDown={(e) => e.stopPropagation()}
            onClick={(e) => {
              e.preventDefault();
              e.stopPropagation();
              api.openExternalUrl(safe).catch(() => {});
            }}
          >
            {full}
          </a>,
        );
      } else {
        out.push(full);
      }
    } else if (m[6] !== undefined) {
      out.push(<code key={`c_${k++}`}>{m[6]}</code>);
    } else if (m[7] !== undefined) {
      out.push(<u key={`u2_${k++}`}>{renderCellRichInline(m[7], tags, onOpenObject, depth + 1)}</u>);
    } else if (m[8] !== undefined) {
      out.push(
        <strong key={`bi_${k++}`}>
          <em>{renderCellRichInline(m[8], tags, onOpenObject, depth + 1)}</em>
        </strong>,
      );
    } else if (m[9] !== undefined) {
      out.push(<strong key={`b_${k++}`}>{renderCellRichInline(m[9], tags, onOpenObject, depth + 1)}</strong>);
    } else if (m[10] !== undefined) {
      out.push(<del key={`s_${k++}`}>{renderCellRichInline(m[10], tags, onOpenObject, depth + 1)}</del>);
    } else if (m[11] !== undefined) {
      out.push(<mark key={`h_${k++}`}>{renderCellRichInline(m[11], tags, onOpenObject, depth + 1)}</mark>);
    } else if (m[12] !== undefined) {
      out.push(<em key={`i_${k++}`}>{renderCellRichInline(m[12], tags, onOpenObject, depth + 1)}</em>);
    } else if (m[13] !== undefined) {
      const tName = m[13];
      const matched = tags?.find((tg) => tg.name.toLowerCase() === tName.toLowerCase());
      if (matched) {
        out.push(
          <span key={`tg_${k++}`} className="inline-tag-chip" style={getTagBadgeStyle(matched.color)}>
            #{matched.name}
          </span>,
        );
      } else {
        out.push(full);
      }
    } else {
      out.push(full);
    }
    last = m.index + full.length;
  }

  if (last < text.length) {
    out.push(text.slice(last));
  }
  return out;
}

interface TablePopupMenuProps {
  x: number;
  y: number;
  onClose: () => void;
  children: React.ReactNode;
}

const TablePopupMenu: React.FC<TablePopupMenuProps> = ({ x, y, onClose, children }) => {
  const menuRef = useRef<HTMLDivElement | null>(null);
  const [pos, setPos] = useState<{ left: number; top: number; ready: boolean }>({
    left: x,
    top: y,
    ready: false,
  });

  useLayoutEffect(() => {
    const el = menuRef.current;
    if (!el) return;
    const rect = el.getBoundingClientRect();
    const margin = 10;
    const left = Math.max(margin, Math.min(window.innerWidth - rect.width - margin, x));
    const top = Math.max(margin, Math.min(window.innerHeight - rect.height - margin, y));
    setPos({ left: Math.round(left), top: Math.round(top), ready: true });
  }, [x, y]);

  useEffect(() => {
    const handlePointerDown = (e: MouseEvent) => {
      if (menuRef.current && !menuRef.current.contains(e.target as Node)) {
        onClose();
      }
    };
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        onClose();
      }
    };
    const handleScroll = (e: Event) => {
      if (menuRef.current && menuRef.current.contains(e.target as Node)) return;
      onClose();
    };
    const handleResize = () => onClose();

    window.addEventListener("mousedown", handlePointerDown, true);
    window.addEventListener("keydown", handleKeyDown, true);
    window.addEventListener("scroll", handleScroll, true);
    window.addEventListener("resize", handleResize);
    return () => {
      window.removeEventListener("mousedown", handlePointerDown, true);
      window.removeEventListener("keydown", handleKeyDown, true);
      window.removeEventListener("scroll", handleScroll, true);
      window.removeEventListener("resize", handleResize);
    };
  }, [onClose]);

  return createPortal(
    <div
      ref={menuRef}
      className="cap-block-menu pm-table-popup-menu"
      style={{
        left: pos.left,
        top: pos.top,
        visibility: pos.ready ? "visible" : "hidden",
      }}
      role="menu"
      onMouseDown={(e) => {
        e.preventDefault();
        e.stopPropagation();
      }}
      onClick={(e) => e.stopPropagation()}
    >
      {children}
    </div>,
    document.body,
  );
};

const EqualColumnsIcon: React.FC<{ size?: number }> = ({ size = 12 }) => (
  <svg
    width={size}
    height={size}
    viewBox="0 0 16 16"
    fill="none"
    stroke="currentColor"
    strokeWidth="1.4"
    strokeLinecap="round"
    strokeLinejoin="round"
    aria-hidden="true"
  >
    <rect x="2" y="3" width="12" height="10" rx="1.6" />
    <path d="M6 3v10M10 3v10" />
  </svg>
);

export const TableBlockCard: React.FC<TableBlockCardProps> = React.memo(
  ({
    headers,
    alignments,
    rows,
    colWidths,
    fitMode,
    tags,
    readOnly = false,
    onChange,
    registerFlusher,
    onOpenObject,
  }) => {
    const { lang, t } = useI18n();
    const tableData = useMemo<TableData>(
      () => normalizeTableData({ headers, alignments, rows, colWidths, fitMode }),
      [headers, alignments, rows, colWidths, fitMode],
    );
    const colCount = tableData.headers.length;
    const rowCount = tableData.rows.length;

    const [activeCell, setActiveCell] = useState<TableCellCoord | null>(null);
    const [draft, setDraft] = useState("");
    const [sortState, setSortState] = useState<TableSortState | null>(null);
    const [menu, setMenu] = useState<ActiveTableMenu | null>(null);
    const [copied, setCopied] = useState(false);
    const [liveResizeWidths, setLiveResizeWidths] = useState<number[] | null>(null);
    const [resizingColIdx, setResizingColIdx] = useState<number | null>(null);
    const [tableWidthDrag, setTableWidthDrag] = useState<{
      totalWidth: number;
      pointerX: number;
      pointerY: number;
    } | null>(null);
    const [containerWidth, setContainerWidth] = useState<number>(0);
    const [dragState, setDragState] = useState<TableDragState | null>(null);

    const latestDataRef = useRef<TableData>(tableData);
    latestDataRef.current = tableData;

    const activeCellRef = useRef<TableCellCoord | null>(null);
    const draftRef = useRef("");
    const isComposingRef = useRef(false);
    const selectAllOnFocusRef = useRef(false);
    const suppressBlurCommitRef = useRef(false);
    const cardRef = useRef<HTMLDivElement | null>(null);
    const textareaRef = useRef<HTMLTextAreaElement | null>(null);
    const frameRef = useRef<HTMLDivElement | null>(null);
    const headerCellRefs = useRef<(HTMLTableCellElement | null)[]>([]);
    const rowRefs = useRef<(HTMLTableRowElement | null)[]>([]);
    const resizeCleanupRef = useRef<(() => void) | null>(null);
    const dragCleanupRef = useRef<(() => void) | null>(null);
    const copiedTimerRef = useRef<number | null>(null);
    const onChangeRef = useRef(onChange);
    onChangeRef.current = onChange;

    // Track card container width so horizontal scrollbar ONLY appears when genuinely overflowing
    useLayoutEffect(() => {
      const el = cardRef.current;
      if (!el) return;
      const syncWidth = () => {
        const w = Math.floor(el.getBoundingClientRect().width);
        setContainerWidth((prev) => (prev === w ? prev : w));
      };
      syncWidth();
      if (typeof ResizeObserver === "undefined") return;
      const observer = new ResizeObserver(syncWidth);
      observer.observe(el);
      return () => observer.disconnect();
    }, []);

    // Keep activeCell & sortState valid if external undo/redo changes table dimensions
    useEffect(() => {
      const cur = activeCellRef.current;
      if (cur && (cur.col >= colCount || cur.row >= rowCount)) {
        activeCellRef.current = null;
        draftRef.current = "";
        setActiveCell(null);
        setDraft("");
      }
      setSortState((prev) => (prev && prev.col >= colCount ? null : prev));
    }, [colCount, rowCount]);

    const setEditingState = useCallback(
      (cell: TableCellCoord | null, nextDraft: string, selectAll = false) => {
        activeCellRef.current = cell;
        draftRef.current = nextDraft;
        selectAllOnFocusRef.current = selectAll;
        setActiveCell(cell);
        setDraft(nextDraft);
      },
      [],
    );

    const getEffectiveData = useCallback((): TableData => {
      const base = latestDataRef.current;
      const cell = activeCellRef.current;
      if (!cell || readOnly) return base;
      return updateTableCell(base, cell, draftRef.current);
    }, [readOnly]);

    const emitChange = useCallback((next: TableData) => {
      latestDataRef.current = next;
      onChangeRef.current({
        headers: next.headers,
        alignments: next.alignments,
        rows: next.rows,
        colWidths: next.colWidths,
        fitMode: next.fitMode,
      });
    }, []);

    const commitActiveDraft = useCallback(() => {
      if (readOnly) return;
      const cell = activeCellRef.current;
      if (!cell) return;
      const base = latestDataRef.current;
      const next = updateTableCell(base, cell, draftRef.current);
      if (next !== base) {
        emitChange(next);
        if (cell.row >= 0) {
          setSortState(null);
        }
      }
    }, [emitChange, readOnly]);

    // Flush active draft before BlockEditor saves/switches objects or unmounts
    useEffect(() => {
      if (!registerFlusher) return;
      return registerFlusher(() => {
        commitActiveDraft();
      });
    }, [registerFlusher, commitActiveDraft]);

    useEffect(() => {
      return () => {
        resizeCleanupRef.current?.();
        dragCleanupRef.current?.();
        document.body.classList.remove("is-dragging-blocks");
        if (copiedTimerRef.current !== null) {
          window.clearTimeout(copiedTimerRef.current);
        }
        if (!readOnly && activeCellRef.current) {
          const base = latestDataRef.current;
          const next = updateTableCell(base, activeCellRef.current, draftRef.current);
          if (next !== base) {
            onChangeRef.current({
              headers: next.headers,
              alignments: next.alignments,
              rows: next.rows,
              colWidths: next.colWidths,
              fitMode: next.fitMode,
            });
          }
        }
      };
    }, [readOnly]);

    // Focus mounted cell textarea BEFORE browser paint -> zero flicker & zero page jump
    useLayoutEffect(() => {
      const el = textareaRef.current;
      if (!activeCell || !el) return;
      el.focus({ preventScroll: true });
      if (selectAllOnFocusRef.current) {
        selectAllOnFocusRef.current = false;
        el.select();
      } else {
        const len = el.value.length;
        el.setSelectionRange(len, len);
      }
    }, [activeCell]);

    const enterCell = useCallback(
      (target: TableCellCoord, selectAll = false) => {
        if (readOnly) return;
        const cur = activeCellRef.current;
        if (cur && cur.row === target.row && cur.col === target.col) return;

        const effective = getEffectiveData();
        if (effective !== latestDataRef.current) {
          emitChange(effective);
          if (cur && cur.row >= 0) {
            setSortState(null);
          }
        }
        const nextVal = getTableCellValue(effective, target);
        suppressBlurCommitRef.current = false;
        setEditingState(target, nextVal, selectAll);
      },
      [emitChange, getEffectiveData, readOnly, setEditingState],
    );

    const exitEditing = useCallback(
      (commit: boolean) => {
        if (commit) {
          commitActiveDraft();
        } else {
          suppressBlurCommitRef.current = true;
        }
        setEditingState(null, "");
      },
      [commitActiveDraft, setEditingState],
    );

    const runMutation = useCallback(
      (
        mutate: (current: TableData) => TableData,
        opts?: {
          nextFocus?: TableCellCoord | null;
          selectAll?: boolean;
          closeMenu?: boolean;
          updateSort?: (prev: TableSortState | null) => TableSortState | null;
        },
      ) => {
        if (readOnly) return;
        const base = getEffectiveData();
        const next = mutate(base);
        const changed = next !== latestDataRef.current;
        if (changed) {
          emitChange(next);
        }
        if (opts?.closeMenu !== false) {
          setMenu(null);
        }
        if (opts?.updateSort) {
          setSortState(opts.updateSort);
        }
        if (opts?.nextFocus !== undefined) {
          if (opts.nextFocus === null) {
            suppressBlurCommitRef.current = true;
            setEditingState(null, "");
          } else {
            const val = getTableCellValue(next, opts.nextFocus);
            suppressBlurCommitRef.current = false;
            setEditingState(opts.nextFocus, val, Boolean(opts.selectAll));
          }
        } else if (activeCellRef.current) {
          const cur = activeCellRef.current;
          if (cur.row >= next.rows.length || cur.col >= next.headers.length) {
            suppressBlurCommitRef.current = true;
            setEditingState(null, "");
          } else {
            const val = getTableCellValue(next, cur);
            draftRef.current = val;
            setDraft(val);
          }
        }
      },
      [emitChange, getEffectiveData, readOnly, setEditingState],
    );

    // ---- Row Operations ----
    const handleInsertRowAt = useCallback(
      (insertIdx: number, focusCol = 0) => {
        const clampedCol = Math.max(0, Math.min(latestDataRef.current.headers.length - 1, focusCol));
        runMutation((cur) => insertRowAt(cur, insertIdx), {
          nextFocus: {
            row: Math.max(0, Math.min(latestDataRef.current.rows.length, insertIdx)),
            col: clampedCol,
          },
          updateSort: () => null,
        });
      },
      [runMutation],
    );

    const handleDuplicateRow = useCallback(
      (rowIdx: number) => {
        runMutation((cur) => duplicateRowAt(cur, rowIdx), {
          nextFocus: { row: rowIdx + 1, col: 0 },
          updateSort: () => null,
        });
      },
      [runMutation],
    );

    const handleMoveRow = useCallback(
      (rowIdx: number, delta: -1 | 1) => {
        runMutation((cur) => moveRow(cur, rowIdx, delta), {
          nextFocus: null,
          updateSort: () => null,
        });
      },
      [runMutation],
    );

    const handleDeleteRow = useCallback(
      (rowIdx: number) => {
        runMutation((cur) => deleteRowAt(cur, rowIdx), {
          nextFocus: null,
          updateSort: () => null,
        });
      },
      [runMutation],
    );

    // ---- Column Operations ----
    const handleInsertColumnAt = useCallback(
      (insertIdx: number) => {
        const clampedIdx = Math.max(0, Math.min(latestDataRef.current.headers.length, insertIdx));
        runMutation((cur) => insertColumnAt(cur, clampedIdx), {
          nextFocus: { row: -1, col: clampedIdx },
          selectAll: true,
          updateSort: (prev) => remapSortStateOnColInsert(prev, clampedIdx),
        });
      },
      [runMutation],
    );

    const handleMoveColumn = useCallback(
      (colIdx: number, delta: -1 | 1) => {
        const targetIdx = colIdx + delta;
        runMutation((cur) => moveColumn(cur, colIdx, delta), {
          nextFocus: null,
          updateSort: (prev) => remapSortStateOnColMove(prev, colIdx, targetIdx),
        });
      },
      [runMutation],
    );

    const handleDeleteColumn = useCallback(
      (colIdx: number) => {
        runMutation((cur) => deleteColumnAt(cur, colIdx), {
          nextFocus: null,
          updateSort: (prev) => remapSortStateOnColDelete(prev, colIdx),
        });
      },
      [runMutation],
    );

    const handleSetAlign = useCallback(
      (colIdx: number, align: TableColumnAlign) => {
        runMutation((cur) => setColumnAlignment(cur, colIdx, align), {
          closeMenu: false,
        });
      },
      [runMutation],
    );

    const handleSortColumn = useCallback(
      (colIdx: number, direction: TableSortDirection) => {
        const locale = lang === "ja" ? "ja" : "en";
        runMutation((cur) => sortTableByColumn(cur, colIdx, direction, locale), {
          nextFocus: null,
          updateSort: () => ({ col: colIdx, dir: direction }),
        });
      },
      [lang, runMutation],
    );

    const handleToggleHeaderSort = useCallback(
      (colIdx: number) => {
        const nextDir: TableSortDirection =
          sortState && sortState.col === colIdx && sortState.dir === "asc" ? "desc" : "asc";
        handleSortColumn(colIdx, nextDir);
      },
      [handleSortColumn, sortState],
    );

    const handleResetColWidths = useCallback(() => {
      runMutation((cur) => resetColumnWidths(cur), {
        closeMenu: true,
      });
    }, [runMutation]);

    const handleSetFitMode = useCallback(
      (nextMode: TableFitMode) => {
        runMutation((cur) => setTableFitMode(cur, nextMode), {
          closeMenu: true,
        });
      },
      [runMutation],
    );

    const measureLiveColumnWidths = useCallback((): number[] => {
      const curCount = latestDataRef.current.headers.length;
      const measured: number[] = [];
      for (let i = 0; i < curCount; i++) {
        const rect = headerCellRefs.current[i]?.getBoundingClientRect();
        measured.push(clampTableColWidth(rect?.width ?? 160));
      }
      return measured;
    }, []);

    const handleEqualizeColumns = useCallback(() => {
      const measured = measureLiveColumnWidths();
      runMutation((cur) => equalizeColumnWidths(cur, measured), {
        closeMenu: true,
      });
    }, [measureLiveColumnWidths, runMutation]);

    // ---- Outer Right Edge Drag: Resize Entire Table Width Smoothly ----
    const handleStartTableWidthResize = useCallback(
      (e: React.PointerEvent<HTMLDivElement>) => {
        if (readOnly || e.button !== 0) return;
        e.preventDefault();
        e.stopPropagation();
        setMenu(null);

        const measured = measureLiveColumnWidths();
        const startDataTotal = measured.reduce((sum, w) => sum + w, 0);
        const startX = e.clientX;
        const gWidth = readOnly ? 0 : ROW_GUTTER_WIDTH;
        let latestWidths = measured;

        setLiveResizeWidths(measured);
        setTableWidthDrag({
          totalWidth: gWidth + startDataTotal,
          pointerX: e.clientX,
          pointerY: e.clientY,
        });

        const onMove = (ev: PointerEvent) => {
          const nextTargetDataTotal = startDataTotal + (ev.clientX - startX);
          latestWidths = scaleColumnWidthsToTotal(measured, nextTargetDataTotal);
          const sum = latestWidths.reduce((s, w) => s + w, 0);
          setLiveResizeWidths(latestWidths);
          setTableWidthDrag({
            totalWidth: gWidth + sum,
            pointerX: ev.clientX,
            pointerY: ev.clientY,
          });
        };

        const finish = (commit: boolean) => {
          window.removeEventListener("pointermove", onMove);
          window.removeEventListener("pointerup", onUp);
          window.removeEventListener("pointercancel", onCancel);
          resizeCleanupRef.current = null;
          setLiveResizeWidths(null);
          setTableWidthDrag(null);
          if (commit) {
            runMutation((cur) => setTableCustomWidths(cur, latestWidths), {
              closeMenu: false,
            });
          }
        };

        const onUp = () => finish(true);
        const onCancel = () => finish(false);

        resizeCleanupRef.current?.();
        window.addEventListener("pointermove", onMove);
        window.addEventListener("pointerup", onUp);
        window.addEventListener("pointercancel", onCancel);
        resizeCleanupRef.current = () => {
          window.removeEventListener("pointermove", onMove);
          window.removeEventListener("pointerup", onUp);
          window.removeEventListener("pointercancel", onCancel);
        };
      },
      [measureLiveColumnWidths, readOnly, runMutation],
    );

    // ---- Pointer-Event Drag-and-Drop: Row Reordering (Click = Menu, Drag = Move) ----
    const handleRowGutterPointerDown = useCallback(
      (rowIdx: number, e: React.PointerEvent<HTMLButtonElement>) => {
        if (readOnly || e.button !== 0) return;
        e.preventDefault();
        e.stopPropagation();

        const anchorRect = e.currentTarget.getBoundingClientRect();
        const startX = e.clientX;
        const startY = e.clientY;
        let didDrag = false;
        let latestTarget: TableDragState | null = null;

        const curData = latestDataRef.current;
        const rowCells = curData.rows[rowIdx] ?? [];
        const firstNonEmpty = rowCells
          .map((c) => stripInlineFormattingToPlainText(c).trim())
          .find((s) => s.length > 0);
        const previewLabel = firstNonEmpty || t("editor.table.rowLabel", { num: rowIdx + 1 });

        const cleanup = () => {
          window.removeEventListener("pointermove", onPointerMove, true);
          window.removeEventListener("pointerup", onPointerUp, true);
          window.removeEventListener("pointercancel", onCancel, true);
          window.removeEventListener("blur", onCancel);
          document.body.classList.remove("is-dragging-blocks");
          dragCleanupRef.current = null;
        };

        const computeState = (clientX: number, clientY: number): TableDragState | null => {
          const count = latestDataRef.current.rows.length;
          if (count <= 1) return null;
          const rects = [];
          for (let i = 0; i < count; i++) {
            const el = rowRefs.current[i];
            if (!el) return null;
            const r = el.getBoundingClientRect();
            rects.push({ start: r.top, end: r.bottom });
          }
          const target = computeLinearDropTarget(clientY, rects, rowIdx);
          if (!target) return null;
          const frameRect = frameRef.current?.getBoundingClientRect();
          return {
            kind: "row",
            fromIdx: rowIdx,
            insertIndex: target.insertIndex,
            isNoOp: target.isNoOp,
            indicatorY: target.indicatorPos,
            indicatorLeft: Math.round(frameRect?.left ?? 0),
            indicatorWidth: Math.max(80, Math.round(frameRect?.width ?? 240)),
            pointerX: clientX,
            pointerY: clientY,
            previewLabel,
          };
        };

        const onPointerMove = (ev: PointerEvent) => {
          if (latestDataRef.current.rows.length <= 1) return;
          if (!didDrag) {
            if (Math.hypot(ev.clientX - startX, ev.clientY - startY) < 4) return;
            didDrag = true;
            commitActiveDraft();
            suppressBlurCommitRef.current = true;
            setEditingState(null, "");
            setMenu(null);
            document.body.classList.add("is-dragging-blocks");
          }
          ev.preventDefault();
          const next = computeState(ev.clientX, ev.clientY);
          latestTarget = next;
          setDragState(next);
        };

        const onPointerUp = () => {
          cleanup();
          if (didDrag) {
            setDragState(null);
            if (latestTarget && latestTarget.kind === "row" && !latestTarget.isNoOp) {
              const targetInsert = latestTarget.insertIndex;
              runMutation((cur) => reorderRow(cur, rowIdx, targetInsert), {
                nextFocus: null,
                updateSort: () => null,
              });
            }
          } else {
            commitActiveDraft();
            setMenu((prev) =>
              prev?.kind === "row" && prev.row === rowIdx
                ? null
                : { kind: "row", row: rowIdx, x: anchorRect.right + 4, y: anchorRect.top },
            );
          }
        };

        const onCancel = () => {
          cleanup();
          setDragState(null);
        };

        dragCleanupRef.current?.();
        dragCleanupRef.current = cleanup;
        window.addEventListener("pointermove", onPointerMove, true);
        window.addEventListener("pointerup", onPointerUp, true);
        window.addEventListener("pointercancel", onCancel, true);
        window.addEventListener("blur", onCancel);
      },
      [commitActiveDraft, readOnly, runMutation, setEditingState, t],
    );

    // ---- Pointer-Event Drag-and-Drop: Column Reordering (Drag Header or ⋮⋮ Handle) ----
    const startColumnPointerInteraction = useCallback(
      (
        colIdx: number,
        e: React.PointerEvent<HTMLElement>,
        source: "handle" | "header",
      ) => {
        if (readOnly || e.button !== 0) return;

        if (source === "header") {
          const target = e.target as HTMLElement | null;
          if (target?.closest("a, button, .pm-table-col-resize, .pm-table-th-overlay")) {
            return;
          }
          const cur = activeCellRef.current;
          if (cur && cur.row === -1 && cur.col === colIdx) {
            // Already editing this header — let native textarea selection & caret work
            return;
          }
        }

        e.preventDefault();
        e.stopPropagation();

        const anchorRect = e.currentTarget.getBoundingClientRect();
        const startX = e.clientX;
        const startY = e.clientY;
        const dragThreshold = source === "handle" ? 4 : 6;
        let didDrag = false;
        let latestTarget: TableDragState | null = null;

        const rawHeader = latestDataRef.current.headers[colIdx] ?? "";
        const previewLabel =
          stripInlineFormattingToPlainText(rawHeader).trim() || `Column ${colIdx + 1}`;

        const cleanup = () => {
          window.removeEventListener("pointermove", onPointerMove, true);
          window.removeEventListener("pointerup", onPointerUp, true);
          window.removeEventListener("pointercancel", onCancel, true);
          window.removeEventListener("blur", onCancel);
          document.body.classList.remove("is-dragging-blocks");
          dragCleanupRef.current = null;
        };

        const computeState = (clientX: number, clientY: number): TableDragState | null => {
          const count = latestDataRef.current.headers.length;
          if (count <= 1) return null;
          const rects = [];
          for (let i = 0; i < count; i++) {
            const el = headerCellRefs.current[i];
            if (!el) return null;
            const r = el.getBoundingClientRect();
            rects.push({ start: r.left, end: r.right });
          }
          const target = computeLinearDropTarget(clientX, rects, colIdx);
          if (!target) return null;
          const frameRect = frameRef.current?.getBoundingClientRect();
          return {
            kind: "col",
            fromIdx: colIdx,
            insertIndex: target.insertIndex,
            isNoOp: target.isNoOp,
            indicatorX: target.indicatorPos,
            indicatorTop: Math.round(frameRect?.top ?? 0),
            indicatorHeight: Math.max(60, Math.round(frameRect?.height ?? 120)),
            pointerX: clientX,
            pointerY: clientY,
            previewLabel,
          };
        };

        const onPointerMove = (ev: PointerEvent) => {
          if (latestDataRef.current.headers.length <= 1) return;
          if (!didDrag) {
            if (Math.hypot(ev.clientX - startX, ev.clientY - startY) < dragThreshold) return;
            didDrag = true;
            commitActiveDraft();
            suppressBlurCommitRef.current = true;
            setEditingState(null, "");
            setMenu(null);
            document.body.classList.add("is-dragging-blocks");
          }
          ev.preventDefault();
          const next = computeState(ev.clientX, ev.clientY);
          latestTarget = next;
          setDragState(next);
        };

        const onPointerUp = () => {
          cleanup();
          if (didDrag) {
            setDragState(null);
            if (latestTarget && latestTarget.kind === "col" && !latestTarget.isNoOp) {
              const targetInsert = latestTarget.insertIndex;
              runMutation((cur) => reorderColumn(cur, colIdx, targetInsert), {
                nextFocus: null,
                updateSort: (prev) => remapSortStateOnColReorder(prev, colIdx, targetInsert),
              });
            }
          } else if (source === "handle") {
            commitActiveDraft();
            setMenu((prev) =>
              prev?.kind === "column" && prev.col === colIdx
                ? null
                : { kind: "column", col: colIdx, x: anchorRect.left, y: anchorRect.bottom + 4 },
            );
          } else {
            setMenu(null);
            enterCell({ row: -1, col: colIdx });
          }
        };

        const onCancel = () => {
          cleanup();
          setDragState(null);
        };

        dragCleanupRef.current?.();
        dragCleanupRef.current = cleanup;
        window.addEventListener("pointermove", onPointerMove, true);
        window.addEventListener("pointerup", onPointerUp, true);
        window.addEventListener("pointercancel", onCancel, true);
        window.addEventListener("blur", onCancel);
      },
      [commitActiveDraft, enterCell, readOnly, runMutation, setEditingState],
    );

    // ---- Column Resize Drag (60fps local state -> single commit on pointerup) ----
    const handleStartColumnResize = useCallback(
      (colIdx: number, e: React.PointerEvent<HTMLDivElement>) => {
        if (readOnly || e.button !== 0) return;
        e.preventDefault();
        e.stopPropagation();
        setMenu(null);

        const curCount = latestDataRef.current.headers.length;
        const measured: number[] = [];
        for (let i = 0; i < curCount; i++) {
          const rect = headerCellRefs.current[i]?.getBoundingClientRect();
          measured.push(clampTableColWidth(rect?.width ?? 160));
        }

        const startX = e.clientX;
        const startColW = measured[colIdx];
        let latestWidth = startColW;
        setResizingColIdx(colIdx);
        setLiveResizeWidths(measured);

        const onMove = (ev: PointerEvent) => {
          latestWidth = clampTableColWidth(startColW + (ev.clientX - startX));
          const next = measured.slice();
          next[colIdx] = latestWidth;
          setLiveResizeWidths(next);
        };

        const finish = (commit: boolean) => {
          window.removeEventListener("pointermove", onMove);
          window.removeEventListener("pointerup", onUp);
          window.removeEventListener("pointercancel", onCancel);
          resizeCleanupRef.current = null;
          setResizingColIdx(null);
          setLiveResizeWidths(null);
          if (commit) {
            runMutation((cur) => setColumnWidth(cur, colIdx, latestWidth, measured), {
              closeMenu: false,
            });
          }
        };

        const onUp = () => finish(true);
        const onCancel = () => finish(false);

        resizeCleanupRef.current?.();
        window.addEventListener("pointermove", onMove);
        window.addEventListener("pointerup", onUp);
        window.addEventListener("pointercancel", onCancel);
        resizeCleanupRef.current = () => {
          window.removeEventListener("pointermove", onMove);
          window.removeEventListener("pointerup", onUp);
          window.removeEventListener("pointercancel", onCancel);
        };
      },
      [readOnly, runMutation],
    );

    // ---- Keyboard Navigation inside active cell textarea ----
    const handleCellKeyDown = useCallback(
      (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
        if (e.nativeEvent.isComposing || e.keyCode === 229 || isComposingRef.current) {
          return;
        }
        const cur = activeCellRef.current;
        if (!cur) return;

        if (e.key === "Escape") {
          e.preventDefault();
          e.stopPropagation();
          exitEditing(false);
          return;
        }

        const navigate = (
          intent: "tab_next" | "tab_prev" | "enter_down" | "arrow_up" | "arrow_down",
        ) => {
          const data = latestDataRef.current;
          const action = resolveCellNavigation(cur, data.rows.length, data.headers.length, intent);
          if (action.kind === "exit") {
            exitEditing(true);
          } else if (action.kind === "append_row_and_focus") {
            const newRowIdx = data.rows.length;
            runMutation((curr) => insertRowAt(curr, curr.rows.length), {
              nextFocus: { row: newRowIdx, col: action.col },
              updateSort: () => null,
            });
          } else {
            if (action.coord.row !== cur.row || action.coord.col !== cur.col) {
              enterCell(action.coord);
            }
          }
        };

        if (e.key === "Tab") {
          e.preventDefault();
          e.stopPropagation();
          navigate(e.shiftKey ? "tab_prev" : "tab_next");
          return;
        }

        if (e.key === "Enter" && !e.shiftKey) {
          e.preventDefault();
          e.stopPropagation();
          navigate("enter_down");
          return;
        }

        const el = e.currentTarget;
        if (e.key === "ArrowUp" && !e.shiftKey && !e.altKey && !e.ctrlKey && !e.metaKey) {
          if (el.selectionStart === 0 && el.selectionEnd === 0) {
            e.preventDefault();
            e.stopPropagation();
            navigate("arrow_up");
          }
          return;
        }

        if (e.key === "ArrowDown" && !e.shiftKey && !e.altKey && !e.ctrlKey && !e.metaKey) {
          if (el.selectionStart === el.value.length && el.selectionEnd === el.value.length) {
            e.preventDefault();
            e.stopPropagation();
            navigate("arrow_down");
          }
        }
      },
      [enterCell, exitEditing, runMutation],
    );

    const handleBodyCellMouseDown = useCallback(
      (row: number, col: number, e: React.MouseEvent<HTMLTableCellElement>) => {
        if (readOnly || e.button !== 0) return;
        const target = e.target as HTMLElement | null;
        if (target?.closest("a, button")) {
          return;
        }
        const cur = activeCellRef.current;
        if (cur && cur.row === row && cur.col === col) {
          return;
        }
        e.preventDefault();
        setMenu(null);
        enterCell({ row, col });
      },
      [enterCell, readOnly],
    );

    const handleCellContextMenu = useCallback(
      (row: number, col: number, e: React.MouseEvent<HTMLTableCellElement>) => {
        if (readOnly) return;
        e.preventDefault();
        e.stopPropagation();
        commitActiveDraft();
        if (row === -1) {
          setMenu({ kind: "column", col, x: e.clientX, y: e.clientY });
        } else {
          setMenu({ kind: "cell", row, col, x: e.clientX, y: e.clientY });
        }
      },
      [commitActiveDraft, readOnly],
    );

    const handleCopyMarkdown = useCallback(() => {
      const data = getEffectiveData();
      const md = formatMarkdownTable(data.headers, data.alignments, data.rows);
      navigator.clipboard?.writeText(md).catch(() => {});
      setCopied(true);
      if (copiedTimerRef.current !== null) window.clearTimeout(copiedTimerRef.current);
      copiedTimerRef.current = window.setTimeout(() => {
        copiedTimerRef.current = null;
        setCopied(false);
      }, 1500);
    }, [getEffectiveData]);

    // ---- Computed Fixed-Layout Geometry (Supports both Fit-Content & Full-Width with Zero Jitter) ----
    const gutterWidth = readOnly ? 0 : ROW_GUTTER_WIDTH;
    const autoEstimatedWidths = useMemo(
      () => estimateAutoColumnWidths(tableData),
      [tableData],
    );
    const hasCustomWidths = (liveResizeWidths ?? tableData.colWidths).length === colCount;
    const useFullWidthFill = tableData.fitMode === "full" && !hasCustomWidths;
    const resolvedColWidths = useMemo<number[] | null>(() => {
      if (liveResizeWidths && liveResizeWidths.length === colCount) return liveResizeWidths;
      if (tableData.colWidths.length === colCount) return tableData.colWidths;
      if (tableData.fitMode === "full") return null;
      return autoEstimatedWidths;
    }, [autoEstimatedWidths, colCount, liveResizeWidths, tableData.colWidths, tableData.fitMode]);

    const totalFixedWidth = resolvedColWidths
      ? gutterWidth + resolvedColWidths.reduce((sum, w) => sum + w, 0)
      : 0;
    const minFullTableWidth = gutterWidth + colCount * FULL_MODE_COL_MIN_WIDTH;
    const requiredTableWidth = resolvedColWidths ? totalFixedWidth : minFullTableWidth;
    const isScrollable = containerWidth > 0 && requiredTableWidth > containerWidth - 2;

    const tableStyle: React.CSSProperties = resolvedColWidths
      ? { width: `${totalFixedWidth}px`, minWidth: `${totalFixedWidth}px` }
      : isScrollable
        ? { width: "100%", minWidth: `${minFullTableWidth}px` }
        : { width: "100%" };

    const isCardActive =
      activeCell !== null ||
      menu !== null ||
      dragState !== null ||
      resizingColIdx !== null ||
      tableWidthDrag !== null;

    const renderCellBody = (
      row: number,
      col: number,
      value: string,
      align: TableColumnAlign,
      isHeader: boolean,
    ) => {
      const isEditing = activeCell?.row === row && activeCell?.col === col;
      if (isEditing) {
        const sizerContent =
          draft.length === 0 ? "\u00A0" : draft.endsWith("\n") ? `${draft}\u00A0` : draft;
        return (
          <div className="pm-table-cell-editor-grid">
            <div
              className={`pm-table-cell-sizer${isHeader ? " header" : ""}`}
              style={{ textAlign: align }}
              aria-hidden="true"
            >
              {sizerContent}
            </div>
            <textarea
              ref={textareaRef}
              rows={1}
              cols={1}
              className={`pm-table-cell-textarea${isHeader ? " header" : ""}`}
              style={{ textAlign: align }}
              value={draft}
              onChange={(e) => {
                draftRef.current = e.target.value;
                setDraft(e.target.value);
              }}
              onCompositionStart={() => {
                isComposingRef.current = true;
              }}
              onCompositionEnd={() => {
                isComposingRef.current = false;
              }}
              onBlur={() => {
                if (suppressBlurCommitRef.current) {
                  suppressBlurCommitRef.current = false;
                  return;
                }
                if (activeCellRef.current?.row === row && activeCellRef.current?.col === col) {
                  commitActiveDraft();
                  setEditingState(null, "");
                }
              }}
              onKeyDown={handleCellKeyDown}
            />
          </div>
        );
      }

      return (
        <div
          className={`pm-table-cell-display${isHeader ? " header" : ""}`}
          style={{ textAlign: align }}
        >
          {value ? (
            renderCellRichInline(value, tags, onOpenObject)
          ) : (
            <span className="pm-table-placeholder">
              {isHeader ? `Column ${col + 1}` : "\u00A0"}
            </span>
          )}
        </div>
      );
    };

    const renderColumnMenuItems = (colIdx: number) => {
      const align = tableData.alignments[colIdx] ?? "left";
      const isSortedAsc = sortState?.col === colIdx && sortState.dir === "asc";
      const isSortedDesc = sortState?.col === colIdx && sortState.dir === "desc";
      const isAutoActive = tableData.fitMode === "auto" && tableData.colWidths.length === 0;
      const isFullActive = tableData.fitMode === "full" && tableData.colWidths.length === 0;

      return (
        <>
          <button
            type="button"
            className="cap-block-menu-row"
            onClick={() => handleSortColumn(colIdx, "asc")}
          >
            <span className="cap-block-menu-icon">
              <ArrowUp size={13.5} />
            </span>
            <span className="cap-block-menu-label">{t("editor.table.sortAsc")}</span>
            {isSortedAsc && <Check size={13} style={{ color: "var(--text-primary)", flexShrink: 0 }} />}
          </button>
          <button
            type="button"
            className="cap-block-menu-row"
            onClick={() => handleSortColumn(colIdx, "desc")}
          >
            <span className="cap-block-menu-icon">
              <ArrowDown size={13.5} />
            </span>
            <span className="cap-block-menu-label">{t("editor.table.sortDesc")}</span>
            {isSortedDesc && <Check size={13} style={{ color: "var(--text-primary)", flexShrink: 0 }} />}
          </button>

          <div className="pm-table-menu-divider" />

          <button
            type="button"
            className="cap-block-menu-row"
            onClick={() => handleInsertColumnAt(colIdx)}
          >
            <span className="cap-block-menu-icon">
              <Plus size={13.5} />
            </span>
            <span className="cap-block-menu-label">{t("editor.table.insertColLeft")}</span>
          </button>
          <button
            type="button"
            className="cap-block-menu-row"
            onClick={() => handleInsertColumnAt(colIdx + 1)}
          >
            <span className="cap-block-menu-icon">
              <Plus size={13.5} />
            </span>
            <span className="cap-block-menu-label">{t("editor.table.insertColRight")}</span>
          </button>

          <div className="pm-table-menu-divider" />

          <div className="pm-table-menu-align-row">
            <span className="pm-table-menu-align-label">{t("editor.table.alignLabel")}</span>
            <div className="segmented">
              {(["left", "center", "right"] as const).map((al) => (
                <button
                  key={al}
                  type="button"
                  className={`seg-btn ${align === al ? "active" : ""}`}
                  style={{ height: 22, padding: "0 7px" }}
                  title={
                    al === "left"
                      ? t("editor.table.alignLeft")
                      : al === "center"
                        ? t("editor.table.alignCenter")
                        : t("editor.table.alignRight")
                  }
                  onClick={() => handleSetAlign(colIdx, al)}
                >
                  {al === "left" ? (
                    <AlignLeft size={12} />
                  ) : al === "center" ? (
                    <AlignCenter size={12} />
                  ) : (
                    <AlignRight size={12} />
                  )}
                </button>
              ))}
            </div>
          </div>

          <div className="pm-table-menu-divider" />

          <button
            type="button"
            className="cap-block-menu-row"
            disabled={colIdx <= 0}
            onClick={() => handleMoveColumn(colIdx, -1)}
          >
            <span className="cap-block-menu-icon">
              <ArrowLeft size={13.5} />
            </span>
            <span className="cap-block-menu-label">{t("editor.table.moveColLeft")}</span>
          </button>
          <button
            type="button"
            className="cap-block-menu-row"
            disabled={colIdx >= colCount - 1}
            onClick={() => handleMoveColumn(colIdx, 1)}
          >
            <span className="cap-block-menu-icon">
              <ArrowRight size={13.5} />
            </span>
            <span className="cap-block-menu-label">{t("editor.table.moveColRight")}</span>
          </button>

          <div className="pm-table-menu-divider" />

          <button
            type="button"
            className="cap-block-menu-row"
            onClick={() => handleSetFitMode("auto")}
          >
            <span className="cap-block-menu-icon">
              <Minimize2 size={13} />
            </span>
            <span className="cap-block-menu-label">{t("editor.table.fitAuto")}</span>
            {isAutoActive && <Check size={13} style={{ color: "var(--text-primary)", flexShrink: 0 }} />}
          </button>
          {colCount > 1 && (
            <button
              type="button"
              className="cap-block-menu-row"
              onClick={handleEqualizeColumns}
            >
              <span className="cap-block-menu-icon">
                <EqualColumnsIcon size={13} />
              </span>
              <span className="cap-block-menu-label">{t("editor.table.equalizeCols")}</span>
            </button>
          )}
          <button
            type="button"
            className="cap-block-menu-row"
            onClick={() => handleSetFitMode("full")}
          >
            <span className="cap-block-menu-icon">
              <Maximize2 size={13} />
            </span>
            <span className="cap-block-menu-label">{t("editor.table.fitFull")}</span>
            {isFullActive && <Check size={13} style={{ color: "var(--text-primary)", flexShrink: 0 }} />}
          </button>

          {tableData.colWidths.length === colCount && (
            <button
              type="button"
              className="cap-block-menu-row"
              onClick={handleResetColWidths}
            >
              <span className="cap-block-menu-icon">
                <RotateCcw size={13} />
              </span>
              <span className="cap-block-menu-label">{t("editor.table.resetColWidths")}</span>
            </button>
          )}

          <div className="pm-table-menu-divider" />

          <button
            type="button"
            className="cap-block-menu-row is-danger"
            disabled={colCount <= 1}
            onClick={() => handleDeleteColumn(colIdx)}
          >
            <span className="cap-block-menu-icon danger-icon">
              <Trash2 size={13.5} />
            </span>
            <span className="cap-block-menu-label">{t("editor.table.deleteCol")}</span>
          </button>
        </>
      );
    };

    const renderRowMenuItems = (rowIdx: number) => (
      <>
        <button
          type="button"
          className="cap-block-menu-row"
          onClick={() => handleInsertRowAt(rowIdx, 0)}
        >
          <span className="cap-block-menu-icon">
            <Plus size={13.5} />
          </span>
          <span className="cap-block-menu-label">{t("editor.table.insertRowAbove")}</span>
        </button>
        <button
          type="button"
          className="cap-block-menu-row"
          onClick={() => handleInsertRowAt(rowIdx + 1, 0)}
        >
          <span className="cap-block-menu-icon">
            <Plus size={13.5} />
          </span>
          <span className="cap-block-menu-label">{t("editor.table.insertRowBelow")}</span>
        </button>
        <button
          type="button"
          className="cap-block-menu-row"
          onClick={() => handleDuplicateRow(rowIdx)}
        >
          <span className="cap-block-menu-icon">
            <Copy size={13} />
          </span>
          <span className="cap-block-menu-label">{t("editor.table.duplicateRow")}</span>
        </button>

        <div className="pm-table-menu-divider" />

        <button
          type="button"
          className="cap-block-menu-row"
          disabled={rowIdx <= 0}
          onClick={() => handleMoveRow(rowIdx, -1)}
        >
          <span className="cap-block-menu-icon">
            <ArrowUp size={13.5} />
          </span>
          <span className="cap-block-menu-label">{t("editor.table.moveRowUp")}</span>
        </button>
        <button
          type="button"
          className="cap-block-menu-row"
          disabled={rowIdx >= rowCount - 1}
          onClick={() => handleMoveRow(rowIdx, 1)}
        >
          <span className="cap-block-menu-icon">
            <ArrowDown size={13.5} />
          </span>
          <span className="cap-block-menu-label">{t("editor.table.moveRowDown")}</span>
        </button>

        <div className="pm-table-menu-divider" />

        <button
          type="button"
          className="cap-block-menu-row is-danger"
          onClick={() => handleDeleteRow(rowIdx)}
        >
          <span className="cap-block-menu-icon danger-icon">
            <Trash2 size={13.5} />
          </span>
          <span className="cap-block-menu-label">
            {rowCount <= 1 ? t("editor.table.clearRow") : t("editor.table.deleteRow")}
          </span>
        </button>
      </>
    );

    return (
      <div
        ref={cardRef}
        className={`table-block-card${isCardActive ? " is-active" : ""}${
          resizingColIdx !== null || tableWidthDrag !== null ? " is-resizing-col" : ""
        }${dragState ? " is-dragging" : ""}`}
      >
        <div
          className={`table-block-frame-wrap${useFullWidthFill ? " is-fit-full" : " is-fit-content"}`}
        >
          <div ref={frameRef} className="table-block-frame">
            <div className={`table-block-scroll${isScrollable ? " is-scrollable" : ""}`}>
              <table
                className={`pm-markdown-table${readOnly ? " is-readonly" : ""}`}
                style={tableStyle}
              >
              <colgroup>
                {!readOnly && <col style={{ width: `${ROW_GUTTER_WIDTH}px` }} />}
                {tableData.headers.map((_, colIdx) => (
                  <col
                    key={colIdx}
                    style={
                      resolvedColWidths
                        ? { width: `${resolvedColWidths[colIdx]}px` }
                        : undefined
                    }
                  />
                ))}
              </colgroup>

              <thead>
                <tr>
                  {!readOnly && <th className="pm-table-gutter-th" aria-hidden="true" />}
                  {tableData.headers.map((h, colIdx) => {
                    const align = tableData.alignments[colIdx] ?? "left";
                    const isEditing = activeCell?.row === -1 && activeCell?.col === colIdx;
                    const isColMenuOpen =
                      (menu?.kind === "column" || menu?.kind === "cell") && menu.col === colIdx;
                    const isSorted = sortState?.col === colIdx;
                    const isDraggingCol = dragState?.kind === "col" && dragState.fromIdx === colIdx;

                    return (
                      <th
                        key={colIdx}
                        ref={(el) => {
                          headerCellRefs.current[colIdx] = el;
                        }}
                        className={`pm-table-th${isEditing ? " is-editing" : ""}${
                          isColMenuOpen ? " is-menu-open" : ""
                        }${isSorted ? " is-sorted" : ""}${
                          isDraggingCol ? " is-dragging-source" : ""
                        }`}
                        onPointerDown={(e) => startColumnPointerInteraction(colIdx, e, "header")}
                        onContextMenu={(e) => handleCellContextMenu(-1, colIdx, e)}
                      >
                        <div className="pm-table-cell-box">
                          {renderCellBody(-1, colIdx, h, align, true)}
                        </div>

                        {!readOnly && !isEditing && (
                          <div className={`pm-table-th-overlay${isSorted ? " has-sort" : ""}`}>
                            <button
                              type="button"
                              className={`pm-table-mini-btn pm-table-sort-btn${isSorted ? " active" : ""}`}
                              title={t("editor.table.sortColumn")}
                              onMouseDown={(e) => {
                                e.preventDefault();
                                e.stopPropagation();
                              }}
                              onPointerDown={(e) => e.stopPropagation()}
                              onClick={(e) => {
                                e.stopPropagation();
                                handleToggleHeaderSort(colIdx);
                              }}
                            >
                              {isSorted && sortState?.dir === "asc" ? (
                                <ArrowUp size={11.5} />
                              ) : isSorted && sortState?.dir === "desc" ? (
                                <ArrowDown size={11.5} />
                              ) : (
                                <ArrowUpDown size={11.5} />
                              )}
                            </button>
                            <button
                              type="button"
                              className="pm-table-mini-btn pm-table-col-menu-btn pm-table-drag-handle"
                              title={t("editor.table.dragColHint")}
                              onPointerDown={(e) =>
                                startColumnPointerInteraction(colIdx, e, "handle")
                              }
                            >
                              <CapacitiesSixDotsIcon
                                size={12.5}
                                style={{ transform: "rotate(90deg)" }}
                              />
                            </button>
                          </div>
                        )}

                        {!readOnly && (
                          <div
                            className={`pm-table-col-resize${resizingColIdx === colIdx ? " active" : ""}`}
                            title={t("editor.table.resizeColHint")}
                            onPointerDown={(e) => handleStartColumnResize(colIdx, e)}
                            onDoubleClick={(e) => {
                              e.preventDefault();
                              e.stopPropagation();
                              handleResetColWidths();
                            }}
                          />
                        )}
                      </th>
                    );
                  })}
                </tr>
              </thead>

              <tbody>
                {tableData.rows.map((row, rowIdx) => {
                  const isRowMenuOpen =
                    (menu?.kind === "row" || menu?.kind === "cell") && menu.row === rowIdx;
                  const isActiveRow = activeCell?.row === rowIdx;
                  const isDraggingRow = dragState?.kind === "row" && dragState.fromIdx === rowIdx;

                  return (
                    <tr
                      key={rowIdx}
                      ref={(el) => {
                        rowRefs.current[rowIdx] = el;
                      }}
                      className={`${isRowMenuOpen ? "is-row-menu-open" : ""}${
                        isActiveRow ? " is-row-active" : ""
                      }${isDraggingRow ? " is-dragging-source" : ""}`}
                    >
                      {!readOnly && (
                        <td className="pm-table-row-gutter">
                          <button
                            type="button"
                            className="pm-table-row-gutter-btn"
                            title={t("editor.table.dragRowHint")}
                            onPointerDown={(e) => handleRowGutterPointerDown(rowIdx, e)}
                          >
                            <span className="pm-table-row-num">{rowIdx + 1}</span>
                            <span className="pm-table-row-dots" aria-hidden="true">
                              <CapacitiesSixDotsIcon size={12.5} />
                            </span>
                          </button>

                          {rowIdx < rowCount - 1 && (
                            <button
                              type="button"
                              className="pm-table-row-insert-dot"
                              title={t("editor.table.insertRowBelow")}
                              onMouseDown={(e) => {
                                e.preventDefault();
                                e.stopPropagation();
                              }}
                              onPointerDown={(e) => e.stopPropagation()}
                              onClick={(e) => {
                                e.stopPropagation();
                                handleInsertRowAt(rowIdx + 1, 0);
                              }}
                            >
                              <Plus size={9.5} />
                            </button>
                          )}
                        </td>
                      )}

                      {tableData.headers.map((_, colIdx) => {
                        const align = tableData.alignments[colIdx] ?? "left";
                        const val = row[colIdx] ?? "";
                        const isEditing = activeCell?.row === rowIdx && activeCell?.col === colIdx;
                        const isDraggingCol =
                          dragState?.kind === "col" && dragState.fromIdx === colIdx;
                        return (
                          <td
                            key={colIdx}
                            className={`pm-table-td${isEditing ? " is-editing" : ""}${
                              isDraggingCol ? " is-dragging-source" : ""
                            }`}
                            onMouseDown={(e) => handleBodyCellMouseDown(rowIdx, colIdx, e)}
                            onContextMenu={(e) => handleCellContextMenu(rowIdx, colIdx, e)}
                          >
                            <div className="pm-table-cell-box">
                              {renderCellBody(rowIdx, colIdx, val, align, false)}
                            </div>
                          </td>
                        );
                      })}
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
          </div>

          {!readOnly && (
            <div
              className={`pm-table-frame-resize${tableWidthDrag ? " active" : ""}`}
              title={t("editor.table.resizeTableWidthHint")}
              onPointerDown={handleStartTableWidthResize}
              onDoubleClick={(e) => {
                e.preventDefault();
                e.stopPropagation();
                handleEqualizeColumns();
              }}
            >
              <span className="pm-table-frame-resize-pill" aria-hidden="true" />
            </div>
          )}
        </div>

        {!readOnly && (
          <div className="table-block-actions-bar">
            <div className="table-block-actions-group">
              <button
                type="button"
                className="btn btn-sm btn-ghost pm-table-bar-btn"
                onMouseDown={(e) => e.preventDefault()}
                onClick={() => handleInsertRowAt(rowCount, 0)}
              >
                <Plus size={11.5} /> {t("editor.table.addRow")}
              </button>
              <button
                type="button"
                className="btn btn-sm btn-ghost pm-table-bar-btn"
                onMouseDown={(e) => e.preventDefault()}
                onClick={() => handleInsertColumnAt(colCount)}
              >
                <Plus size={11.5} /> {t("editor.table.addCol")}
              </button>
              <span className="pm-table-bar-sep" aria-hidden="true" />
              {colCount > 1 && (
                <button
                  type="button"
                  className="btn btn-sm btn-ghost pm-table-bar-btn"
                  title={t("editor.table.equalizeCols")}
                  onMouseDown={(e) => e.preventDefault()}
                  onClick={handleEqualizeColumns}
                >
                  <EqualColumnsIcon size={11.5} />
                  <span>{t("editor.table.equalizeColsShort")}</span>
                </button>
              )}
              <button
                type="button"
                className="btn btn-sm btn-ghost pm-table-bar-btn"
                title={useFullWidthFill ? t("editor.table.fitAuto") : t("editor.table.fitFull")}
                onMouseDown={(e) => e.preventDefault()}
                onClick={() => handleSetFitMode(useFullWidthFill ? "auto" : "full")}
              >
                {useFullWidthFill ? <Minimize2 size={11} /> : <Maximize2 size={11} />}
                <span>
                  {useFullWidthFill
                    ? t("editor.table.fitAutoShort")
                    : t("editor.table.fitFullShort")}
                </span>
              </button>
              <button
                type="button"
                className="btn btn-sm btn-ghost pm-table-bar-btn"
                onMouseDown={(e) => e.preventDefault()}
                onClick={handleCopyMarkdown}
              >
                {copied ? (
                  <Check size={11.5} style={{ color: "var(--success)" }} />
                ) : (
                  <Copy size={11.5} />
                )}
                <span>{copied ? t("common.copied") : t("common.copy")}</span>
              </button>
              <span className="pm-table-meta-badge">
                {rowCount} × {colCount}
              </span>
            </div>
          </div>
        )}

        {menu && !readOnly && (
          <TablePopupMenu x={menu.x} y={menu.y} onClose={() => setMenu(null)}>
            {menu.kind === "column" && renderColumnMenuItems(menu.col)}
            {menu.kind === "row" && renderRowMenuItems(menu.row)}
            {menu.kind === "cell" && (
              <>
                <div className="pm-table-menu-section">{t("editor.table.sectionRow")}</div>
                {renderRowMenuItems(menu.row)}
                <div className="pm-table-menu-divider" />
                <div className="pm-table-menu-section">{t("editor.table.sectionCol")}</div>
                {renderColumnMenuItems(menu.col)}
              </>
            )}
          </TablePopupMenu>
        )}

        {tableWidthDrag &&
          createPortal(
            <div
              className="pm-table-resize-badge"
              aria-hidden="true"
              style={{
                left: tableWidthDrag.pointerX + 12,
                top: tableWidthDrag.pointerY - 12,
              }}
            >
              {tableWidthDrag.totalWidth}px
            </div>,
            document.body,
          )}

        {dragState &&
          createPortal(
            <>
              {!dragState.isNoOp && dragState.kind === "row" && (
                <div
                  className="pm-table-drop-indicator-h"
                  aria-hidden="true"
                  style={{
                    top: dragState.indicatorY,
                    left: dragState.indicatorLeft,
                    width: dragState.indicatorWidth,
                  }}
                />
              )}
              {!dragState.isNoOp && dragState.kind === "col" && (
                <div
                  className="pm-table-drop-indicator-v"
                  aria-hidden="true"
                  style={{
                    left: dragState.indicatorX,
                    top: dragState.indicatorTop,
                    height: dragState.indicatorHeight,
                  }}
                />
              )}
              <div
                className="block-drag-ghost"
                aria-hidden="true"
                style={{
                  left: dragState.pointerX + 14,
                  top: dragState.pointerY - 14,
                }}
              >
                <CapacitiesSixDotsIcon
                  size={13}
                  style={{
                    color: "var(--text-muted)",
                    flexShrink: 0,
                    transform: dragState.kind === "col" ? "rotate(90deg)" : undefined,
                  }}
                />
                <span className="block-drag-ghost-text">{dragState.previewLabel}</span>
              </div>
            </>,
            document.body,
          )}
      </div>
    );
  },
);
TableBlockCard.displayName = "TableBlockCard";
