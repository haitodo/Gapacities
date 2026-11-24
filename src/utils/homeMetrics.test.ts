import { describe, expect, it } from "vitest";
import type { DashboardActivityDay, ObjectType } from "../types/models";
import {
  buildHeatmapGrid,
  computeIntensityLevel,
  computeTypeDistribution,
  getHeatmapClickSubTab,
  getHeatmapValue,
  getTimeOfDayGreetingKey,
} from "./homeMetrics";
import { DEFAULT_HOME_PREFS, HEATMAP_COLOR_OPTIONS } from "./preferences";

describe("homeMetrics", () => {
  it("builds a 53-week Sunday-aligned grid ending on the week containing today", () => {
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

    const grid = buildHeatmapGrid(activity, today, "all", "ja", 53);
    expect(grid.weeks).toHaveLength(53);
    expect(grid.weeks.every((col) => col.length === 7)).toBe(true);

    const lastWeek = grid.weeks[52];
    expect(lastWeek[0].date).toBe("2026-11-22"); // Sunday
    expect(lastWeek[1].date).toBe("2026-11-23"); // Monday
    expect(lastWeek[2].date).toBe("2026-11-24"); // Tuesday (today)
    expect(lastWeek[2].isToday).toBe(true);
    expect(lastWeek[2].isFuture).toBe(false);
    expect(lastWeek[2].level).toBe(4);
    expect(lastWeek[3].date).toBe("2026-11-25");
    expect(lastWeek[3].isFuture).toBe(true);
    expect(lastWeek[3].value).toBe(0);

    expect(grid.activeDayCount).toBe(2);
    expect(grid.totalValue).toBe(8);
    expect(grid.maxValue).toBe(5);
    expect(grid.monthLabels.length).toBeGreaterThanOrEqual(11);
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

    const createdGrid = buildHeatmapGrid([day], "2026-11-24", "created", "en", 53);
    expect(createdGrid.totalValue).toBe(2);
    const updatedGrid = buildHeatmapGrid([day], "2026-11-24", "updated", "en", 53);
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
      defaultLayout: "standard",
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

  it("maps hours to the right greeting key and defaults heatmap color to purple", () => {
    expect(getTimeOfDayGreetingKey(2)).toBe("home.greeting.night");
    expect(getTimeOfDayGreetingKey(9)).toBe("home.greeting.morning");
    expect(getTimeOfDayGreetingKey(14)).toBe("home.greeting.afternoon");
    expect(getTimeOfDayGreetingKey(20)).toBe("home.greeting.evening");

    expect(DEFAULT_HOME_PREFS.heatmapColor).toBe("purple");
    expect(DEFAULT_HOME_PREFS.startupView).toBe("home");
    expect(HEATMAP_COLOR_OPTIONS[0].id).toBe("purple");
  });
});
