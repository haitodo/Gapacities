import React, { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState } from "react";
import type { ObjectType } from "../types/models";
import type { CapacitiesColorKey } from "../utils/palette";
import { en, type TranslationDict, type TranslationKey } from "./locales/en";
import { ja } from "./locales/ja";

export type Language = "en" | "ja";
export type { TranslationKey };

export const LANGUAGE_STORAGE_KEY = "gapacities_language";

const DICTS: Record<Language, TranslationDict> = { en, ja };

export function loadLanguage(): Language {
  try {
    if (typeof localStorage !== "undefined") {
      const saved = localStorage.getItem(LANGUAGE_STORAGE_KEY);
      if (saved === "en" || saved === "ja") return saved;
    }
  } catch {
    // ignore storage errors in restricted environments
  }
  try {
    if (typeof navigator !== "undefined" && typeof navigator.language === "string") {
      return navigator.language.toLowerCase().startsWith("ja") ? "ja" : "en";
    }
  } catch {
    // ignore
  }
  return "en";
}

export function saveLanguage(lang: Language): void {
  try {
    if (typeof localStorage !== "undefined") {
      localStorage.setItem(LANGUAGE_STORAGE_KEY, lang);
    }
  } catch {
    // ignore
  }
}

export function applyDocumentLanguage(lang: Language): void {
  if (typeof document === "undefined") return;
  document.documentElement.lang = lang;
  document.title = translate(lang, "common.appTitle");
}

export function translate(
  lang: Language,
  key: TranslationKey,
  vars?: Record<string, string | number>,
): string {
  const dict = DICTS[lang] || DICTS.en;
  let text = dict[key] ?? DICTS.en[key] ?? key;
  if (vars) {
    for (const [k, v] of Object.entries(vars)) {
      text = text.replaceAll(`{${k}}`, String(v));
    }
  }
  return text;
}

export function isUntitledTitle(title: string): boolean {
  const t = title.trim();
  return t === "" || t === "Untitled" || t === "無題";
}

// ==================== BUILT-IN OBJECT TYPES / PROPERTIES / OPTIONS / COLORS ====================

const BUILTIN_TYPE_LABELS: Record<
  string,
  { en: string; enPlural: string; ja: string; jaPlural: string }
> = {
  daily_note: { en: "Daily Note", enPlural: "Daily Notes", ja: "デイリーノート", jaPlural: "デイリーノート" },
  page: { en: "Page", enPlural: "Pages", ja: "ページ", jaPlural: "ページ" },
  project: { en: "Project", enPlural: "Projects", ja: "プロジェクト", jaPlural: "プロジェクト" },
  concept: { en: "Concept", enPlural: "Concepts", ja: "コンセプト", jaPlural: "コンセプト" },
  book: { en: "Book", enPlural: "Books", ja: "書籍", jaPlural: "書籍" },
  person: { en: "Person", enPlural: "People", ja: "人物", jaPlural: "人物" },
  meeting: { en: "Meeting", enPlural: "Meetings", ja: "ミーティング", jaPlural: "ミーティング" },
  weblink: { en: "Weblink", enPlural: "Weblinks", ja: "Webリンク", jaPlural: "Webリンク" },
  file: { en: "File", enPlural: "Files", ja: "ファイル", jaPlural: "ファイル" },
  image: { en: "Image", enPlural: "Images", ja: "画像", jaPlural: "画像" },
  pdf: { en: "PDF", enPlural: "PDFs", ja: "PDF", jaPlural: "PDF" },
  audio: { en: "Audio", enPlural: "Audios", ja: "音声", jaPlural: "音声" },
  task: { en: "Task", enPlural: "Tasks", ja: "タスク", jaPlural: "タスク" },
  highlight: { en: "Highlight", enPlural: "Highlights", ja: "ハイライト", jaPlural: "ハイライト" },
};

const EN_NAME_TO_SLUG = new Map<string, string>(
  Object.entries(BUILTIN_TYPE_LABELS).map(([slug, v]) => [v.en.toLowerCase(), slug]),
);

const BUILTIN_PROPERTY_LABELS_JA: Record<string, string> = {
  Mood: "気分",
  Status: "ステータス",
  Priority: "優先度",
  "Due Date": "期限",
  Lead: "担当",
  Domain: "分野",
  Maturity: "成熟度",
  Summary: "要約",
  Author: "著者",
  Rating: "評価",
  Year: "出版年",
  Role: "役割",
  Organization: "所属",
  Location: "場所",
  Email: "メール",
  "Meeting Date": "開催日",
  Attendees: "参加者",
  URL: "URL",
  "Source URL": "出典 URL",
  Source: "ソース",
  Color: "カラー",
  Format: "形式",
  Size: "サイズ",
  Completed: "完了",
};

const BUILTIN_OPTION_LABELS_JA: Record<string, string> = {
  Focused: "集中",
  Calm: "穏やか",
  Energized: "充実",
  Reflective: "内省",
  Draft: "下書き",
  Active: "アクティブ",
  Archived: "アーカイブ",
  Reference: "資料",
  Planning: "計画中",
  "In Progress": "進行中",
  Review: "レビュー",
  Done: "完了",
  High: "高",
  high: "高",
  Medium: "中",
  medium: "中",
  Low: "低",
  low: "低",
  Seedling: "種（初期）",
  Budding: "育成中",
  Evergreen: "永続ノート",
  "To Read": "積読",
  Reading: "読書中",
  Completed: "完了",
  Scheduled: "予定",
  Unread: "未読",
  Read: "既読",
  Yellow: "イエロー",
  Green: "グリーン",
  Blue: "ブルー",
  Pink: "ピンク",
  Gray: "グレー",
};

const COLOR_LABELS_JA: Record<CapacitiesColorKey, string> = {
  gray: "グレー",
  red: "レッド",
  orange: "オレンジ",
  amber: "アンバー",
  yellow: "イエロー",
  lime: "ライム",
  green: "グリーン",
  emerald: "エメラルド",
  teal: "ティール",
  cyan: "シアン",
  sky: "スカイ",
  blue: "ブルー",
  indigo: "インディゴ",
  violet: "バイオレット",
  purple: "パープル",
  fuchsia: "フューシャ",
  pink: "ピンク",
  rose: "ローズ",
};

/**
 * Localizes seeded default Object Type singular names when unmodified by the user.
 * Custom user-renamed or custom-created types always display their exact user-defined name.
 */
export function localizeTypeName(
  typeOrName: Pick<ObjectType, "slug" | "name"> | string,
  lang: Language,
  fallbackSlug?: string,
): string {
  const rawName = typeof typeOrName === "string" ? typeOrName : typeOrName.name;
  const slug =
    typeof typeOrName === "string"
      ? fallbackSlug || EN_NAME_TO_SLUG.get(rawName.toLowerCase())
      : typeOrName.slug;
  if (lang !== "ja" || !slug) return rawName;
  const def = BUILTIN_TYPE_LABELS[slug];
  if (def && rawName === def.en) return def.ja;
  return rawName;
}

/**
 * Localizes seeded default Object Type plural names when unmodified by the user.
 */
export function localizeTypePlural(
  ot: Pick<ObjectType, "slug" | "pluralName">,
  lang: Language,
): string {
  if (lang !== "ja") return ot.pluralName;
  const def = BUILTIN_TYPE_LABELS[ot.slug];
  if (def && ot.pluralName === def.enPlural) return def.jaPlural;
  return ot.pluralName;
}

/** Localizes seeded default property labels for display without altering persisted schema keys/labels. */
export function localizePropertyLabel(label: string, lang: Language): string {
  if (lang !== "ja") return label;
  return BUILTIN_PROPERTY_LABELS_JA[label] ?? label;
}

/** Localizes seeded default select/status/priority option values for display while keeping DB values stable. */
export function localizeOptionValue(value: string, lang: Language): string {
  if (lang !== "ja") return value;
  return BUILTIN_OPTION_LABELS_JA[value] ?? value;
}

export function localizeColorLabel(key: CapacitiesColorKey, fallbackEn: string, lang: Language): string {
  return lang === "ja" ? COLOR_LABELS_JA[key] ?? fallbackEn : fallbackEn;
}

// ==================== LOCALE-AWARE DATE FORMATTING ====================

const WEEKDAYS_EN = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"] as const;
const WEEKDAYS_JA = ["日", "月", "火", "水", "木", "金", "土"] as const;

export function getWeekdays(lang: Language): readonly string[] {
  return lang === "ja" ? WEEKDAYS_JA : WEEKDAYS_EN;
}

export function getLocaleTag(lang: Language): string {
  return lang === "ja" ? "ja-JP" : "en-US";
}

const EN_MONTH_YEAR_FMT = new Intl.DateTimeFormat("en-US", { year: "numeric", month: "long" });
const EN_FULL_DATE_FMT = new Intl.DateTimeFormat("en-US", {
  weekday: "short",
  year: "numeric",
  month: "short",
  day: "numeric",
});
const EN_PADDED_DAILY_FMT = new Intl.DateTimeFormat("en-US", {
  weekday: "long",
  year: "numeric",
  month: "long",
  day: "numeric",
});

export function formatMonthYear(year: number, monthIndex: number, lang: Language): string {
  if (lang === "ja") {
    return `${year}年 ${monthIndex + 1}月`;
  }
  return EN_MONTH_YEAR_FMT.format(new Date(year, monthIndex, 1));
}

export function formatFullDate(date: Date, lang: Language): string {
  if (lang === "ja") {
    return `${date.getFullYear()}年${date.getMonth() + 1}月${date.getDate()}日 (${WEEKDAYS_JA[date.getDay()]})`;
  }
  return EN_FULL_DATE_FMT.format(date);
}

export function formatPaddedDailyHeading(date: Date, lang: Language): string {
  if (lang === "ja") {
    return `${date.getFullYear()}年${String(date.getMonth() + 1).padStart(2, "0")}月${String(date.getDate()).padStart(2, "0")}日 (${WEEKDAYS_JA[date.getDay()]})`;
  }
  return EN_PADDED_DAILY_FMT.format(date);
}

export function formatThreeDayDate(date: Date, lang: Language): string {
  if (lang === "ja") {
    return `${date.getMonth() + 1}/${date.getDate()} (${WEEKDAYS_JA[date.getDay()]})`;
  }
  return `${WEEKDAYS_EN[date.getDay()]}, ${date.getMonth() + 1}/${date.getDate()}`;
}

// ==================== REACT CONTEXT & HOOK ====================

export interface I18nContextValue {
  lang: Language;
  locale: string;
  setLang: (lang: Language) => void;
  toggleLang: () => Language;
  t: (key: TranslationKey, vars?: Record<string, string | number>) => string;
  typeName: (typeOrName: Pick<ObjectType, "slug" | "name"> | string, fallbackSlug?: string) => string;
  typePlural: (ot: Pick<ObjectType, "slug" | "pluralName">) => string;
  propLabel: (label: string) => string;
  optLabel: (value: string) => string;
  colorLabel: (key: CapacitiesColorKey, fallbackEn: string) => string;
  weekdays: readonly string[];
}

const I18nContext = createContext<I18nContextValue | null>(null);

export const I18nProvider: React.FC<{ children: React.ReactNode }> = ({ children }) => {
  const [lang, setLangState] = useState<Language>(() => loadLanguage());
  const langRef = useRef<Language>(lang);
  langRef.current = lang;

  useEffect(() => {
    saveLanguage(lang);
    applyDocumentLanguage(lang);
  }, [lang]);

  const setLang = useCallback((next: Language) => {
    langRef.current = next;
    setLangState(next);
  }, []);

  const toggleLang = useCallback((): Language => {
    const nextLang: Language = langRef.current === "en" ? "ja" : "en";
    langRef.current = nextLang;
    setLangState(nextLang);
    return nextLang;
  }, []);

  const value = useMemo<I18nContextValue>(
    () => ({
      lang,
      locale: getLocaleTag(lang),
      setLang,
      toggleLang,
      t: (key, vars) => translate(lang, key, vars),
      typeName: (typeOrName, fallbackSlug) => localizeTypeName(typeOrName, lang, fallbackSlug),
      typePlural: (ot) => localizeTypePlural(ot, lang),
      propLabel: (label) => localizePropertyLabel(label, lang),
      optLabel: (val) => localizeOptionValue(val, lang),
      colorLabel: (key, fallbackEn) => localizeColorLabel(key, fallbackEn, lang),
      weekdays: getWeekdays(lang),
    }),
    [lang, setLang, toggleLang],
  );

  return <I18nContext.Provider value={value}>{children}</I18nContext.Provider>;
};

export function useI18n(): I18nContextValue {
  const ctx = useContext(I18nContext);
  if (!ctx) {
    throw new Error("useI18n must be used within an I18nProvider");
  }
  return ctx;
}
