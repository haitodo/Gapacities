import type {
  DashboardActivityDay,
  ObjectSummary,
  ObjectType,
  TypeLastActivity,
} from "../types/models";
import type { Language } from "../i18n";
import { addDaysYmd, parseYmd } from "./dates";
import type { HeatmapMode, HomeTypeSortMode } from "./preferences";

export type HeatmapPeriod = "rolling" | number;

export interface HeatmapCell {
  date: string;
  value: number;
  level: 0 | 1 | 2 | 3 | 4;
  isFuture: boolean;
  isOutside: boolean;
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
  weekCount: number;
  period: HeatmapPeriod;
  monthLabels: HeatmapMonthLabel[];
  maxValue: number;
  scaleMax: number;
  activeDayCount: number;
  totalValue: number;
  remainingDaysInYear: number | null;
  hasFutureCells: boolean;
}

export interface PeriodActiveDayCounts {
  rolling: number;
  byYear: Map<number, number>;
  years: number[];
}

export interface TypeDistributionSegment {
  objectType: ObjectType;
  count: number;
  pct: number;
}

const MIN_SCALE_BASELINE: Record<HeatmapMode, number> = {
  all: 8,
  created: 4,
  updated: 4,
};

export function getHeatmapValue(
  day: DashboardActivityDay | undefined,
  mode: HeatmapMode,
): number {
  if (!day) return 0;
  if (mode === "created") return day.createdCount;
  if (mode === "updated") return day.updatedCount;
  return day.totalScore;
}

/**
 * Computes a stabilized intensity scale maximum across the full activity history:
 * max(modeBaseline, 95th percentile of non-zero daily values up to today).
 * Prevents early-January 1-edit days from saturating level 4 and prevents
 * single bulk-import outlier days from washing out normal activity across years.
 */
export function computeStableScaleMax(
  activityDays: DashboardActivityDay[],
  todayYmd: string,
  mode: HeatmapMode,
): number {
  const values: number[] = [];
  for (const d of activityDays) {
    if (d.date > todayYmd) continue;
    const v = getHeatmapValue(d, mode);
    if (v > 0) values.push(v);
  }
  const minBaseline = MIN_SCALE_BASELINE[mode];
  if (values.length === 0) return minBaseline;
  values.sort((a, b) => a - b);
  const p95Index = Math.min(values.length - 1, Math.floor((values.length - 1) * 0.95));
  return Math.max(minBaseline, values[p95Index]);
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

function formatYearBoundaryJanLabel(year: number, lang: Language): string {
  if (lang === "ja") {
    return `${year}/1月`;
  }
  return `Jan '${String(year).slice(-2)}`;
}

function isLeapYear(year: number): boolean {
  return (year % 4 === 0 && year % 100 !== 0) || year % 400 === 0;
}

function diffDaysYmd(startYmd: string, endYmd: string): number {
  const [sy, sm, sd] = startYmd.split("-").map(Number);
  const [ey, em, ed] = endYmd.split("-").map(Number);
  const a = Date.UTC(sy, (sm || 1) - 1, sd || 1);
  const b = Date.UTC(ey, (em || 1) - 1, ed || 1);
  return Math.round((b - a) / 86_400_000);
}

function getRollingGridStartYmd(todayYmd: string, weekCount: number): string {
  const todayDate = parseYmd(todayYmd);
  const endOffset = 6 - todayDate.getDay(); // align last row to Saturday (row 6)
  const gridEndYmd = addDaysYmd(todayYmd, endOffset);
  return addDaysYmd(gridEndYmd, -(weekCount * 7 - 1));
}

/**
 * Computes active-day counts per available period for the period selector dropdown,
 * staying strictly aligned with the current `mode` and rolling grid window.
 */
export function computePeriodActiveDayCounts(
  activityDays: DashboardActivityDay[],
  availableYears: number[] | undefined,
  todayYmd: string,
  mode: HeatmapMode,
  rollingWeekCount = 53,
): PeriodActiveDayCounts {
  const todayYear = parseYmd(todayYmd).getFullYear();
  const yearSet = new Set<number>([todayYear]);
  for (const y of availableYears ?? []) {
    if (Number.isInteger(y) && y <= todayYear) {
      yearSet.add(y);
    }
  }

  const rollingStartYmd = getRollingGridStartYmd(todayYmd, rollingWeekCount);
  let rolling = 0;
  const byYear = new Map<number, number>();

  for (const d of activityDays) {
    if (d.date > todayYmd) continue;
    const y = Number(d.date.slice(0, 4));
    if (Number.isInteger(y) && y <= todayYear) {
      yearSet.add(y);
    }
    const val = getHeatmapValue(d, mode);
    if (val <= 0) continue;
    if (d.date >= rollingStartYmd) {
      rolling += 1;
    }
    if (Number.isInteger(y) && y <= todayYear) {
      byYear.set(y, (byYear.get(y) ?? 0) + 1);
    }
  }

  const years = Array.from(yearSet).sort((a, b) => b - a);
  return { rolling, byYear, years };
}

/**
 * Builds a GitHub-style Sunday-aligned heatmap grid for either:
 * - `"rolling"`: last `rollingWeekCount` (default 53) weeks ending on the week containing `todayYmd`
 * - `year` (e.g. `2026`): full calendar year Jan 1 – Dec 31 (53 or 54 weeks), marking future days
 *   within the current year as non-interactive `isFuture` ghost cells and out-of-year padding as `isOutside`.
 */
export function buildHeatmapGrid(
  activityDays: DashboardActivityDay[],
  todayYmd: string,
  mode: HeatmapMode,
  lang: Language,
  period: HeatmapPeriod = "rolling",
  rollingWeekCount = 53,
): HeatmapGridData {
  const byDate = new Map<string, DashboardActivityDay>();
  for (const d of activityDays) {
    byDate.set(d.date, d);
  }

  const todayDate = parseYmd(todayYmd);
  const todayYear = todayDate.getFullYear();
  const scaleMax = computeStableScaleMax(activityDays, todayYmd, mode);

  const isCalendarYear = typeof period === "number";
  let weekCount: number;
  let gridStartYmd: string;
  let rangeStartYmd: string;
  let rangeEndYmd: string;
  let remainingDaysInYear: number | null = null;

  if (isCalendarYear) {
    const year = period;
    const jan1 = `${year}-01-01`;
    const dec31 = `${year}-12-31`;
    const jan1Dow = parseYmd(jan1).getDay();
    const daysInYear = isLeapYear(year) ? 366 : 365;
    weekCount = Math.ceil((jan1Dow + daysInYear) / 7);
    gridStartYmd = addDaysYmd(jan1, -jan1Dow);
    rangeStartYmd = jan1;
    rangeEndYmd = dec31;
    if (year === todayYear) {
      remainingDaysInYear = Math.max(0, diffDaysYmd(todayYmd, dec31));
    }
  } else {
    weekCount = rollingWeekCount;
    gridStartYmd = getRollingGridStartYmd(todayYmd, weekCount);
    rangeStartYmd = gridStartYmd;
    rangeEndYmd = todayYmd;
  }

  // Pass 1: collect raw values and compute window statistics (excluding outside & future dates)
  const rawWeeks: Array<
    Array<{
      date: string;
      isFuture: boolean;
      isOutside: boolean;
      isToday: boolean;
      day: DashboardActivityDay | undefined;
      value: number;
    }>
  > = [];

  let maxValue = 0;
  let activeDayCount = 0;
  let totalValue = 0;
  let hasFutureCells = false;

  let cursor = gridStartYmd;
  for (let w = 0; w < weekCount; w++) {
    const col = [];
    for (let r = 0; r < 7; r++) {
      const isOutside = isCalendarYear
        ? cursor < rangeStartYmd || cursor > rangeEndYmd
        : cursor > todayYmd;
      const isFuture = isCalendarYear
        ? !isOutside && cursor > todayYmd
        : cursor > todayYmd;
      const isToday = !isOutside && cursor === todayYmd;
      const isInteractive = !isOutside && !isFuture;
      if (isCalendarYear && isFuture) {
        hasFutureCells = true;
      }

      const day = isInteractive ? byDate.get(cursor) : undefined;
      const value = isInteractive ? getHeatmapValue(day, mode) : 0;
      if (isInteractive) {
        if (value > maxValue) maxValue = value;
        if (value > 0) {
          activeDayCount += 1;
          totalValue += value;
        }
      }
      col.push({ date: cursor, isFuture, isOutside, isToday, day, value });
      cursor = addDaysYmd(cursor, 1);
    }
    rawWeeks.push(col);
  }

  // Pass 2: quantize into 0..4 levels using the stabilized all-history scale
  const weeks: HeatmapCell[][] = rawWeeks.map((col) =>
    col.map((c) => ({
      date: c.date,
      value: c.value,
      level: c.isOutside || c.isFuture ? 0 : computeIntensityLevel(c.value, scaleMax),
      isFuture: c.isFuture,
      isOutside: c.isOutside,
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
    let label: string | null = null;

    if (isCalendarYear) {
      for (const cell of col) {
        if (cell.isOutside) continue;
        const d = parseYmd(cell.date);
        if (d.getDate() === 1) {
          label = formatShortMonthLabel(d.getMonth(), lang);
          break;
        }
      }
    } else if (w === 0) {
      const firstDay = parseYmd(col[0].date);
      if (firstDay.getDate() <= 7) {
        label = formatShortMonthLabel(firstDay.getMonth(), lang);
      }
    } else {
      for (const cell of col) {
        if (cell.isOutside || cell.isFuture) continue;
        const d = parseYmd(cell.date);
        if (d.getDate() === 1) {
          label =
            d.getMonth() === 0
              ? formatYearBoundaryJanLabel(d.getFullYear(), lang)
              : formatShortMonthLabel(d.getMonth(), lang);
          break;
        }
      }
    }

    if (label !== null && w - lastLabelCol >= 3) {
      monthLabels.push({
        colIndex: w,
        label,
      });
      lastLabelCol = w;
    }
  }

  return {
    weeks,
    weekCount,
    period,
    monthLabels,
    maxValue,
    scaleMax,
    activeDayCount,
    totalValue,
    remainingDaysInYear,
    hasFutureCells,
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

export const HOME_TYPES_COLLAPSED_ROWS = 2;

export function parseGridTrackCount(gridTemplateColumns: string | null | undefined): number {
  if (!gridTemplateColumns) return 0;
  const trimmed = gridTemplateColumns.trim();
  if (!trimmed || trimmed === "none") return 0;
  // Ignore raw unresolved CSS functions such as `repeat(...)` (e.g. jsdom / pre-layout)
  if (trimmed.includes("(")) return 0;
  return trimmed.split(/\s+/).filter(Boolean).length;
}

export function computeTypeGridColumnCount(
  containerWidth: number,
  minCardWidth = 195,
  gap = 10,
): number {
  if (!Number.isFinite(containerWidth) || containerWidth <= 0) return 4;
  return Math.max(1, Math.floor((containerWidth + gap) / (minCardWidth + gap)));
}

export function computeHomeTypesRowLimit(
  columnCount: number,
  maxRows = HOME_TYPES_COLLAPSED_ROWS,
): number {
  const safeCols = Math.max(1, Math.floor(columnCount));
  const safeRows = Math.max(1, Math.floor(maxRows));
  return safeCols * safeRows;
}

function parseIsoMillis(iso?: string | null): number | null {
  if (!iso) return null;
  const ms = Date.parse(iso);
  return Number.isFinite(ms) ? ms : null;
}

export function buildFallbackTypeActivities(recentObjects: ObjectSummary[]): TypeLastActivity[] {
  const byType = new Map<string, { lastCreatedAt: string | null; lastUpdatedAt: string | null }>();
  for (const obj of recentObjects) {
    const cur = byType.get(obj.typeId) ?? { lastCreatedAt: null, lastUpdatedAt: null };
    const createdMs = parseIsoMillis(obj.createdAt);
    const curCreatedMs = parseIsoMillis(cur.lastCreatedAt);
    if (createdMs !== null && (curCreatedMs === null || createdMs > curCreatedMs)) {
      cur.lastCreatedAt = obj.createdAt;
    }
    const updatedMs = parseIsoMillis(obj.updatedAt);
    const curUpdatedMs = parseIsoMillis(cur.lastUpdatedAt);
    if (updatedMs !== null && (curUpdatedMs === null || updatedMs > curUpdatedMs)) {
      cur.lastUpdatedAt = obj.updatedAt;
    }
    byType.set(obj.typeId, cur);
  }
  const out: TypeLastActivity[] = [];
  for (const [typeId, v] of byType.entries()) {
    out.push({ typeId, lastCreatedAt: v.lastCreatedAt, lastUpdatedAt: v.lastUpdatedAt });
  }
  return out;
}

function getTypeRecencyMs(
  ot: ObjectType,
  activity: TypeLastActivity | undefined,
): number | null {
  if (ot.objectCount > 0) {
    const createdMs = parseIsoMillis(activity?.lastCreatedAt);
    const updatedMs = parseIsoMillis(activity?.lastUpdatedAt);
    if (createdMs !== null && updatedMs !== null) {
      return Math.max(createdMs, updatedMs);
    }
    return createdMs ?? updatedMs;
  }
  // Newly created empty custom types stay surfaced so users can add their first item right away,
  // while unused built-in types stay grouped after active types in sidebar order.
  if (!ot.isBuiltin) {
    return parseIsoMillis(ot.createdAt);
  }
  return null;
}

export function sortObjectTypesForHome(
  objectTypes: ObjectType[],
  sortMode: HomeTypeSortMode,
  typeLastActivities?: TypeLastActivity[],
): ObjectType[] {
  if (objectTypes.length <= 1) return objectTypes.slice();

  if (sortMode === "custom") {
    return objectTypes.slice().sort((a, b) => a.sortOrder - b.sortOrder);
  }

  if (sortMode === "count") {
    return objectTypes
      .slice()
      .sort((a, b) => b.objectCount - a.objectCount || a.sortOrder - b.sortOrder);
  }

  const activityMap = new Map<string, TypeLastActivity>();
  for (const row of typeLastActivities ?? []) {
    activityMap.set(row.typeId, row);
  }

  const scored = objectTypes.map((ot, idx) => ({
    ot,
    idx,
    recencyMs: getTypeRecencyMs(ot, activityMap.get(ot.id)),
  }));

  scored.sort((a, b) => {
    if (a.recencyMs !== null && b.recencyMs !== null) {
      if (b.recencyMs !== a.recencyMs) return b.recencyMs - a.recencyMs;
    } else if (a.recencyMs !== null) {
      return -1;
    } else if (b.recencyMs !== null) {
      return 1;
    }
    if (b.ot.objectCount !== a.ot.objectCount) {
      return b.ot.objectCount - a.ot.objectCount;
    }
    if (a.ot.sortOrder !== b.ot.sortOrder) {
      return a.ot.sortOrder - b.ot.sortOrder;
    }
    return a.idx - b.idx;
  });

  return scored.map((entry) => entry.ot);
}
