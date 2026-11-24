import { describe, expect, it, vi } from "vitest";
import { extractErrorMessage } from "../../api/client";
import { formatShortDate } from "../../utils/dates";
import {
  formatFullDate,
  formatMonthYear,
  formatPaddedDailyHeading,
  formatThreeDayDate,
  getWeekdays,
  isUntitledTitle,
  LANGUAGE_STORAGE_KEY,
  loadLanguage,
  localizeColorLabel,
  localizeOptionValue,
  localizePropertyLabel,
  localizeTypeName,
  localizeTypePlural,
  saveLanguage,
  translate,
  type TranslationKey,
} from "../index";
import { en } from "../locales/en";
import { ja } from "../locales/ja";

function extractPlaceholders(template: string): string[] {
  const matches = template.match(/\{[a-zA-Z0-9_]+\}/g) ?? [];
  return Array.from(new Set(matches)).sort();
}

describe("i18n dictionaries (en & ja parity)", () => {
  it("has identical translation keys between en and ja", () => {
    const enKeys = Object.keys(en).sort();
    const jaKeys = Object.keys(ja).sort();
    expect(jaKeys).toEqual(enKeys);
    expect(enKeys.length).toBeGreaterThan(200);
  });

  it("keeps placeholder variables identical between en and ja for every key", () => {
    const keys = Object.keys(en) as TranslationKey[];
    for (const key of keys) {
      expect(extractPlaceholders(ja[key]), `Placeholder mismatch on key "${key}"`).toEqual(
        extractPlaceholders(en[key]),
      );
    }
  });

  it("has non-empty translations for all non-affix keys", () => {
    const allowedEmptyInEn = new Set<string>([
      "cmd.createAsSuffix",
      "editor.popover.createAndLinkAsSuffix",
      "editor.popover.createAndAttachTagSuffix",
      "editor.popover.quickCreateItemSuffix",
      "object.tags.createAttachSuffix",
      "object.eyebrow.createColSuffix",
    ]);
    const allowedEmptyInJa = new Set<string>([
      "weblink.emptyHintLine2",
      "editor.popover.createAndLinkAs",
    ]);
    for (const key of Object.keys(en) as TranslationKey[]) {
      if (!allowedEmptyInEn.has(key)) {
        expect(en[key].trim().length, `Empty EN translation for "${key}"`).toBeGreaterThan(0);
      }
      if (!allowedEmptyInJa.has(key)) {
        expect(ja[key].trim().length, `Empty JA translation for "${key}"`).toBeGreaterThan(0);
      }
    }
  });
});

describe("i18n core translation & persistence", () => {
  it("interpolates variables in both English and Japanese", () => {
    expect(translate("en", "object.toast.typeChanged", { name: "Project" })).toBe(
      'Changed object type to "Project"',
    );
    expect(translate("ja", "object.toast.typeChanged", { name: "プロジェクト" })).toBe(
      "オブジェクトタイプを「プロジェクト」に変更しました",
    );
    expect(translate("en", "settings.types.objectCount", { count: 12 })).toBe("12 objects");
    expect(translate("ja", "settings.types.objectCount", { count: 12 })).toBe("12 件");
  });

  it("persists language preference and falls back to navigator.language", () => {
    const store = new Map<string, string>();
    vi.stubGlobal("localStorage", {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => {
        store.set(k, v);
      },
      removeItem: (k: string) => {
        store.delete(k);
      },
    });
    vi.stubGlobal("navigator", { language: "ja-JP" });

    try {
      // Auto-detect Japanese when unset
      expect(loadLanguage()).toBe("ja");

      // Explicit English overrides browser locale
      saveLanguage("en");
      expect(store.get(LANGUAGE_STORAGE_KEY)).toBe("en");
      expect(loadLanguage()).toBe("en");

      // Explicit Japanese
      saveLanguage("ja");
      expect(loadLanguage()).toBe("ja");

      // Invalid stored value falls back to browser locale
      store.set(LANGUAGE_STORAGE_KEY, "fr");
      vi.stubGlobal("navigator", { language: "en-US" });
      expect(loadLanguage()).toBe("en");
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("recognizes untitled titles in both English and Japanese", () => {
    expect(isUntitledTitle("")).toBe(true);
    expect(isUntitledTitle("  ")).toBe(true);
    expect(isUntitledTitle("Untitled")).toBe(true);
    expect(isUntitledTitle("無題")).toBe(true);
    expect(isUntitledTitle("Architecture Notes")).toBe(false);
  });

  it("uses localized unexpected-error fallback in extractErrorMessage", () => {
    expect(extractErrorMessage(null, "en")).toBe(en["common.unexpectedError"]);
    expect(extractErrorMessage(null, "ja")).toBe(ja["common.unexpectedError"]);
  });
});

describe("built-in schema & display localization", () => {
  it("localizes unmodified seeded Object Types in ja while preserving user renames and en defaults", () => {
    expect(localizeTypeName({ slug: "daily_note", name: "Daily Note" }, "ja")).toBe("デイリーノート");
    expect(localizeTypeName({ slug: "weblink", name: "Weblink" }, "ja")).toBe("Webリンク");
    expect(localizeTypeName({ slug: "task", name: "Task" }, "en")).toBe("Task");
    expect(localizeTypeName("Book", "ja")).toBe("書籍");
    expect(localizeTypeName("Person", "ja", "person")).toBe("人物");

    // User-renamed built-in type or custom type stays untouched
    expect(localizeTypeName({ slug: "page", name: "My Memo" }, "ja")).toBe("My Memo");
    expect(localizeTypeName({ slug: "recipe", name: "Recipe" }, "ja")).toBe("Recipe");

    expect(localizeTypePlural({ slug: "person", pluralName: "People" }, "ja")).toBe("人物");
    expect(localizeTypePlural({ slug: "person", pluralName: "People" }, "en")).toBe("People");
    expect(localizeTypePlural({ slug: "person", pluralName: "Contacts" }, "ja")).toBe("Contacts");
  });

  it("localizes seeded property labels, option values, and color labels", () => {
    expect(localizePropertyLabel("Status", "ja")).toBe("ステータス");
    expect(localizePropertyLabel("Status", "en")).toBe("Status");
    expect(localizePropertyLabel("Custom Field", "ja")).toBe("Custom Field");

    expect(localizeOptionValue("Unread", "ja")).toBe("未読");
    expect(localizeOptionValue("In Progress", "ja")).toBe("進行中");
    expect(localizeOptionValue("High", "en")).toBe("High");
    expect(localizeOptionValue("Custom Status", "ja")).toBe("Custom Status");

    expect(localizeColorLabel("indigo", "Indigo", "ja")).toBe("インディゴ");
    expect(localizeColorLabel("indigo", "Indigo", "en")).toBe("Indigo");
  });
});

describe("locale-aware date helpers", () => {
  it("formats weekdays, month headings, and full dates for both en and ja", () => {
    expect(getWeekdays("en")).toEqual(["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"]);
    expect(getWeekdays("ja")).toEqual(["日", "月", "火", "水", "木", "金", "土"]);

    expect(formatMonthYear(2026, 10, "ja")).toBe("2026年 11月");
    expect(formatMonthYear(2026, 10, "en")).toContain("2026");
    expect(formatMonthYear(2026, 10, "en")).toContain("November");

    const sample = new Date(2026, 10, 24, 10, 30, 0); // Tue Nov 24, 2026
    expect(formatFullDate(sample, "ja")).toBe("2026年11月24日 (火)");
    expect(formatFullDate(sample, "en")).toContain("2026");
    expect(formatPaddedDailyHeading(sample, "ja")).toBe("2026年11月24日 (火)");
    expect(formatThreeDayDate(sample, "ja")).toBe("11/24 (火)");
    expect(formatThreeDayDate(sample, "en")).toBe("Tue, 11/24");

    const nowIso = new Date().toISOString();
    expect(formatShortDate(nowIso, "en")).toMatch(/^Today \d{2}:\d{2}$/);
    expect(formatShortDate(nowIso, "ja")).toMatch(/^今日 \d{2}:\d{2}$/);

    const yesterday = new Date();
    yesterday.setDate(yesterday.getDate() - 1);
    expect(formatShortDate(yesterday.toISOString(), "en")).toBe("Yesterday");
    expect(formatShortDate(yesterday.toISOString(), "ja")).toBe("昨日");

    const older = new Date(2024, 0, 15, 12, 0, 0);
    expect(formatShortDate(older.toISOString(), "ja")).toBe("2024/1/15");
    expect(formatShortDate(older.toISOString(), "en")).toContain("2024");
  });
});
