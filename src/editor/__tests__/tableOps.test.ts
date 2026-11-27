import { describe, expect, it } from "vitest";
import {
  computeLinearDropTarget,
  deleteColumnAt,
  deleteRowAt,
  duplicateRowAt,
  equalizeColumnWidths,
  estimateAutoColumnWidths,
  insertColumnAt,
  insertRowAt,
  moveColumn,
  moveRow,
  normalizeTableData,
  parseSortableDate,
  parseSortableNumber,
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
  type TableData,
} from "../tableOps";
import { parseBlocksToDoc, parseMarkdownTextToBlockNodes, serializeDocToLocalBlocks } from "../serializer";

function sampleTable(): TableData {
  return normalizeTableData({
    headers: ["名前", "件数", "日付"],
    alignments: ["left", "right", "center"],
    rows: [
      ["タスク10", "1,200", "2026-11-27"],
      ["タスク2", "300", "2026-03-05"],
      ["タスク1", "**50**", "2026-12-01"],
    ],
    colWidths: [180, 120, 150],
  });
}

describe("Table operations engine (row/column insertion, reorder, resize, smart sort)", () => {
  it("inserts rows cleanly at start, middle, and end without mutating original data", () => {
    const base = sampleTable();
    const mid = insertRowAt(base, 1);
    expect(mid.rows).toHaveLength(4);
    expect(mid.rows[0]).toEqual(["タスク10", "1,200", "2026-11-27"]);
    expect(mid.rows[1]).toEqual(["", "", ""]);
    expect(mid.rows[2]).toEqual(["タスク2", "300", "2026-03-05"]);
    expect(base.rows).toHaveLength(3); // immutable

    const top = insertRowAt(base, 0);
    expect(top.rows[0]).toEqual(["", "", ""]);
    expect(top.rows[1]).toEqual(["タスク10", "1,200", "2026-11-27"]);

    const end = insertRowAt(base, 99);
    expect(end.rows[3]).toEqual(["", "", ""]);
  });

  it("duplicates, moves, and deletes rows safely (clearing instead of emptying last row)", () => {
    const base = sampleTable();
    const dup = duplicateRowAt(base, 1);
    expect(dup.rows).toHaveLength(4);
    expect(dup.rows[1]).toEqual(["タスク2", "300", "2026-03-05"]);
    expect(dup.rows[2]).toEqual(["タスク2", "300", "2026-03-05"]);

    const movedUp = moveRow(base, 2, -1);
    expect(movedUp.rows.map((r) => r[0])).toEqual(["タスク10", "タスク1", "タスク2"]);

    const movedNoOp = moveRow(base, 0, -1);
    expect(movedNoOp).toBe(base);

    const deleted = deleteRowAt(base, 1);
    expect(deleted.rows.map((r) => r[0])).toEqual(["タスク10", "タスク1"]);

    const singleRow = normalizeTableData({
      headers: ["A", "B"],
      alignments: ["left", "left"],
      rows: [["keep?", "val"]],
    });
    const cleared = deleteRowAt(singleRow, 0);
    expect(cleared.rows).toEqual([["", ""]]);
  });

  it("inserts, moves, and deletes columns in the middle while preserving alignments and colWidths", () => {
    const base = sampleTable();
    const inserted = insertColumnAt(base, 1, "ステータス");
    expect(inserted.headers).toEqual(["名前", "ステータス", "件数", "日付"]);
    expect(inserted.alignments).toEqual(["left", "left", "right", "center"]);
    expect(inserted.rows[0]).toEqual(["タスク10", "", "1,200", "2026-11-27"]);
    expect(inserted.colWidths).toHaveLength(4);
    expect(inserted.colWidths[0]).toBe(180);
    expect(inserted.colWidths[2]).toBe(120);
    expect(inserted.colWidths[3]).toBe(150);

    const moved = moveColumn(inserted, 1, 1);
    expect(moved.headers).toEqual(["名前", "件数", "ステータス", "日付"]);
    expect(moved.alignments).toEqual(["left", "right", "left", "center"]);
    expect(moved.rows[0]).toEqual(["タスク10", "1,200", "", "2026-11-27"]);
    expect(moved.colWidths[0]).toBe(180);
    expect(moved.colWidths[1]).toBe(120);

    const deleted = deleteColumnAt(moved, 2);
    expect(deleted.headers).toEqual(["名前", "件数", "日付"]);
    expect(deleted.colWidths).toEqual([180, 120, 150]);

    // Guard against deleting the last remaining column
    const oneCol = normalizeTableData({
      headers: ["Only"],
      alignments: ["left"],
      rows: [["x"]],
    });
    expect(deleteColumnAt(oneCol, 0)).toBe(oneCol);
  });

  it("updates cells, alignments, and column widths atomically and resets widths cleanly", () => {
    const base = normalizeTableData({
      headers: ["A", "B"],
      alignments: ["left", "left"],
      rows: [["1", "2"]],
    });

    const edited = updateTableCell(base, { row: 0, col: 1 }, "updated");
    expect(edited.rows[0][1]).toBe("updated");
    expect(updateTableCell(edited, { row: 0, col: 1 }, "updated")).toBe(edited);

    const headerEdited = updateTableCell(edited, { row: -1, col: 0 }, "項目");
    expect(headerEdited.headers[0]).toBe("項目");

    const aligned = setColumnAlignment(headerEdited, 1, "right");
    expect(aligned.alignments).toEqual(["left", "right"]);

    const resized = setColumnWidth(aligned, 0, 245, [190, 210]);
    expect(resized.colWidths).toEqual([245, 210]);

    const clamped = setColumnWidth(resized, 1, 20);
    expect(clamped.colWidths).toEqual([245, 80]);

    const reset = resetColumnWidths(clamped);
    expect(reset.colWidths).toEqual([]);
  });

  it("sorts numbers, dates, formatted Markdown, natural text, and keeps empty cells last in both directions", () => {
    const data = normalizeTableData({
      headers: ["項目", "金額", "期日", "担当"],
      alignments: ["left", "right", "center", "left"],
      rows: [
        ["Phase 10", "¥12,000", "2026/11/27", "@[[u1|佐藤]]"],
        ["", "", "", ""],
        ["Phase 2", "**¥3,500**", "2026年3月5日", "@[[u2|伊藤]]"],
        ["Phase 1", "¥800", "2026-03-01", ""],
        ["Phase 20", "-500円", "2026.12.15", "[高橋](https://example.com)"],
      ],
    });

    // Numeric sort ascending (empty last)
    const byNumAsc = sortTableByColumn(data, 1, "asc", "ja");
    expect(byNumAsc.rows.map((r) => r[1])).toEqual(["-500円", "¥800", "**¥3,500**", "¥12,000", ""]);

    // Numeric sort descending (empty STILL last!)
    const byNumDesc = sortTableByColumn(data, 1, "desc", "ja");
    expect(byNumDesc.rows.map((r) => r[1])).toEqual(["¥12,000", "**¥3,500**", "¥800", "-500円", ""]);

    // Date sort ascending (mixed formats!)
    const byDateAsc = sortTableByColumn(data, 2, "asc", "ja");
    expect(byDateAsc.rows.map((r) => r[2])).toEqual([
      "2026-03-01",
      "2026年3月5日",
      "2026/11/27",
      "2026.12.15",
      "",
    ]);

    // Natural string sort ascending (Phase 1 < Phase 2 < Phase 10 < Phase 20, empty last)
    const byNameAsc = sortTableByColumn(data, 0, "asc", "ja");
    expect(byNameAsc.rows.map((r) => r[0])).toEqual([
      "Phase 1",
      "Phase 2",
      "Phase 10",
      "Phase 20",
      "",
    ]);

    // Rich mention/link stripping sort (empty cells last)
    const byOwnerAsc = sortTableByColumn(data, 3, "asc", "ja");
    expect(byOwnerAsc.rows[3][3]).toBe("");
    expect(byOwnerAsc.rows[4][3]).toBe("");
    expect(byOwnerAsc.rows.slice(0, 3).map((r) => r[3])).toHaveLength(3);
  });

  it("parses sortable numeric and date edge cases accurately", () => {
    expect(parseSortableNumber("1,250.5")).toBe(1250.5);
    expect(parseSortableNumber("¥3,800")).toBe(3800);
    expect(parseSortableNumber("85%")).toBe(85);
    expect(parseSortableNumber("１２３")).toBe(123);
    expect(parseSortableNumber("Phase 2")).toBeNull();
    expect(parseSortableNumber("2026-11-27")).toBeNull();

    expect(parseSortableDate("2026-11-27")).toBe(Date.UTC(2026, 10, 27));
    expect(parseSortableDate("2026/3/5")).toBe(Date.UTC(2026, 2, 5));
    expect(parseSortableDate("2026年11月27日")).toBe(Date.UTC(2026, 10, 27));
    expect(parseSortableDate("2026-02-31")).toBeNull();
    expect(parseSortableDate("not a date")).toBeNull();
  });

  it("remaps sort state indices across column insertions, moves, and deletions", () => {
    const s = { col: 1, dir: "asc" as const };
    expect(remapSortStateOnColInsert(s, 0)).toEqual({ col: 2, dir: "asc" });
    expect(remapSortStateOnColInsert(s, 1)).toEqual({ col: 2, dir: "asc" });
    expect(remapSortStateOnColInsert(s, 2)).toEqual({ col: 1, dir: "asc" });

    expect(remapSortStateOnColDelete(s, 0)).toEqual({ col: 0, dir: "asc" });
    expect(remapSortStateOnColDelete(s, 1)).toBeNull();
    expect(remapSortStateOnColDelete(s, 2)).toEqual({ col: 1, dir: "asc" });

    expect(remapSortStateOnColMove(s, 1, 2)).toEqual({ col: 2, dir: "asc" });
    expect(remapSortStateOnColMove(s, 0, 2)).toEqual({ col: 0, dir: "asc" });
    expect(remapSortStateOnColMove(s, 2, 0)).toEqual({ col: 2, dir: "asc" });
  });

  it("resolves keyboard navigation cleanly including bottom-row append", () => {
    expect(resolveCellNavigation({ row: -1, col: 0 }, 2, 2, "tab_next")).toEqual({
      kind: "move",
      coord: { row: -1, col: 1 },
    });
    expect(resolveCellNavigation({ row: -1, col: 1 }, 2, 2, "tab_next")).toEqual({
      kind: "move",
      coord: { row: 0, col: 0 },
    });
    expect(resolveCellNavigation({ row: 1, col: 1 }, 2, 2, "tab_next")).toEqual({
      kind: "append_row_and_focus",
      col: 0,
    });
    expect(resolveCellNavigation({ row: -1, col: 0 }, 2, 2, "tab_prev")).toEqual({
      kind: "exit",
    });
    expect(resolveCellNavigation({ row: 1, col: 1 }, 2, 2, "enter_down")).toEqual({
      kind: "append_row_and_focus",
      col: 1,
    });
    expect(resolveCellNavigation({ row: 0, col: 1 }, 2, 2, "arrow_up")).toEqual({
      kind: "move",
      coord: { row: -1, col: 1 },
    });
  });

  it("round-trips custom colWidths and multiline table cells cleanly through serializer", () => {
    const doc = parseBlocksToDoc([
      {
        id: "tbl_custom",
        blockType: "table",
        content: "",
        props: {
          headers: ["項目", "メモ"],
          alignments: ["left", "left"],
          rows: [["アイテムA", "1行目\n2行目"]],
          colWidths: [140, 320],
        },
      },
    ]);

    const blocks = serializeDocToLocalBlocks(doc);
    expect(blocks[0].props.colWidths).toEqual([140, 320]);
    expect(blocks[0].content).toContain("1行目<br>2行目");

    const reloaded = parseBlocksToDoc(blocks);
    expect(reloaded.toJSON()).toEqual(doc.toJSON());

    // Also verify Markdown paste unescapes <br> back into multiline cells
    const pastedNodes = parseMarkdownTextToBlockNodes(blocks[0].content);
    expect(pastedNodes).toHaveLength(1);
    expect(pastedNodes[0].attrs.rows).toEqual([["アイテムA", "1行目\n2行目"]]);
  });

  it("reorders rows and columns arbitrarily via drag-and-drop gaps and detects no-op drops", () => {
    const base = sampleTable();

    // Drag row 0 to bottom (gap 3)
    const rMovedDown = reorderRow(base, 0, 3);
    expect(rMovedDown.rows.map((r) => r[0])).toEqual(["タスク2", "タスク1", "タスク10"]);

    // Drag row 2 to top (gap 0)
    const rMovedUp = reorderRow(base, 2, 0);
    expect(rMovedUp.rows.map((r) => r[0])).toEqual(["タスク1", "タスク10", "タスク2"]);

    // No-op drops (gap === fromIdx or fromIdx + 1)
    expect(reorderRow(base, 1, 1)).toBe(base);
    expect(reorderRow(base, 1, 2)).toBe(base);

    // Drag column 0 ("名前") to end (gap 3) — preserves alignments, cells, and colWidths
    const cMovedRight = reorderColumn(base, 0, 3);
    expect(cMovedRight.headers).toEqual(["件数", "日付", "名前"]);
    expect(cMovedRight.alignments).toEqual(["right", "center", "left"]);
    expect(cMovedRight.rows[0]).toEqual(["1,200", "2026-11-27", "タスク10"]);
    expect(cMovedRight.colWidths).toEqual([120, 150, 180]);

    // Drag column 2 ("日付") to start (gap 0)
    const cMovedLeft = reorderColumn(base, 2, 0);
    expect(cMovedLeft.headers).toEqual(["日付", "名前", "件数"]);
    expect(cMovedLeft.colWidths).toEqual([150, 180, 120]);

    // No-op column drop
    expect(reorderColumn(base, 1, 1)).toBe(base);
    expect(reorderColumn(base, 1, 2)).toBe(base);

    // Sort state index remapping across column drag reorder
    expect(remapSortStateOnColReorder({ col: 0, dir: "asc" }, 0, 3)).toEqual({ col: 2, dir: "asc" });
    expect(remapSortStateOnColReorder({ col: 1, dir: "desc" }, 0, 3)).toEqual({ col: 0, dir: "desc" });
    expect(remapSortStateOnColReorder({ col: 1, dir: "asc" }, 2, 0)).toEqual({ col: 2, dir: "asc" });
  });

  it("computes linear drag drop target geometry accurately for rows and columns", () => {
    const rects = [
      { start: 100, end: 140 },
      { start: 140, end: 180 },
      { start: 180, end: 220 },
    ];
    expect(computeLinearDropTarget(110, rects, 2)).toEqual({
      insertIndex: 0,
      indicatorPos: 100,
      isNoOp: false,
    });
    expect(computeLinearDropTarget(155, rects, 0)).toEqual({
      insertIndex: 1,
      indicatorPos: 140,
      isNoOp: true,
    });
    expect(computeLinearDropTarget(210, rects, 0)).toEqual({
      insertIndex: 3,
      indicatorPos: 220,
      isNoOp: false,
    });
  });

  it("estimates compact content-proportioned auto column widths and persists fitMode cleanly", () => {
    const compact = normalizeTableData({
      headers: ["ID", "説明"],
      alignments: ["right", "left"],
      rows: [["1", "これはやや長めの日本語テキストが入った説明セルです"]],
    });
    const widths = estimateAutoColumnWidths(compact);
    expect(widths).toHaveLength(2);
    expect(widths[0]).toBeGreaterThanOrEqual(96);
    expect(widths[0]).toBeLessThan(widths[1]);
    expect(widths[1]).toBeLessThanOrEqual(320);

    const fullMode = setTableFitMode(sampleTable(), "full");
    expect(fullMode.fitMode).toBe("full");
    expect(fullMode.colWidths).toEqual([]);

    const doc = parseBlocksToDoc([
      {
        id: "tbl_full",
        blockType: "table",
        content: "",
        props: {
          headers: ["A", "B"],
          alignments: ["left", "left"],
          rows: [["1", "2"]],
          fitMode: "full",
        },
      },
    ]);
    const serialized = serializeDocToLocalBlocks(doc);
    expect(serialized[0].props.fitMode).toBe("full");
    expect(parseBlocksToDoc(serialized).toJSON()).toEqual(doc.toJSON());

    // Default "auto" omits redundant props.fitMode
    const autoDoc = parseBlocksToDoc([
      {
        id: "tbl_auto",
        blockType: "table",
        content: "",
        props: {
          headers: ["A", "B"],
          alignments: ["left", "left"],
          rows: [["1", "2"]],
        },
      },
    ]);
    const autoSerialized = serializeDocToLocalBlocks(autoDoc);
    expect(autoSerialized[0].props.fitMode).toBeUndefined();
    expect(parseBlocksToDoc(autoSerialized).toJSON()).toEqual(autoDoc.toJSON());
  });

  it("scales total table width proportionally and equalizes columns within any user-chosen width", () => {
    // Proportional scaling preserves ratios & hits exact integer sum
    const scaled = scaleColumnWidthsToTotal([100, 200, 100], 600);
    expect(scaled).toEqual([150, 300, 150]);
    expect(scaled.reduce((s, w) => s + w, 0)).toBe(600);

    // Scaling equal columns keeps them equal
    const scaledEqual = scaleColumnWidthsToTotal([150, 150, 150], 540);
    expect(scaledEqual).toEqual([180, 180, 180]);

    // Clamping respects min (80) and max (640) while preserving exact target sum where possible
    const clampedDown = scaleColumnWidthsToTotal([90, 200, 90], 280);
    expect(clampedDown.every((w) => w >= 80)).toBe(true);
    expect(clampedDown.reduce((s, w) => s + w, 0)).toBe(280);

    // Equalize within current user-adjusted table width (480px total -> [160, 160, 160])
    const base = normalizeTableData({
      headers: ["A", "B", "C"],
      alignments: ["left", "left", "left"],
      rows: [["1", "2", "3"]],
      colWidths: [100, 260, 120],
      fitMode: "auto",
    });
    const equalized = equalizeColumnWidths(base);
    expect(equalized.fitMode).toBe("auto");
    expect(equalized.colWidths).toEqual([160, 160, 160]);

    // Custom scaled width snaps fitMode to "auto" so frame wraps snugly
    const customFromFull = setTableCustomWidths(
      setTableFitMode(base, "full"),
      [180, 180, 180],
    );
    expect(customFromFull.fitMode).toBe("auto");
    expect(customFromFull.colWidths).toEqual([180, 180, 180]);
  });
});
