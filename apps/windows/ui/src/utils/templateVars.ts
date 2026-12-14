import type { Language } from "../i18n";
import type { BlockInput } from "../types/models";

export interface TemplateVarPreset {
  token: string;
  category: "date" | "time" | "relative" | "calendar";
  labelJa: string;
  labelEn: string;
  keywords: string;
}

export const TEMPLATE_VARIABLE_PRESETS: readonly TemplateVarPreset[] = [
  {
    token: "{{date}}",
    category: "date",
    labelJa: "今日の日付 (ISO)",
    labelEn: "Today's date (ISO)",
    keywords: "date today iso 今日 日付",
  },
  {
    token: "{{date:YYYY/MM/DD (ddd)}}",
    category: "date",
    labelJa: "日付と曜日",
    labelEn: "Date with weekday",
    keywords: "date slash weekday 曜日 日付",
  },
  {
    token: "{{date:YYYY年M月D日 (ddd)}}",
    category: "date",
    labelJa: "日本語の日付",
    labelEn: "Japanese full date",
    keywords: "date ja 年月日 日付",
  },
  {
    token: "{{time}}",
    category: "time",
    labelJa: "現在時刻",
    labelEn: "Current time",
    keywords: "time now clock 時刻 時間",
  },
  {
    token: "{{datetime}}",
    category: "time",
    labelJa: "現在の日時",
    labelEn: "Date & time",
    keywords: "datetime timestamp 日時",
  },
  {
    token: "{{tomorrow}}",
    category: "relative",
    labelJa: "明日の日付",
    labelEn: "Tomorrow's date",
    keywords: "tomorrow next 明日 翌日",
  },
  {
    token: "{{yesterday}}",
    category: "relative",
    labelJa: "昨日の日付",
    labelEn: "Yesterday's date",
    keywords: "yesterday prev 昨日 前日",
  },
  {
    token: "{{weekday}}",
    category: "calendar",
    labelJa: "曜日 (短縮)",
    labelEn: "Weekday (short)",
    keywords: "weekday day short 曜日",
  },
  {
    token: "{{weekday_full}}",
    category: "calendar",
    labelJa: "曜日 (フル)",
    labelEn: "Weekday (full)",
    keywords: "weekday full 曜日",
  },
  {
    token: "{{week}}",
    category: "calendar",
    labelJa: "ISO週番号",
    labelEn: "ISO week",
    keywords: "week iso 週 週番号",
  },
  {
    token: "{{month}}",
    category: "calendar",
    labelJa: "年月 (YYYY-MM)",
    labelEn: "Year & month",
    keywords: "month 年月 月",
  },
  {
    token: "{{year}}",
    category: "calendar",
    labelJa: "年 (YYYY)",
    labelEn: "Year",
    keywords: "year 年",
  },
] as const;

function pad2(n: number): string {
  return String(n).padStart(2, "0");
}

function pad4(n: number): string {
  return String(n).padStart(4, "0");
}

function formatYmd(d: Date): string {
  return `${pad4(d.getFullYear())}-${pad2(d.getMonth() + 1)}-${pad2(d.getDate())}`;
}

function addDaysLocal(d: Date, delta: number): Date {
  const next = new Date(d.getFullYear(), d.getMonth(), d.getDate());
  next.setDate(next.getDate() + delta);
  return next;
}

function addOneMonthClamped(d: Date): Date {
  const year = d.getMonth() === 11 ? d.getFullYear() + 1 : d.getFullYear();
  const month = (d.getMonth() + 1) % 12;
  const maxDay = new Date(year, month + 1, 0).getDate();
  return new Date(year, month, Math.min(d.getDate(), maxDay));
}

function computeIsoWeek(d: Date): { year: number; week: number } {
  const utc = new Date(Date.UTC(d.getFullYear(), d.getMonth(), d.getDate()));
  const dayNum = utc.getUTCDay() || 7;
  utc.setUTCDate(utc.getUTCDate() + 4 - dayNum);
  const yearStart = new Date(Date.UTC(utc.getUTCFullYear(), 0, 1));
  const week = Math.ceil(((utc.getTime() - yearStart.getTime()) / 86400000 + 1) / 7);
  return { year: utc.getUTCFullYear(), week };
}

function weekdayNames(dayIndex: number, isJa: boolean): [string, string] {
  const ja: [string, string][] = [
    ["日", "日曜日"],
    ["月", "月曜日"],
    ["火", "火曜日"],
    ["水", "水曜日"],
    ["木", "木曜日"],
    ["金", "金曜日"],
    ["土", "土曜日"],
  ];
  const en: [string, string][] = [
    ["Sun", "Sunday"],
    ["Mon", "Monday"],
    ["Tue", "Tuesday"],
    ["Wed", "Wednesday"],
    ["Thu", "Thursday"],
    ["Fri", "Friday"],
    ["Sat", "Saturday"],
  ];
  return (isJa ? ja : en)[dayIndex] || (isJa ? ja[0] : en[0]);
}

function monthNames(month1Based: number, isJa: boolean): [string, string] {
  if (isJa) {
    const label = `${month1Based}月`;
    return [label, label];
  }
  const en: [string, string][] = [
    ["Jan", "January"],
    ["Feb", "February"],
    ["Mar", "March"],
    ["Apr", "April"],
    ["May", "May"],
    ["Jun", "June"],
    ["Jul", "July"],
    ["Aug", "August"],
    ["Sep", "September"],
    ["Oct", "October"],
    ["Nov", "November"],
    ["Dec", "December"],
  ];
  return en[Math.max(0, Math.min(11, month1Based - 1))];
}

function parseYmdOrFallback(ymd: string | null | undefined, fallback: Date): Date {
  if (!ymd) return new Date(fallback.getFullYear(), fallback.getMonth(), fallback.getDate());
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(ymd.trim());
  if (!m) return new Date(fallback.getFullYear(), fallback.getMonth(), fallback.getDate());
  const parsed = new Date(Number(m[1]), Number(m[2]) - 1, Number(m[3]));
  if (Number.isNaN(parsed.getTime())) {
    return new Date(fallback.getFullYear(), fallback.getMonth(), fallback.getDate());
  }
  return parsed;
}

/**
 * Client-side 1:1 mirror of Rust `resolve_relative_date_token` (`templates.rs`).
 */
export function resolveRelativeDateToken(raw: string, baseDate = new Date()): string | null {
  const norm = raw.trim().toLowerCase();
  const target = new Date(baseDate.getFullYear(), baseDate.getMonth(), baseDate.getDate());
  switch (norm) {
    case "$today":
    case "@today":
      return formatYmd(target);
    case "$yesterday":
    case "@yesterday":
      return formatYmd(addDaysLocal(target, -1));
    case "$tomorrow":
    case "@tomorrow":
      return formatYmd(addDaysLocal(target, 1));
    case "$next_week":
    case "@next_week":
      return formatYmd(addDaysLocal(target, 7));
    case "$next_month":
    case "@next_month":
      return formatYmd(addOneMonthClamped(target));
    default:
      return null;
  }
}

function formatCustomDatePattern(
  pattern: string,
  d: Date,
  now: Date,
  isJa: boolean,
): string {
  const isoWk = computeIsoWeek(d);
  const [wdShort, wdLong] = weekdayNames(d.getDay(), isJa);
  const [moShort, moLong] = monthNames(d.getMonth() + 1, isJa);

  let out = "";
  let i = 0;
  while (i < pattern.length) {
    const rest = pattern.slice(i);
    if (rest.startsWith("[")) {
      const endRel = rest.slice(1).indexOf("]");
      if (endRel >= 0) {
        out += rest.slice(1, 1 + endRel);
        i += endRel + 2;
        continue;
      }
    }
    if (rest.startsWith("YYYY") || rest.startsWith("yyyy")) {
      out += pad4(d.getFullYear());
      i += 4;
    } else if (rest.startsWith("GGGG")) {
      out += pad4(isoWk.year);
      i += 4;
    } else if (rest.startsWith("MMMM")) {
      out += moLong;
      i += 4;
    } else if (rest.startsWith("dddd")) {
      out += wdLong;
      i += 4;
    } else if (rest.startsWith("MMM")) {
      out += moShort;
      i += 3;
    } else if (rest.startsWith("ddd")) {
      out += wdShort;
      i += 3;
    } else if (rest.startsWith("YY")) {
      out += pad2(((d.getFullYear() % 100) + 100) % 100);
      i += 2;
    } else if (rest.startsWith("MM")) {
      out += pad2(d.getMonth() + 1);
      i += 2;
    } else if (rest.startsWith("DD")) {
      out += pad2(d.getDate());
      i += 2;
    } else if (rest.startsWith("WW")) {
      out += pad2(isoWk.week);
      i += 2;
    } else if (rest.startsWith("HH")) {
      out += pad2(now.getHours());
      i += 2;
    } else if (rest.startsWith("mm")) {
      out += pad2(now.getMinutes());
      i += 2;
    } else if (rest.startsWith("ss")) {
      out += pad2(now.getSeconds());
      i += 2;
    } else if (rest.startsWith("M")) {
      out += String(d.getMonth() + 1);
      i += 1;
    } else if (rest.startsWith("D")) {
      out += String(d.getDate());
      i += 1;
    } else if (rest.startsWith("W")) {
      out += String(isoWk.week);
      i += 1;
    } else {
      out += rest[0];
      i += 1;
    }
  }
  return out;
}

function evaluateSingleToken(
  expr: string,
  targetDate: Date,
  now: Date,
  isJa: boolean,
): string | null {
  const trimmed = expr.trim();
  if (!trimmed || trimmed.length > 80) return null;
  const colonIdx = trimmed.indexOf(":");
  const key = (colonIdx >= 0 ? trimmed.slice(0, colonIdx) : trimmed).trim().toLowerCase();
  const argOpt = colonIdx >= 0 ? trimmed.slice(colonIdx + 1).trim() : null;

  switch (key) {
    case "date":
    case "today":
      if (argOpt === null) return formatYmd(targetDate);
      return argOpt ? formatCustomDatePattern(argOpt, targetDate, now, isJa) : null;
    case "time":
      if (argOpt === null) return `${pad2(now.getHours())}:${pad2(now.getMinutes())}`;
      return argOpt ? formatCustomDatePattern(argOpt, targetDate, now, isJa) : null;
    case "datetime":
      if (argOpt === null) {
        return `${formatYmd(targetDate)} ${pad2(now.getHours())}:${pad2(now.getMinutes())}`;
      }
      return argOpt ? formatCustomDatePattern(argOpt, targetDate, now, isJa) : null;
    case "yesterday": {
      const prev = addDaysLocal(targetDate, -1);
      if (argOpt === null) return formatYmd(prev);
      return argOpt ? formatCustomDatePattern(argOpt, prev, now, isJa) : null;
    }
    case "tomorrow": {
      const next = addDaysLocal(targetDate, 1);
      if (argOpt === null) return formatYmd(next);
      return argOpt ? formatCustomDatePattern(argOpt, next, now, isJa) : null;
    }
    case "weekday":
      return argOpt === null ? weekdayNames(targetDate.getDay(), isJa)[0] : null;
    case "weekday_full":
      return argOpt === null ? weekdayNames(targetDate.getDay(), isJa)[1] : null;
    case "week": {
      if (argOpt !== null) return null;
      const iw = computeIsoWeek(targetDate);
      return `${pad4(iw.year)}-W${pad2(iw.week)}`;
    }
    case "month":
      return argOpt === null
        ? `${pad4(targetDate.getFullYear())}-${pad2(targetDate.getMonth() + 1)}`
        : null;
    case "year":
      return argOpt === null ? pad4(targetDate.getFullYear()) : null;
    default:
      return null;
  }
}

/**
 * Client-side 1:1 mirror of Rust `resolve_template_variables` (`templates.rs`)
 * for instant live preview in Template Studio and autocomplete popovers.
 */
export function resolveTemplateVariables(
  raw: string,
  lang: Language,
  now = new Date(),
  targetDateYmd?: string | null,
): string {
  if (!raw || !raw.includes("{")) return raw;
  const targetDate = parseYmdOrFallback(targetDateYmd, now);
  const isJa = lang === "ja";

  let out = "";
  let i = 0;
  while (i < raw.length) {
    const rest = raw.slice(i);
    if (rest.startsWith("{{")) {
      const closeRel = rest.slice(2).indexOf("}}");
      if (closeRel >= 0) {
        const inner = rest.slice(2, 2 + closeRel);
        if (!inner.includes("\n")) {
          const val = evaluateSingleToken(inner, targetDate, now, isJa);
          if (val !== null) {
            out += val;
            i += 4 + closeRel;
            continue;
          }
        }
      }
    } else if (rest.startsWith("{")) {
      const closeRel = rest.slice(1).indexOf("}");
      if (closeRel >= 0) {
        const inner = rest.slice(1, 1 + closeRel);
        if (!inner.includes("{") && !inner.includes("\n")) {
          const val = evaluateSingleToken(inner, targetDate, now, isJa);
          if (val !== null) {
            out += val;
            i += 2 + closeRel;
            continue;
          }
        }
      }
    }
    out += rest[0];
    i += 1;
  }
  return out;
}

export function hasExpandableTemplateVariables(raw: string, lang: Language = "ja"): boolean {
  if (!raw || !raw.includes("{")) return false;
  return resolveTemplateVariables(raw, lang) !== raw;
}

export function resolveTemplateBlocksPreview(
  blocks: readonly BlockInput[],
  lang: Language,
  now = new Date(),
): BlockInput[] {
  return blocks.map((b) => {
    const isCode = b.blockType === "code";
    const content = isCode ? b.content : resolveTemplateVariables(b.content, lang, now);
    const nextProps: Record<string, unknown> = { ...(b.props || {}) };
    if (content !== b.content) {
      delete nextProps.rich;
    }
    if (!isCode) {
      for (const key of ["details", "caption", "label"] as const) {
        const val = nextProps[key];
        if (typeof val === "string") {
          const expanded = resolveTemplateVariables(val, lang, now);
          if (expanded !== val) {
            nextProps[key] = expanded;
            if (key === "details") delete nextProps.detailsRich;
          }
        }
      }
    }
    if (typeof nextProps.dueDate === "string") {
      const rel = resolveRelativeDateToken(nextProps.dueDate, now);
      if (rel) {
        nextProps.dueDate = rel;
      } else if (nextProps.dueDate.includes("{")) {
        nextProps.dueDate = resolveTemplateVariables(nextProps.dueDate, lang, now);
      }
    }
    return {
      ...b,
      content,
      props: nextProps,
    };
  });
}
