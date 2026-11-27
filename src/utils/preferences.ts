import type { DataViewMode, ObjectType } from "../types/models";
import type { CapacitiesColorKey } from "./palette";

export type ThemeId = "light" | "light-dimmed" | "dark" | "dark-dimmed";
export type FontPreset = "sans" | "serif" | "mono";
export type UiFontPreset = "modern" | "ud";
export type StartupView = "home" | "today" | "pinned";
export type HeatmapMode = "all" | "created" | "updated";
export type HeatmapRangeMode = "rolling" | "year";
export type HomeRecentTab = "created" | "updated" | "pinned";
export type HomeRecentViewMode = "grid" | "list";
export type HomeTypeSortMode = "recent" | "count" | "custom";
export type HeatmapColorId =
  | "purple"
  | "violet"
  | "indigo"
  | "blue"
  | "teal"
  | "emerald"
  | "green"
  | "amber"
  | "orange"
  | "rose";

export interface HeatmapColorOption {
  id: HeatmapColorId;
  colorKey: CapacitiesColorKey;
  hex: string;
}

export const HEATMAP_COLOR_OPTIONS: readonly HeatmapColorOption[] = [
  { id: "purple", colorKey: "purple", hex: "#9333EA" },
  { id: "violet", colorKey: "violet", hex: "#7C3AED" },
  { id: "indigo", colorKey: "indigo", hex: "#4F46E5" },
  { id: "blue", colorKey: "blue", hex: "#2563EB" },
  { id: "teal", colorKey: "teal", hex: "#0D9488" },
  { id: "emerald", colorKey: "emerald", hex: "#10B981" },
  { id: "green", colorKey: "green", hex: "#16A34A" },
  { id: "amber", colorKey: "amber", hex: "#D97706" },
  { id: "orange", colorKey: "orange", hex: "#EA580C" },
  { id: "rose", colorKey: "rose", hex: "#E11D48" },
] as const;

export interface HomePreferences {
  startupView: StartupView;
  heatmapColor: HeatmapColorId;
  heatmapMode: HeatmapMode;
  heatmapRangeMode: HeatmapRangeMode;
  recentTab: HomeRecentTab;
  recentViewMode: HomeRecentViewMode;
  typesSortMode: HomeTypeSortMode;
}

export const DEFAULT_HOME_PREFS: HomePreferences = {
  startupView: "home",
  heatmapColor: "purple",
  heatmapMode: "all",
  heatmapRangeMode: "rolling",
  recentTab: "created",
  recentViewMode: "grid",
  typesSortMode: "recent",
};

export const UI_FONT_STACKS: Record<UiFontPreset, string> = {
  modern:
    '"Inter", "Segoe UI Variable Text", "Yu Gothic UI", "Meiryo", sans-serif',
  ud:
    '"Segoe UI Variable Text", "Segoe UI", "BIZ UDPGothic", "Meiryo", "Hiragino Kaku Gothic ProN", system-ui, -apple-system, sans-serif',
};

export interface EditorPreferences {
  disableSpellcheck: boolean;
  showInlineTypeIcons: boolean;
  disableAutoNumberedLists: boolean;
  compactBacklinks: boolean;
}

export interface ObjectTypeUiConfig {
  defaultWideLayout: boolean;
  coverMode: "small" | "wide";
  coverFit: "contain" | "cover";
  defaultView: DataViewMode;
  cardShowCover: boolean;
  cardShowTags: boolean;
  cardShowProperties: boolean;
  cardShowExcerpt: boolean;
  cardSize: "sm" | "md" | "lg";
  autoApplyDailyTemplate?: boolean;
  weekdayTemplateIds?: Record<string, string>;
}

export const DEFAULT_EDITOR_PREFS: EditorPreferences = {
  disableSpellcheck: false,
  showInlineTypeIcons: true,
  disableAutoNumberedLists: false,
  compactBacklinks: false,
};

export const DEFAULT_TYPE_UI_CONFIG: ObjectTypeUiConfig = {
  defaultWideLayout: false,
  coverMode: "wide",
  coverFit: "cover",
  defaultView: "gallery",
  cardShowCover: true,
  cardShowTags: true,
  cardShowProperties: true,
  cardShowExcerpt: true,
  cardSize: "md",
  autoApplyDailyTemplate: false,
  weekdayTemplateIds: {},
};

const THEME_KEY = "gapacities_theme";
const FONT_KEY = "gapacities_font_preset";
const UI_FONT_KEY = "gapacities_ui_font_preset";
const EDITOR_PREFS_KEY = "gapacities_editor_prefs";
const HOME_PREFS_KEY = "gapacities_home_prefs";
const TYPE_UI_CONFIG_KEY = "gapacities_type_ui_config";

function safeGetItem(key: string): string | null {
  try {
    return typeof localStorage !== "undefined" ? localStorage.getItem(key) : null;
  } catch {
    return null;
  }
}

function safeSetItem(key: string, value: string): void {
  try {
    if (typeof localStorage !== "undefined") {
      localStorage.setItem(key, value);
    }
  } catch {
    // ignore storage quota/restriction errors
  }
}

export function isDarkTheme(theme: ThemeId): boolean {
  return theme === "dark" || theme === "dark-dimmed";
}

export function loadThemeId(): ThemeId {
  const raw = safeGetItem(THEME_KEY);
  if (raw === "light" || raw === "light-dimmed" || raw === "dark" || raw === "dark-dimmed") {
    return raw;
  }
  return "dark-dimmed";
}

export function saveThemeId(theme: ThemeId): void {
  safeSetItem(THEME_KEY, theme);
}

export function loadFontPreset(): FontPreset {
  const raw = safeGetItem(FONT_KEY);
  if (raw === "sans" || raw === "serif" || raw === "mono") return raw;
  return "sans";
}

export function saveFontPreset(preset: FontPreset): void {
  safeSetItem(FONT_KEY, preset);
}

export function loadUiFontPreset(): UiFontPreset {
  const raw = safeGetItem(UI_FONT_KEY);
  if (raw === "modern" || raw === "ud") return raw;
  return "modern";
}

export function saveUiFontPreset(preset: UiFontPreset): void {
  safeSetItem(UI_FONT_KEY, preset);
}

export function parseEditorPreferences(raw: unknown): EditorPreferences {
  if (!raw || typeof raw !== "object") return DEFAULT_EDITOR_PREFS;
  const p = raw as Partial<EditorPreferences>;
  return {
    disableSpellcheck:
      typeof p.disableSpellcheck === "boolean"
        ? p.disableSpellcheck
        : DEFAULT_EDITOR_PREFS.disableSpellcheck,
    showInlineTypeIcons:
      typeof p.showInlineTypeIcons === "boolean"
        ? p.showInlineTypeIcons
        : DEFAULT_EDITOR_PREFS.showInlineTypeIcons,
    disableAutoNumberedLists:
      typeof p.disableAutoNumberedLists === "boolean"
        ? p.disableAutoNumberedLists
        : DEFAULT_EDITOR_PREFS.disableAutoNumberedLists,
    compactBacklinks:
      typeof p.compactBacklinks === "boolean"
        ? p.compactBacklinks
        : DEFAULT_EDITOR_PREFS.compactBacklinks,
  };
}

export function loadEditorPreferences(): EditorPreferences {
  try {
    const raw = safeGetItem(EDITOR_PREFS_KEY);
    if (!raw) return DEFAULT_EDITOR_PREFS;
    return parseEditorPreferences(JSON.parse(raw));
  } catch {
    return DEFAULT_EDITOR_PREFS;
  }
}

export function saveEditorPreferences(prefs: EditorPreferences): void {
  safeSetItem(EDITOR_PREFS_KEY, JSON.stringify(prefs));
}

const VALID_HEATMAP_COLORS = new Set<string>(HEATMAP_COLOR_OPTIONS.map((c) => c.id));

export function parseHomePreferences(raw: unknown): HomePreferences {
  if (!raw || typeof raw !== "object") return DEFAULT_HOME_PREFS;
  const parsed = raw as Partial<HomePreferences>;
  return {
    startupView:
      parsed.startupView === "home" ||
      parsed.startupView === "today" ||
      parsed.startupView === "pinned"
        ? parsed.startupView
        : DEFAULT_HOME_PREFS.startupView,
    heatmapColor:
      parsed.heatmapColor && VALID_HEATMAP_COLORS.has(parsed.heatmapColor)
        ? (parsed.heatmapColor as HeatmapColorId)
        : DEFAULT_HOME_PREFS.heatmapColor,
    heatmapMode:
      parsed.heatmapMode === "all" ||
      parsed.heatmapMode === "created" ||
      parsed.heatmapMode === "updated"
        ? parsed.heatmapMode
        : DEFAULT_HOME_PREFS.heatmapMode,
    heatmapRangeMode:
      parsed.heatmapRangeMode === "rolling" || parsed.heatmapRangeMode === "year"
        ? parsed.heatmapRangeMode
        : DEFAULT_HOME_PREFS.heatmapRangeMode,
    recentTab:
      parsed.recentTab === "created" ||
      parsed.recentTab === "updated" ||
      parsed.recentTab === "pinned"
        ? parsed.recentTab
        : DEFAULT_HOME_PREFS.recentTab,
    recentViewMode:
      parsed.recentViewMode === "grid" || parsed.recentViewMode === "list"
        ? parsed.recentViewMode
        : DEFAULT_HOME_PREFS.recentViewMode,
    typesSortMode:
      parsed.typesSortMode === "recent" ||
      parsed.typesSortMode === "count" ||
      parsed.typesSortMode === "custom"
        ? parsed.typesSortMode
        : DEFAULT_HOME_PREFS.typesSortMode,
  };
}

export function loadHomePreferences(): HomePreferences {
  try {
    const raw = safeGetItem(HOME_PREFS_KEY);
    if (!raw) return DEFAULT_HOME_PREFS;
    return parseHomePreferences(JSON.parse(raw));
  } catch {
    return DEFAULT_HOME_PREFS;
  }
}

export function saveHomePreferences(prefs: HomePreferences): void {
  safeSetItem(HOME_PREFS_KEY, JSON.stringify(prefs));
}

// Write-through in-memory cache avoids repeated synchronous localStorage.getItem + JSON.parse
let typeUiConfigCache: Record<string, Partial<ObjectTypeUiConfig>> | null = null;

function readAllTypeUiConfigs(): Record<string, Partial<ObjectTypeUiConfig>> {
  if (typeUiConfigCache) return typeUiConfigCache;
  try {
    const raw = safeGetItem(TYPE_UI_CONFIG_KEY);
    typeUiConfigCache = raw ? (JSON.parse(raw) as Record<string, Partial<ObjectTypeUiConfig>>) : {};
    return typeUiConfigCache;
  } catch {
    typeUiConfigCache = {};
    return typeUiConfigCache;
  }
}

export function resolveObjectTypeUiConfig(
  objType?: Pick<ObjectType, "id" | "slug" | "uiConfig"> | null,
): ObjectTypeUiConfig {
  const fallback: ObjectTypeUiConfig = {
    ...DEFAULT_TYPE_UI_CONFIG,
    coverFit: objType?.slug === "weblink" ? "contain" : "cover",
  };
  if (!objType) return fallback;
  const dbCfg =
    objType.uiConfig && typeof objType.uiConfig === "object"
      ? (objType.uiConfig as Partial<ObjectTypeUiConfig>)
      : null;
  if (dbCfg && Object.keys(dbCfg).length > 0) {
    return { ...fallback, ...dbCfg };
  }
  const all = readAllTypeUiConfigs();
  return { ...fallback, ...(all[objType.id] || {}) };
}

export function getObjectTypeUiConfig(typeId?: string | null, slug?: string): ObjectTypeUiConfig {
  const fallback: ObjectTypeUiConfig = {
    ...DEFAULT_TYPE_UI_CONFIG,
    coverFit: slug === "weblink" ? "contain" : "cover",
  };
  if (!typeId) return fallback;
  const all = readAllTypeUiConfigs();
  return { ...fallback, ...(all[typeId] || {}) };
}

export function saveObjectTypeUiConfig(
  typeId: string,
  patch: Partial<ObjectTypeUiConfig>,
  slug?: string,
): ObjectTypeUiConfig {
  const all = readAllTypeUiConfigs();
  const base: ObjectTypeUiConfig = {
    ...DEFAULT_TYPE_UI_CONFIG,
    coverFit: slug === "weblink" ? "contain" : "cover",
  };
  const next = { ...base, ...(all[typeId] || {}), ...patch };
  all[typeId] = next;
  safeSetItem(TYPE_UI_CONFIG_KEY, JSON.stringify(all));
  return next;
}
