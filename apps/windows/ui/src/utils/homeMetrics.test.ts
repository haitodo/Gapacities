import { describe, expect, it } from "vitest";
import type {
  DashboardActivityDay,
  ObjectSummary,
  ObjectType,
  TypeLastActivity,
} from "../types/models";
import {
  HOME_TYPES_COLLAPSED_ROWS,
  buildFallbackTypeActivities,
  buildHeatmapGrid,
  computeHomeTypesRowLimit,
  computeIntensityLevel,
  computePeriodActiveDayCounts,
  computeStableScaleMax,
  computeTypeDistribution,
  computeTypeGridColumnCount,
  getHeatmapClickSubTab,
  getHeatmapValue,
  getTimeOfDayGreetingKey,
  parseGridTrackCount,
  sortObjectTypesForHome,
} from "./homeMetrics";
import {
  DEFAULT_HOME_PREFS,
  HEATMAP_COLOR_OPTIONS,
  parseHomePreferences,
} from "./preferences";

function mkDay(
  date: string,
  createdCount = 1,
  updatedCount = 1,
  dailyHasContent = false,
): DashboardActivityDay {
  return {
    date,
    createdCount,
    updatedCount,
    hasDailyNote: dailyHasContent,
    dailyHasContent,
    totalScore: createdCount + updatedCount + (dailyHasContent ? 1 : 0),
  };
}

describe("homeMetrics", () => {
  it("builds a 53-week Sunday-aligned rolling grid ending on the week containing today", () => {
    const today = "2026-11-24"; // Tuesday (day=2) -> Saturday is 2026-11-28
    const activity: DashboardActivityDay[] = [
      {
        date: "2026-11-23",
        createdCount: 2,
        updatedCount: 1,
        hasDailyNote: false,
        dailyHasContent: false,
        totalScore: 3,
      },
      {
        date: "2026-11-24",
        createdCount: 1,
        updatedCount: 3,
        hasDailyNote: true,
        dailyHasContent: true,
        totalScore: 5,
      },
    ];

    const grid = buildHeatmapGrid(activity, today, "all", "ja", "rolling");
    expect(grid.weeks).toHaveLength(53);
    expect(grid.weekCount).toBe(53);
    expect(grid.weeks.every((col) => col.length === 7)).toBe(true);
    expect(grid.remainingDaysInYear).toBeNull();
    expect(grid.hasFutureCells).toBe(false);

    const lastWeek = grid.weeks[52];
    expect(lastWeek[0].date).toBe("2026-11-22"); // Sunday
    expect(lastWeek[1].date).toBe("2026-11-23"); // Monday
    expect(lastWeek[2].date).toBe("2026-11-24"); // Tuesday (today)
    expect(lastWeek[2].isToday).toBe(true);
    expect(lastWeek[2].isFuture).toBe(false);
    expect(lastWeek[2].isOutside).toBe(false);
    // Stabilized baseline for "all" is 8 -> score 5 maps to level 3 (not saturated level 4)
    expect(grid.scaleMax).toBe(8);
    expect(lastWeek[2].level).toBe(3);

    expect(lastWeek[3].date).toBe("2026-11-25");
    expect(lastWeek[3].isFuture).toBe(true);
    expect(lastWeek[3].isOutside).toBe(true);
    expect(lastWeek[3].value).toBe(0);

    expect(grid.activeDayCount).toBe(2);
    expect(grid.totalValue).toBe(8);
    expect(grid.maxValue).toBe(5);
    expect(grid.monthLabels.length).toBeGreaterThanOrEqual(11);
    expect(grid.monthLabels.some((m) => m.label === "2026/1月")).toBe(true);

    const enGrid = buildHeatmapGrid(activity, today, "all", "en", "rolling");
    expect(enGrid.monthLabels.some((m) => m.label === "Jan '26")).toBe(true);
  });

  it("builds a full calendar year grid with non-interactive future ghost cells and remaining days", () => {
    const today = "2026-01-18"; // Early January: 347 days left in 2026
    const activity: DashboardActivityDay[] = [
      mkDay("2025-12-20", 3, 4, true),
      mkDay("2026-01-01", 1, 0, false), // score 1
      mkDay("2026-01-18", 2, 2, true), // score 5
    ];

    const grid = buildHeatmapGrid(activity, today, "all", "ja", 2026);
    expect(grid.period).toBe(2026);
    expect(grid.weekCount).toBe(53);
    expect(grid.remainingDaysInYear).toBe(347);
    expect(grid.hasFutureCells).toBe(true);
    expect(grid.activeDayCount).toBe(2); // 2025-12-20 excluded
    expect(grid.totalValue).toBe(6);
    // All 12 months should be labeled even in January
    expect(grid.monthLabels).toHaveLength(12);
    expect(grid.monthLabels[0].label).toBe("1月");
    expect(grid.monthLabels[11].label).toBe("12月");

    // 2026-01-01 is Thursday (row 4) -> rows 0..3 of col 0 are Dec 2025 outside padding
    expect(grid.weeks[0][0].date).toBe("2025-12-28");
    expect(grid.weeks[0][0].isOutside).toBe(true);
    expect(grid.weeks[0][0].isFuture).toBe(false);
    expect(grid.weeks[0][4].date).toBe("2026-01-01");
    expect(grid.weeks[0][4].isOutside).toBe(false);
    expect(grid.weeks[0][4].isFuture).toBe(false);
    expect(grid.weeks[0][4].level).toBe(1); // Not saturated to 4 on Jan 1!

    // Future date inside 2026 -> isFuture=true, isOutside=false
    const allCells = grid.weeks.flat();
    const jan19 = allCells.find((c) => c.date === "2026-01-19");
    expect(jan19?.isOutside).toBe(false);
    expect(jan19?.isFuture).toBe(true);
    expect(jan19?.level).toBe(0);

    const dec31 = allCells.find((c) => c.date === "2026-12-31");
    expect(dec31?.isOutside).toBe(false);
    expect(dec31?.isFuture).toBe(true);

    // Past year view has no future cells and remainingDaysInYear = null
    const pastGrid = buildHeatmapGrid(activity, today, "all", "ja", 2025);
    expect(pastGrid.hasFutureCells).toBe(false);
    expect(pastGrid.remainingDaysInYear).toBeNull();
    expect(pastGrid.activeDayCount).toBe(1);
    // Same stabilized scaleMax across years
    expect(pastGrid.scaleMax).toBe(grid.scaleMax);
  });

  it("handles 54-week leap years starting on Saturday (e.g. 2028) and Dec 31 remainingDays=0", () => {
    const grid2028 = buildHeatmapGrid([], "2028-12-31", "all", "en", 2028);
    expect(grid2028.weekCount).toBe(54);
    expect(grid2028.weeks).toHaveLength(54);
    expect(grid2028.remainingDaysInYear).toBe(0);
    expect(grid2028.hasFutureCells).toBe(false);

    expect(grid2028.weeks[0][6].date).toBe("2028-01-01");
    expect(grid2028.weeks[0][6].isOutside).toBe(false);
    expect(grid2028.weeks[53][0].date).toBe("2028-12-31");
    expect(grid2028.weeks[53][0].isOutside).toBe(false);
    expect(grid2028.weeks[53][1].date).toBe("2029-01-01");
    expect(grid2028.weeks[53][1].isOutside).toBe(true);
  });

  it("stabilizes intensity scale against early-year low values and bulk-import outliers", () => {
    // Low single-day activity stays anchored to mode baseline (8 for all, 4 for created/updated)
    expect(computeStableScaleMax([mkDay("2026-01-02", 1, 0, false)], "2026-01-02", "all")).toBe(8);
    expect(computeStableScaleMax([mkDay("2026-01-02", 1, 0, false)], "2026-01-02", "created")).toBe(
      4,
    );

    // 19 normal days (scores 2..10) + 1 massive import day (score 120) -> 95th percentile ignores 120
    const days: DashboardActivityDay[] = [];
    for (let i = 1; i <= 19; i++) {
      const dd = String(i).padStart(2, "0");
      days.push(mkDay(`2026-03-${dd}`, 2, (i % 5) + 1, true)); // scores 4..8
    }
    days.push(mkDay("2026-03-25", 100, 20, true)); // outlier score 121
    const scaleMax = computeStableScaleMax(days, "2026-03-31", "all");
    expect(scaleMax).toBe(8);

    const grid = buildHeatmapGrid(days, "2026-03-31", "all", "ja", 2026);
    const normalDay = grid.weeks.flat().find((c) => c.date === "2026-03-04");
    const importDay = grid.weeks.flat().find((c) => c.date === "2026-03-25");
    expect(normalDay?.level).toBeGreaterThanOrEqual(3);
    expect(importDay?.level).toBe(4);
  });

  it("computes active day counts per period aligned with mode and available years", () => {
    const activity: DashboardActivityDay[] = [
      mkDay("2024-06-10", 2, 0, false),
      mkDay("2025-05-01", 0, 3, false),
      mkDay("2026-02-14", 1, 2, true),
    ];

    const allCounts = computePeriodActiveDayCounts(activity, [2026, 2024], "2026-11-24", "all");
    expect(allCounts.years).toEqual([2026, 2025, 2024]);
    expect(allCounts.rolling).toBe(1);
    expect(allCounts.byYear.get(2026)).toBe(1);
    expect(allCounts.byYear.get(2025)).toBe(1);
    expect(allCounts.byYear.get(2024)).toBe(1);

    const createdCounts = computePeriodActiveDayCounts(
      activity,
      [2026, 2025, 2024],
      "2026-11-24",
      "created",
    );
    expect(createdCounts.byYear.get(2025) ?? 0).toBe(0);
    expect(createdCounts.byYear.get(2024)).toBe(1);
  });

  it("switches values and totals accurately across all / created / updated modes", () => {
    const day: DashboardActivityDay = {
      date: "2026-11-24",
      createdCount: 2,
      updatedCount: 5,
      hasDailyNote: true,
      dailyHasContent: true,
      totalScore: 8,
    };

    expect(getHeatmapValue(day, "all")).toBe(8);
    expect(getHeatmapValue(day, "created")).toBe(2);
    expect(getHeatmapValue(day, "updated")).toBe(5);
    expect(getHeatmapValue(undefined, "all")).toBe(0);

    const createdGrid = buildHeatmapGrid([day], "2026-11-24", "created", "en", "rolling");
    expect(createdGrid.totalValue).toBe(2);
    const updatedGrid = buildHeatmapGrid([day], "2026-11-24", "updated", "en", "rolling");
    expect(updatedGrid.totalValue).toBe(5);
  });

  it("quantizes intensity levels cleanly into 0..4", () => {
    expect(computeIntensityLevel(0, 10)).toBe(0);
    expect(computeIntensityLevel(1, 10)).toBe(1);
    expect(computeIntensityLevel(3, 10)).toBe(2);
    expect(computeIntensityLevel(6, 10)).toBe(3);
    expect(computeIntensityLevel(10, 10)).toBe(4);
    expect(computeIntensityLevel(1, 1)).toBe(4);
  });

  it("chooses the right Calendar sub-tab when clicking a heatmap cell", () => {
    expect(getHeatmapClickSubTab({ createdCount: 3, dailyHasContent: true }, "created")).toBe(
      "created_today",
    );
    expect(getHeatmapClickSubTab({ createdCount: 2, dailyHasContent: false }, "all")).toBe(
      "created_today",
    );
    expect(getHeatmapClickSubTab({ createdCount: 2, dailyHasContent: true }, "all")).toBe(
      "daily_note",
    );
    expect(getHeatmapClickSubTab({ createdCount: 0, dailyHasContent: false }, "updated")).toBe(
      "daily_note",
    );
  });

  it("computes proportional type distribution sorted by count descending", () => {
    const mkType = (id: string, count: number, sortOrder: number): ObjectType => ({
      id,
      spaceId: "sp1",
      slug: id,
      name: id,
      pluralName: `${id}s`,
      description: "",
      icon: "file-text",
      color: "#9333EA",
      layout: "standard",
      isBuiltin: true,
      sortOrder,
      propertiesSchema: [],
      uiConfig: {},
      objectCount: count,
    });

    const dist = computeTypeDistribution([
      mkType("a", 0, 1),
      mkType("b", 10, 2),
      mkType("c", 30, 3),
    ]);
    expect(dist.total).toBe(40);
    expect(dist.segments).toHaveLength(2);
    expect(dist.segments[0].objectType.id).toBe("c");
    expect(dist.segments[0].pct).toBeCloseTo(75);
    expect(dist.segments[1].objectType.id).toBe("b");
    expect(dist.segments[1].pct).toBeCloseTo(25);
  });

  it("maps hours to the right greeting key and defaults heatmap preferences cleanly", () => {
    expect(getTimeOfDayGreetingKey(2)).toBe("home.greeting.night");
    expect(getTimeOfDayGreetingKey(9)).toBe("home.greeting.morning");
    expect(getTimeOfDayGreetingKey(14)).toBe("home.greeting.afternoon");
    expect(getTimeOfDayGreetingKey(20)).toBe("home.greeting.evening");

    expect(DEFAULT_HOME_PREFS.heatmapColor).toBe("purple");
    expect(DEFAULT_HOME_PREFS.heatmapRangeMode).toBe("rolling");
    expect(DEFAULT_HOME_PREFS.startupView).toBe("home");
    expect(DEFAULT_HOME_PREFS.typesSortMode).toBe("recent");
    expect(HEATMAP_COLOR_OPTIONS[0].id).toBe("purple");

    expect(parseHomePreferences({ typesSortMode: "count" }).typesSortMode).toBe("count");
    expect(parseHomePreferences({ typesSortMode: "custom" }).typesSortMode).toBe("custom");
    expect(parseHomePreferences({ typesSortMode: "invalid" }).typesSortMode).toBe("recent");
  });

  it("computes responsive grid columns and 2-row collapsed limits accurately", () => {
    expect(parseGridTrackCount("197.6px 197.6px 197.6px 197.6px 197.6px")).toBe(5);
    expect(parseGridTrackCount("210px 210px 210px")).toBe(3);
    expect(parseGridTrackCount("repeat(auto-fill, minmax(195px, 1fr))")).toBe(0);
    expect(parseGridTrackCount("none")).toBe(0);
    expect(parseGridTrackCount("")).toBe(0);

    // 1028px container -> 5 columns (5*195 + 4*10 = 1015 <= 1028) -> 10 cards for 2 rows
    expect(computeTypeGridColumnCount(1028, 195, 10)).toBe(5);
    expect(computeHomeTypesRowLimit(5, HOME_TYPES_COLLAPSED_ROWS)).toBe(10);
    // 820px container -> 4 columns (4*195 + 3*10 = 810 <= 820) -> 8 cards for 2 rows
    expect(computeTypeGridColumnCount(820, 195, 10)).toBe(4);
    expect(computeHomeTypesRowLimit(4)).toBe(8);
    // 610px container -> 3 columns (3*195 + 2*10 = 605 <= 610) -> 6 cards for 2 rows
    expect(computeTypeGridColumnCount(610, 195, 10)).toBe(3);
    expect(computeHomeTypesRowLimit(3)).toBe(6);
    // Narrow width still yields at least 1 column
    expect(computeTypeGridColumnCount(120, 150, 10)).toBe(1);
    expect(computeHomeTypesRowLimit(0)).toBe(2);
  });

  it("sorts home object types by recent activity, count, or sidebar custom order", () => {
    const mkType = (
      id: string,
      opts: Partial<Pick<ObjectType, "objectCount" | "sortOrder" | "isBuiltin" | "createdAt">>,
    ): ObjectType => ({
      id,
      spaceId: "sp1",
      slug: id,
      name: id,
      pluralName: `${id}s`,
      description: "",
      icon: "file-text",
      color: "#9333EA",
      layout: "standard",
      isBuiltin: opts.isBuiltin ?? true,
      sortOrder: opts.sortOrder ?? 0,
      propertiesSchema: [],
      uiConfig: {},
      objectCount: opts.objectCount ?? 0,
      createdAt: opts.createdAt,
    });

    const types: ObjectType[] = [
      mkType("page", { objectCount: 25, sortOrder: 1, isBuiltin: true, createdAt: "2026-01-01T00:00:00Z" }),
      mkType("book", { objectCount: 8, sortOrder: 2, isBuiltin: true, createdAt: "2026-01-01T00:00:00Z" }),
      mkType("empty_builtin", { objectCount: 0, sortOrder: 3, isBuiltin: true, createdAt: "2026-01-01T00:00:00Z" }),
      mkType("imported_custom", { objectCount: 12, sortOrder: 4, isBuiltin: false, createdAt: "2026-11-27T09:00:00Z" }),
      mkType("fresh_empty_custom", { objectCount: 0, sortOrder: 5, isBuiltin: false, createdAt: "2026-11-27T10:00:00Z" }),
    ];

    const activities: TypeLastActivity[] = [
      {
        typeId: "page",
        lastCreatedAt: "2026-11-20T10:00:00Z",
        lastUpdatedAt: "2026-11-26T12:00:00Z",
      },
      {
        typeId: "book",
        lastCreatedAt: "2026-11-27T08:00:00Z",
        lastUpdatedAt: "2026-11-27T08:00:00Z",
      },
      // Imported custom type has older objects despite recent type creation timestamp
      {
        typeId: "imported_custom",
        lastCreatedAt: "2025-05-01T00:00:00Z",
        lastUpdatedAt: "2025-06-01T00:00:00Z",
      },
    ];

    // Recent: newly created empty custom (11-27T10) -> book (11-27T08) -> page (11-26T12) -> imported_custom (2025-06) -> empty_builtin (none)
    expect(sortObjectTypesForHome(types, "recent", activities).map((t) => t.id)).toEqual([
      "fresh_empty_custom",
      "book",
      "page",
      "imported_custom",
      "empty_builtin",
    ]);

    // Count: descending objectCount, tie-break by sortOrder
    expect(sortObjectTypesForHome(types, "count", activities).map((t) => t.id)).toEqual([
      "page",
      "imported_custom",
      "book",
      "empty_builtin",
      "fresh_empty_custom",
    ]);

    // Custom: preserves sidebar sortOrder
    expect(sortObjectTypesForHome(types, "custom", activities).map((t) => t.id)).toEqual([
      "page",
      "book",
      "empty_builtin",
      "imported_custom",
      "fresh_empty_custom",
    ]);
  });

  it("derives fallback type activities from bootstrap recentObjects cleanly", () => {
    const mkSummary = (
      id: string,
      typeId: string,
      createdAt: string,
      updatedAt: string,
    ): ObjectSummary => ({
      id,
      spaceId: "sp1",
      typeId,
      typeSlug: typeId,
      typeName: typeId,
      typeIcon: "file-text",
      typeColor: "#2563EB",
      title: id,
      subtitle: "",
      icon: null,
      coverColor: null,
      coverMediaId: null,
      wideMode: false,
      dailyDate: null,
      properties: {},
      excerpt: "",
      pinned: false,
      isConfidential: false,
      isDeleted: false,
      deletedAt: null,
      wordCount: 0,
      backlinkCount: 0,
      revision: 1,
      createdDay: createdAt.slice(0, 10),
      tagIds: [],
      collectionIds: [],
      createdAt,
      updatedAt,
    });

    const fallback = buildFallbackTypeActivities([
      mkSummary("o1", "t1", "2026-11-20T01:00:00Z", "2026-11-25T05:00:00Z"),
      mkSummary("o2", "t1", "2026-11-22T01:00:00Z", "2026-11-24T05:00:00Z"),
      mkSummary("o3", "t2", "2026-11-26T01:00:00Z", "2026-11-26T01:00:00Z"),
    ]);

    const t1 = fallback.find((r) => r.typeId === "t1");
    const t2 = fallback.find((r) => r.typeId === "t2");
    expect(t1).toEqual({
      typeId: "t1",
      lastCreatedAt: "2026-11-22T01:00:00Z",
      lastUpdatedAt: "2026-11-25T05:00:00Z",
    });
    expect(t2).toEqual({
      typeId: "t2",
      lastCreatedAt: "2026-11-26T01:00:00Z",
      lastUpdatedAt: "2026-11-26T01:00:00Z",
    });
  });
});
