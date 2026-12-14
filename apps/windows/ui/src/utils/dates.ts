/** Local-timezone YYYY-MM-DD helpers (avoids UTC off-by-one bug in JST/positive UTC offsets). */

export function toLocalYmd(d: Date): string {
  const y = d.getFullYear();
  const m = String(d.getMonth() + 1).padStart(2, "0");
  const day = String(d.getDate()).padStart(2, "0");
  return `${y}-${m}-${day}`;
}

export function getLocalTodayYmd(): string {
  return toLocalYmd(new Date());
}

export function parseYmd(s: string): Date {
  const [y, m, d] = s.split("-").map(Number);
  return new Date(y, (m || 1) - 1, d || 1);
}

export function addDaysYmd(ymd: string, delta: number): string {
  const d = parseYmd(ymd);
  d.setDate(d.getDate() + delta);
  return toLocalYmd(d);
}

import { loadLanguage, translate, type Language } from "../i18n";

const EN_SHORT_NO_YEAR_FMT = new Intl.DateTimeFormat("en-US", {
  month: "short",
  day: "numeric",
});
const EN_SHORT_WITH_YEAR_FMT = new Intl.DateTimeFormat("en-US", {
  month: "short",
  day: "numeric",
  year: "numeric",
});

export function formatShortDate(iso: string, lang?: Language): string {
  try {
    const activeLang = lang ?? loadLanguage();
    const d = new Date(iso);
    const now = new Date();
    const today = toLocalYmd(now);
    const ymd = toLocalYmd(d);
    if (ymd === today) {
      const hh = String(d.getHours()).padStart(2, "0");
      const mm = String(d.getMinutes()).padStart(2, "0");
      return `${translate(activeLang, "common.today")} ${hh}:${mm}`;
    }
    const yesterday = addDaysYmd(today, -1);
    if (ymd === yesterday) {
      return translate(activeLang, "common.yesterday");
    }
    if (activeLang === "ja") {
      return `${d.getFullYear()}/${d.getMonth() + 1}/${d.getDate()}`;
    }
    return d.getFullYear() === now.getFullYear()
      ? EN_SHORT_NO_YEAR_FMT.format(d)
      : EN_SHORT_WITH_YEAR_FMT.format(d);
  } catch {
    return iso;
  }
}
