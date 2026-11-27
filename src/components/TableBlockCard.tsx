import React, { useCallback, useEffect, useRef, useState } from "react";
import {
  AlignCenter,
  AlignLeft,
  AlignRight,
  Check,
  Copy,
  FileText,
  Plus,
  Trash2,
} from "lucide-react";
import { api } from "../api/client";
import { useI18n } from "../i18n";
import type { Tag } from "../types/models";
import { getTagBadgeStyle } from "../utils/palette";
import { sanitizeLinkHref, type TableColumnAlign } from "../editor/schema";
import { formatMarkdownTable } from "../editor/serializer";

export interface TableBlockCardProps {
  headers: string[];
  alignments: TableColumnAlign[];
  rows: string[][];
  tags?: Tag[];
  readOnly?: boolean;
  onChange: (next: {
    headers: string[];
    alignments: TableColumnAlign[];
    rows: string[][];
  }) => void;
  onOpenObject?: (objectId: string, opts?: { newTab?: boolean; sidePanel?: boolean }) => void;
}

const CELL_TOKEN_RE =
  /(@\[\[([^|\]]+)\|([^\]]+)\]\]|\[([^\]\n]+)\]\((https?:\/\/[^\s)]+)\)|https?:\/\/[^\s<>"'`)\]]+|`([^`\n]+)`|\*\*\*((?:(?!\*\*\*)[^\n])+)\*\*\*|\*\*((?:(?!\*\*)[^\n])+)\*\*|~~((?:(?!~~)[^\n])+)~~|==((?:(?!==)[^\n])+)==|(?<!\*)\*((?:(?!\*)[^\n])+)\*(?!\*)|(?:^|(?<=[\s。、！？（）()\[\]「」『』【】〈〉《》]))#([a-zA-Z0-9_\-\u3040-\u30ff\u3400-\u9fff]+))/g;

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
      out.push(
        <strong key={`bi_${k++}`}>
          <em>{renderCellRichInline(m[7], tags, onOpenObject, depth + 1)}</em>
        </strong>,
      );
    } else if (m[8] !== undefined) {
      out.push(<strong key={`b_${k++}`}>{renderCellRichInline(m[8], tags, onOpenObject, depth + 1)}</strong>);
    } else if (m[9] !== undefined) {
      out.push(<del key={`s_${k++}`}>{renderCellRichInline(m[9], tags, onOpenObject, depth + 1)}</del>);
    } else if (m[10] !== undefined) {
      out.push(<mark key={`h_${k++}`}>{renderCellRichInline(m[10], tags, onOpenObject, depth + 1)}</mark>);
    } else if (m[11] !== undefined) {
      out.push(<em key={`i_${k++}`}>{renderCellRichInline(m[11], tags, onOpenObject, depth + 1)}</em>);
    } else if (m[12] !== undefined) {
      const tName = m[12];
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

export const TableBlockCard: React.FC<TableBlockCardProps> = React.memo(
  ({ headers, alignments, rows, tags, readOnly = false, onChange, onOpenObject }) => {
    const { t } = useI18n();
    const colCount = Math.max(1, headers.length);
    const [activeCell, setActiveCell] = useState<{ row: number; col: number } | null>(null);
    const [draft, setDraft] = useState("");
    const [copied, setCopied] = useState(false);
    const inputRef = useRef<HTMLInputElement | null>(null);

    useEffect(() => {
      if (activeCell && inputRef.current) {
        inputRef.current.focus();
      }
    }, [activeCell]);

    const commitActiveCell = useCallback(
      (cell: { row: number; col: number } | null, value: string) => {
        if (!cell || readOnly) return;
        if (cell.row === -1) {
          if ((headers[cell.col] ?? "") === value) return;
          const nextHeaders = headers.slice();
          nextHeaders[cell.col] = value;
          onChange({ headers: nextHeaders, alignments, rows });
        } else {
          const curRow = rows[cell.row] ?? [];
          if ((curRow[cell.col] ?? "") === value) return;
          const nextRows = rows.map((r, idx) => {
            if (idx !== cell.row) return r;
            const copy = r.slice();
            while (copy.length < colCount) copy.push("");
            copy[cell.col] = value;
            return copy;
          });
          onChange({ headers, alignments, rows: nextRows });
        }
      },
      [alignments, colCount, headers, onChange, readOnly, rows],
    );

    const startEditing = (row: number, col: number) => {
      if (readOnly) return;
      if (activeCell && (activeCell.row !== row || activeCell.col !== col)) {
        commitActiveCell(activeCell, draft);
      }
      const initial = row === -1 ? (headers[col] ?? "") : (rows[row]?.[col] ?? "");
      setDraft(initial);
      setActiveCell({ row, col });
    };

    const moveFocus = (row: number, col: number, currentVal: string) => {
      commitActiveCell(activeCell, currentVal);
      if (col >= colCount) {
        if (row + 1 < rows.length) {
          startEditing(row + 1, 0);
        } else {
          setActiveCell(null);
        }
      } else if (col < 0) {
        if (row > -1) {
          startEditing(row - 1, colCount - 1);
        } else {
          setActiveCell(null);
        }
      } else if (row >= rows.length) {
        // Add a new row automatically on Enter at bottom row
        const nextRows = [...rows, new Array(colCount).fill("")];
        onChange({ headers, alignments, rows: nextRows });
        setDraft("");
        setActiveCell({ row: rows.length, col });
      } else {
        const nextInitial = row === -1 ? (headers[col] ?? "") : (rows[row]?.[col] ?? "");
        setDraft(nextInitial);
        setActiveCell({ row, col });
      }
    };

    const handleCycleAlign = (colIdx: number) => {
      if (readOnly) return;
      const order: TableColumnAlign[] = ["left", "center", "right"];
      const cur = alignments[colIdx] ?? "left";
      const next = order[(order.indexOf(cur) + 1) % order.length];
      const nextAligns = alignments.slice();
      while (nextAligns.length < colCount) nextAligns.push("left");
      nextAligns[colIdx] = next;
      onChange({ headers, alignments: nextAligns, rows });
    };

    const handleAddRow = () => {
      if (readOnly) return;
      if (activeCell) commitActiveCell(activeCell, draft);
      const nextRows = [...rows, new Array(colCount).fill("")];
      onChange({ headers, alignments, rows: nextRows });
      setDraft("");
      setActiveCell({ row: rows.length, col: 0 });
    };

    const handleDeleteRow = (rowIdx: number) => {
      if (readOnly) return;
      if (activeCell) {
        commitActiveCell(activeCell, draft);
        setActiveCell(null);
      }
      if (rows.length <= 1) {
        onChange({ headers, alignments, rows: [new Array(colCount).fill("")] });
        return;
      }
      onChange({ headers, alignments, rows: rows.filter((_, i) => i !== rowIdx) });
    };

    const handleAddColumn = () => {
      if (readOnly) return;
      if (activeCell) commitActiveCell(activeCell, draft);
      const nextHeaders = [...headers, `Column ${colCount + 1}`];
      const nextAligns: TableColumnAlign[] = [...alignments, "left"];
      const nextRows = rows.map((r) => [...r, ""]);
      onChange({ headers: nextHeaders, alignments: nextAligns, rows: nextRows });
      setDraft(`Column ${colCount + 1}`);
      setActiveCell({ row: -1, col: colCount });
    };

    const handleDeleteColumn = (colIdx: number) => {
      if (readOnly || colCount <= 1) return;
      if (activeCell) {
        commitActiveCell(activeCell, draft);
        setActiveCell(null);
      }
      const nextHeaders = headers.filter((_, i) => i !== colIdx);
      const nextAligns = alignments.filter((_, i) => i !== colIdx);
      const nextRows = rows.map((r) => r.filter((_, i) => i !== colIdx));
      onChange({ headers: nextHeaders, alignments: nextAligns, rows: nextRows });
    };

    const handleCopyMarkdown = () => {
      const md = formatMarkdownTable(headers, alignments, rows);
      navigator.clipboard?.writeText(md).catch(() => {});
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1500);
    };

    return (
      <div className="table-block-card">
        <div className="table-block-scroll">
          <table className="pm-markdown-table">
            <thead>
              <tr>
                {headers.map((h, colIdx) => {
                  const align = alignments[colIdx] ?? "left";
                  const isEditing = activeCell?.row === -1 && activeCell?.col === colIdx;
                  return (
                    <th key={colIdx} style={{ textAlign: align }}>
                      <div className="pm-table-th-inner">
                        {isEditing ? (
                          <input
                            ref={inputRef}
                            type="text"
                            className="pm-table-cell-input header"
                            style={{ textAlign: align }}
                            value={draft}
                            onChange={(e) => setDraft(e.target.value)}
                            onBlur={() => {
                              commitActiveCell(activeCell, draft);
                              setActiveCell(null);
                            }}
                            onKeyDown={(e) => {
                              if (e.nativeEvent.isComposing) return;
                              if (e.key === "Tab") {
                                e.preventDefault();
                                moveFocus(-1, colIdx + (e.shiftKey ? -1 : 1), draft);
                              } else if (e.key === "Enter") {
                                e.preventDefault();
                                moveFocus(0, colIdx, draft);
                              } else if (e.key === "Escape") {
                                e.preventDefault();
                                setActiveCell(null);
                              }
                            }}
                          />
                        ) : (
                          <div
                            className="pm-table-cell-display header"
                            onClick={() => startEditing(-1, colIdx)}
                          >
                            {h ? (
                              renderCellRichInline(h, tags, onOpenObject)
                            ) : (
                              <span className="pm-table-placeholder">{`Column ${colIdx + 1}`}</span>
                            )}
                          </div>
                        )}
                        {!readOnly && (
                          <div className="pm-table-col-tools">
                            <button
                              type="button"
                              className="pm-table-mini-btn"
                              title={t("editor.table.cycleAlign")}
                              onClick={(e) => {
                                e.stopPropagation();
                                handleCycleAlign(colIdx);
                              }}
                            >
                              {align === "center" ? (
                                <AlignCenter size={11} />
                              ) : align === "right" ? (
                                <AlignRight size={11} />
                              ) : (
                                <AlignLeft size={11} />
                              )}
                            </button>
                            {colCount > 1 && (
                              <button
                                type="button"
                                className="pm-table-mini-btn danger"
                                title={t("editor.table.deleteCol")}
                                onClick={(e) => {
                                  e.stopPropagation();
                                  handleDeleteColumn(colIdx);
                                }}
                              >
                                <Trash2 size={10.5} />
                              </button>
                            )}
                          </div>
                        )}
                      </div>
                    </th>
                  );
                })}
                {!readOnly && <th className="pm-table-gutter-th" aria-hidden="true" />}
              </tr>
            </thead>
            <tbody>
              {rows.map((row, rowIdx) => (
                <tr key={rowIdx}>
                  {headers.map((_, colIdx) => {
                    const align = alignments[colIdx] ?? "left";
                    const val = row[colIdx] ?? "";
                    const isEditing = activeCell?.row === rowIdx && activeCell?.col === colIdx;
                    return (
                      <td key={colIdx} style={{ textAlign: align }}>
                        {isEditing ? (
                          <input
                            ref={inputRef}
                            type="text"
                            className="pm-table-cell-input"
                            style={{ textAlign: align }}
                            value={draft}
                            onChange={(e) => setDraft(e.target.value)}
                            onBlur={() => {
                              commitActiveCell(activeCell, draft);
                              setActiveCell(null);
                            }}
                            onKeyDown={(e) => {
                              if (e.nativeEvent.isComposing) return;
                              if (e.key === "Tab") {
                                e.preventDefault();
                                moveFocus(rowIdx, colIdx + (e.shiftKey ? -1 : 1), draft);
                              } else if (e.key === "Enter") {
                                e.preventDefault();
                                moveFocus(rowIdx + 1, colIdx, draft);
                              } else if (e.key === "Escape") {
                                e.preventDefault();
                                setActiveCell(null);
                              }
                            }}
                          />
                        ) : (
                          <div
                            className="pm-table-cell-display"
                            onClick={() => startEditing(rowIdx, colIdx)}
                          >
                            {val ? (
                              renderCellRichInline(val, tags, onOpenObject)
                            ) : (
                              <span className="pm-table-placeholder">{"\u00A0"}</span>
                            )}
                          </div>
                        )}
                      </td>
                    );
                  })}
                  {!readOnly && (
                    <td className="pm-table-row-action">
                      <button
                        type="button"
                        className="pm-table-mini-btn danger"
                        title={t("editor.table.deleteRow")}
                        onClick={() => handleDeleteRow(rowIdx)}
                      >
                        <Trash2 size={11} />
                      </button>
                    </td>
                  )}
                </tr>
              ))}
            </tbody>
          </table>
        </div>

        {!readOnly && (
          <div className="table-block-footer">
            <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
              <button type="button" className="btn btn-sm btn-ghost" style={{ height: 23, fontSize: 11.5 }} onClick={handleAddRow}>
                <Plus size={11.5} /> {t("editor.table.addRow")}
              </button>
              <button type="button" className="btn btn-sm btn-ghost" style={{ height: 23, fontSize: 11.5 }} onClick={handleAddColumn}>
                <Plus size={11.5} /> {t("editor.table.addCol")}
              </button>
            </div>
            <button
              type="button"
              className="btn btn-sm btn-ghost"
              style={{ height: 23, fontSize: 11.5 }}
              onClick={handleCopyMarkdown}
            >
              {copied ? <Check size={11.5} style={{ color: "var(--success)" }} /> : <Copy size={11.5} />}
              <span>{copied ? t("common.copied") : t("common.copy")}</span>
            </button>
          </div>
        )}
      </div>
    );
  },
);
TableBlockCard.displayName = "TableBlockCard";
