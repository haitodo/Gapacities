import type { DashboardActivityDay, ObjectType } from "../types/models";
import type { Language } from "../i18n";
import { addDaysYmd, parseYmd } from "./dates";
import type { HeatmapMode } from "./preferences";

export interface HeatmapCell {
  date: string;
  value: number;
  level: 0 | 1 | 2 | 3 | 4;
  isFuture: boolean;
  isToday: boolean;
  createdCount: number;
  updatedCount: number;
  hasDailyNote: boolean;
  dailyHasContent: boolean;
  totalScore: number;
}

export interface HeatmapMonthLabel {
  colIndex: number;
  label: string;
}

export interface HeatmapGridData {
  weeks: HeatmapCell[][];
  monthLabels: HeatmapMonthLabel[];
  maxValue: number;
  activeDayCount: number;
  totalValue: number;
}

export interface TypeDistributionSegment {
  objectType: ObjectType;
  count: number;
  pct: number;
}

export function getHeatmapValue(
  day: DashboardActivityDay | undefined,
  mode: HeatmapMode,
): number {
  if (!day) return 0;
  if (mode === "created") return day.createdCount;
  if (mode === "updated") return day.updatedCount;
  return day.totalScore;
}

export function computeIntensityLevel(
  value: number,
  maxValue: number,
): 0 | 1 | 2 | 3 | 4 {
  if (value <= 0) return 0;
  const denom = Math.max(1, maxValue);
  const level = Math.ceil((value / denom) * 4);
  if (level <= 1) return 1;
  if (level === 2) return 2;
  if (level === 3) return 3;
  return 4;
}

const MONTHS_EN = [
  "Jan",
  "Feb",
  "Mar",
  "Apr",
  "May",
  "Jun",
  "Jul",
  "Aug",
  "Sep",
  "Oct",
  "Nov",
  "Dec",
] as const;

export function formatShortMonthLabel(monthIndex: number, lang: Language): string {
  if (lang === "ja") {
    return `${monthIndex + 1}月`;
  }
  return MONTHS_EN[monthIndex] ?? "";
}

/**
 * Builds a GitHub / Morrow style 53-week × 7-day Sunday-aligned heatmap grid
 * ending on the week containing `todayYmd`.
 */
export function buildHeatmapGrid(
  activityDays: DashboardActivityDay[],
  todayYmd: string,
  mode: HeatmapMode,
  lang: Language,
  weekCount = 53,
): HeatmapGridData {
  const byDate = new Map<string, DashboardActivityDay>();
  for (const d of activityDays) {
    byDate.set(d.date, d);
  }

  const todayDate = parseYmd(todayYmd);
  const endOffset = 6 - todayDate.getDay(); // align last row to Saturday (row 6)
  const gridEndYmd = addDaysYmd(todayYmd, endOffset);
  const gridStartYmd = addDaysYmd(gridEndYmd, -(weekCount * 7 - 1));

  // Pass 1: collect raw values and compute window max (excluding future dates)
  const rawWeeks: Array<
    Array<{
      date: string;
      isFuture: boolean;
      isToday: boolean;
      day: DashboardActivityDay | undefined;
      value: number;
    }>
  > = [];

  let maxValue = 0;
  let activeDayCount = 0;
  let totalValue = 0;

  let cursor = gridStartYmd;
  for (let w = 0; w < weekCount; w++) {
    const col = [];
    for (let r = 0; r < 7; r++) {
      const isFuture = cursor > todayYmd;
      const isToday = cursor === todayYmd;
      const day = isFuture ? undefined : byDate.get(cursor);
      const value = isFuture ? 0 : getHeatmapValue(day, mode);
      if (!isFuture) {
        if (value > maxValue) maxValue = value;
        if (value > 0) {
          activeDayCount += 1;
          totalValue += value;
        }
      }
      col.push({ date: cursor, isFuture, isToday, day, value });
      cursor = addDaysYmd(cursor, 1);
    }
    rawWeeks.push(col);
  }

  // Pass 2: quantize into 0..4 levels
  const weeks: HeatmapCell[][] = rawWeeks.map((col) =>
    col.map((c) => ({
      date: c.date,
      value: c.value,
      level: c.isFuture ? 0 : computeIntensityLevel(c.value, maxValue),
      isFuture: c.isFuture,
      isToday: c.isToday,
      createdCount: c.day?.createdCount ?? 0,
      updatedCount: c.day?.updatedCount ?? 0,
      hasDailyNote: c.day?.hasDailyNote ?? false,
      dailyHasContent: c.day?.dailyHasContent ?? false,
      totalScore: c.day?.totalScore ?? 0,
    })),
  );

  // Compute non-overlapping month header labels above the week containing each month's 1st day
  const monthLabels: HeatmapMonthLabel[] = [];
  let lastLabelCol = -10;
  for (let w = 0; w < weekCount; w++) {
    if (w >= weekCount - 1) continue;
    const col = weeks[w];
    let targetMonth: number | null = null;

    if (w === 0) {
      const firstDay = parseYmd(col[0].date);
      if (firstDay.getDate() <= 7) {
        targetMonth = firstDay.getMonth();
      }
    } else {
      for (const cell of col) {
        if (cell.isFuture) continue;
        const d = parseYmd(cell.date);
        if (d.getDate() === 1) {
          targetMonth = d.getMonth();
          break;
        }
      }
    }

    if (targetMonth !== null && w - lastLabelCol >= 3) {
      monthLabels.push({
        colIndex: w,
        label: formatShortMonthLabel(targetMonth, lang),
      });
      lastLabelCol = w;
    }
  }

  return {
    weeks,
    monthLabels,
    maxValue,
    activeDayCount,
    totalValue,
  };
}

export function getHeatmapClickSubTab(
  cell: Pick<HeatmapCell, "createdCount" | "dailyHasContent">,
  mode: HeatmapMode,
): "daily_note" | "created_today" {
  if (mode === "created") return "created_today";
  if (mode === "all" && cell.createdCount > 0 && !cell.dailyHasContent) {
    return "created_today";
  }
  return "daily_note";
}

export function getTimeOfDayGreetingKey(
  hour: number,
):
  | "home.greeting.night"
  | "home.greeting.morning"
  | "home.greeting.afternoon"
  | "home.greeting.evening" {
  if (hour < 5) return "home.greeting.night";
  if (hour < 12) return "home.greeting.morning";
  if (hour < 18) return "home.greeting.afternoon";
  return "home.greeting.evening";
}

export function computeTypeDistribution(
  objectTypes: ObjectType[],
): { total: number; segments: TypeDistributionSegment[] } {
  const nonZero = objectTypes
    .filter((ot) => ot.objectCount > 0)
    .sort((a, b) => b.objectCount - a.objectCount || a.sortOrder - b.sortOrder);
  const total = nonZero.reduce((sum, ot) => sum + ot.objectCount, 0);
  if (total === 0) return { total: 0, segments: [] };
  return {
    total,
    segments: nonZero.map((objectType) => ({
      objectType,
      count: objectType.objectCount,
      pct: (objectType.objectCount / total) * 100,
    })),
  };
}
