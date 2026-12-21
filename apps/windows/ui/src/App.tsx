import React, { Suspense, lazy, useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  CircleDashed,
  Globe,
  Languages,
  ListTree,
  Loader2,
  Network,
  PanelRight,
  Paperclip,
  Search,
  X,
} from "lucide-react";
import { api, extractErrorCode, extractErrorMessage } from "./api/client";
import { localizeTypeName, localizeTypePlural, translate, useI18n, type Language } from "./i18n";
import {
  enqueueObjectSave,
  flushAllPendingSaves,
  notifyObjectUpdated,
  registerFlushHandler,
} from "./utils/flushRegistry";
import {
  buildWorkspaceSessionPayload,
  createWorkspaceSessionPersister,
} from "./utils/workspaceSession";
import { shouldResumeInitialSync } from "./utils/workspaceBoot";
import { getActiveEditorFileDropHandler } from "./utils/fileDropBus";
import { clearImageAssetCache } from "./utils/mediaCache";
import {
  canStepTabHistory,
  pushRouteToActiveTab,
  registerSideButtonHistoryNavigation,
  removeDeletedObjectFromTabs,
  removeDraftObjectFromTabs,
  replaceDraftObjectInTabs,
  stepTabHistory,
  type HistoryDirection,
} from "./utils/tabHistory";
import { clearMentionTypeMetaCache } from "./components/BlockEditor";
import { applyObjectTypeSortOrder } from "./utils/sidebarDnd";
import type {
  AppRoute,
  DeleteSpaceResult,
  FileDropTicketPayload,
  ObjectDetail,
  ObjectType,
  PageLayout,
  SecurityStatus,
  SidePanelItem,
  SpaceBootstrap,
  SyncStateEventPayload,
  Tag,
  WeblinkEnrichProgressEvent,
  WorkspaceBootPayload,
  WorkspaceTab,
} from "./types/models";
import { TitleBar, type TitleBarSyncIndicator } from "./components/TitleBar";
import { LeftSidebar } from "./components/LeftSidebar";
import { ErrorBoundary } from "./components/ErrorBoundary";
import type { SettingsSection } from "./components/SettingsModal";
import { VaultLockScreen, VaultRecoveryScreen } from "./components/VaultLockScreen";
import { ObjectView } from "./views/ObjectView";
import { HomeView } from "./views/HomeView";
import { getLocalTodayYmd } from "./utils/dates";
import { setWeblinkAutoFetchEnabled } from "./utils/url";
import {
  isDarkTheme,
  loadEditorPreferences,
  loadFontPreset,
  loadHomePreferences,
  loadThemeId,
  loadUiFontPreset,
  parseEditorPreferences,
  parseHomePreferences,
  saveEditorPreferences,
  saveFontPreset,
  saveHomePreferences,
  saveThemeId,
  saveUiFontPreset,
  type EditorPreferences,
  type FontPreset,
  type HomePreferences,
  type ThemeId,
  type UiFontPreset,
} from "./utils/preferences";

// Lazy-load non-initial views, side panel, and modals to minimize cold-boot JS parse/eval
const RightSidePanel = lazy(() =>
  import("./components/RightSidePanel").then((m) => ({ default: m.RightSidePanel })),
);
const CommandPalette = lazy(() =>
  import("./components/CommandPalette").then((m) => ({ default: m.CommandPalette })),
);
const AddWeblinkModal = lazy(() =>
  import("./components/AddWeblinkModal").then((m) => ({ default: m.AddWeblinkModal })),
);
const QuickCreateModal = lazy(() =>
  import("./components/Modals").then((m) => ({ default: m.QuickCreateModal })),
);
const ShortcutsModal = lazy(() =>
  import("./components/Modals").then((m) => ({ default: m.ShortcutsModal })),
);
const SimpleCreateModal = lazy(() =>
  import("./components/Modals").then((m) => ({ default: m.SimpleCreateModal })),
);
const SettingsModal = lazy(() =>
  import("./components/SettingsModal").then((m) => ({ default: m.SettingsModal })),
);
const SyncSettingsPanel = lazy(() =>
  import("./components/SyncSettingsPanel").then((m) => ({ default: m.SyncSettingsPanel })),
);
const DatabaseView = lazy(() =>
  import("./views/DatabaseView").then((m) => ({ default: m.DatabaseView })),
);
const CalendarView = lazy(() =>
  import("./views/CalendarView").then((m) => ({ default: m.CalendarView })),
);
const TasksView = lazy(() =>
  import("./views/TasksView").then((m) => ({ default: m.TasksView })),
);
const GraphView = lazy(() =>
  import("./views/GraphView").then((m) => ({ default: m.GraphView })),
);
const QueriesView = lazy(() =>
  import("./views/QueriesAndTrashViews").then((m) => ({ default: m.QueriesView })),
);
const TrashView = lazy(() =>
  import("./views/QueriesAndTrashViews").then((m) => ({ default: m.TrashView })),
);
const TagsView = lazy(() =>
  import("./views/TagsView").then((m) => ({ default: m.TagsView })),
);
const TemplateEditorView = lazy(() =>
  import("./views/TemplateEditorView").then((m) => ({ default: m.TemplateEditorView })),
);
const TagEditModal = lazy(() =>
  import("./components/TagModals").then((m) => ({ default: m.TagEditModal })),
);
const TagMergeModal = lazy(() =>
  import("./components/TagModals").then((m) => ({ default: m.TagMergeModal })),
);
const TagDeleteModal = lazy(() =>
  import("./components/TagModals").then((m) => ({ default: m.TagDeleteModal })),
);

function makeTabId(): string {
  return `tab_${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 6)}`;
}

function makeDraftId(): string {
  return `draft_${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 6)}`;
}

function describeRoute(
  route: AppRoute,
  boot: SpaceBootstrap | null,
  lang: Language,
): { title: string; icon: string; color?: string } {
  if (route.kind === "home") return { title: translate(lang, "app.route.home"), icon: "home", color: "#9333EA" };
  if (route.kind === "calendar") return { title: translate(lang, "app.route.calendar"), icon: "calendar", color: "#D97706" };
  if (route.kind === "tasks") return { title: translate(lang, "app.route.tasks"), icon: "check-square", color: "#059669" };
  if (route.kind === "graph")
    return {
      title: route.centerObjectId ? translate(lang, "app.route.localGraph") : translate(lang, "app.route.graph"),
      icon: "network",
      color: "#4F46E5",
    };
  if (route.kind === "queries") return { title: translate(lang, "app.route.queries"), icon: "filter", color: "#DB2777" };
  if (route.kind === "trash") return { title: translate(lang, "app.route.trash"), icon: "trash" };
  if (route.kind === "object_type" && boot) {
    const ot = boot.objectTypes.find((t) => t.id === route.typeId);
    return {
      title: ot ? localizeTypePlural(ot, lang) : translate(lang, "app.route.objectType"),
      icon: ot?.icon || "file-text",
      color: ot?.color,
    };
  }
  if (route.kind === "template") {
    const tpl = boot?.templates?.find((x) => x.id === route.templateId);
    const ot = tpl ? boot?.objectTypes.find((t) => t.id === tpl.typeId) : undefined;
    return {
      title: tpl?.name || translate(lang, "template.studio.badge"),
      icon: tpl?.icon || ot?.icon || "sparkles",
      color: tpl?.coverColor || ot?.color || "#6366F1",
    };
  }
  if (route.kind === "tags") {
    return { title: translate(lang, "app.route.tags"), icon: "hash", color: "#4F46E5" };
  }
  if (route.kind === "tag" && boot) {
    const tg = boot.tags.find((t) => t.id === route.tagId);
    return { title: tg ? `#${tg.name}` : translate(lang, "app.route.tag"), icon: "hash", color: tg?.color };
  }
  if (route.kind === "collection" && boot) {
    const c = boot.collections.find((x) => x.id === route.collectionId);
    return { title: c?.name || translate(lang, "app.route.collection"), icon: c?.icon || "layers", color: c?.color };
  }
  if (route.kind === "draft_object") {
    const ot = boot?.objectTypes.find((t) => t.id === route.typeId);
    const tpl = route.templateId
      ? boot?.templates?.find((x) => x.id === route.templateId)
      : undefined;
    return {
      title:
        route.titleOverride?.trim() ||
        tpl?.defaultTitle?.trim() ||
        translate(lang, "common.untitled"),
      icon: tpl?.icon || ot?.icon || "file-text",
      color: tpl?.coverColor || ot?.color,
    };
  }
  if (route.kind === "object" && boot) {
    const p =
      boot.pinnedObjects.find((o) => o.id === route.objectId) ||
      boot.recentObjects.find((o) => o.id === route.objectId);
    if (p) return { title: p.title, icon: p.icon || p.typeIcon, color: p.typeColor };
  }
  return { title: translate(lang, "app.route.object"), icon: "file-text" };
}

interface ToastItem {
  id: string;
  message: string;
  kind: "info" | "success" | "error";
}

interface AppProps {
  initialBootPromise?: Promise<WorkspaceBootPayload>;
}

export const App: React.FC<AppProps> = ({ initialBootPromise }) => {
  const { lang, setLang, t, typePlural } = useI18n();
  const [theme, setTheme] = useState<ThemeId>(() => loadThemeId());
  const [uiFontPreset, setUiFontPreset] = useState<UiFontPreset>(() => loadUiFontPreset());
  const [fontPreset, setFontPreset] = useState<FontPreset>(() => loadFontPreset());
  const [editorFontSize, setEditorFontSize] = useState<number>(() =>
    Number(localStorage.getItem("gapacities_font_size") || 15),
  );
  const [editorPrefs, setEditorPrefs] = useState<EditorPreferences>(() => loadEditorPreferences());
  const [homePrefs, setHomePrefs] = useState<HomePreferences>(() => loadHomePreferences());
  const [autoSyncEnabled, setAutoSyncEnabled] = useState<boolean>(true);
  const [syncIndicator, setSyncIndicator] = useState<TitleBarSyncIndicator>({
    initialized: false,
    phase: "idle",
    headSeq: 0,
    pendingOps: 0,
  });
  const [typeUiConfigVersion, setTypeUiConfigVersion] = useState(0);
  const [calendarJumpTick, setCalendarJumpTick] = useState(0);

  const handleChangeHomePrefs = useCallback((patch: Partial<HomePreferences>) => {
    setHomePrefs((cur) => {
      const next = { ...cur, ...patch };
      saveHomePreferences(next);
      return next;
    });
  }, []);

  // Resizable panel widths managed via CSS variables (zero React re-renders during drag!)
  const sidebarWidthRef = useRef<number>((() => {
    const v = Number(localStorage.getItem("gapacities_sidebar_w"));
    return v >= 196 && v <= 380 ? v : 256;
  })());
  const sidePanelWidthRef = useRef<number>((() => {
    const v = Number(localStorage.getItem("gapacities_sidepanel_w"));
    return v >= 260 && v <= 540 ? v : 368;
  })());
  const [resizingPanel, setResizingPanel] = useState<null | "left" | "right">(null);

  const [securityStatus, setSecurityStatus] = useState<SecurityStatus | null>(null);
  const [bootstrap, setBootstrap] = useState<SpaceBootstrap | null>(null);
  const [bootObjectDetail, setBootObjectDetail] = useState<ObjectDetail | null>(null);
  const [bootFailed, setBootFailed] = useState(false);
  const [pendingInitialSync, setPendingInitialSync] = useState(false);
  const [activeSpaceId, setActiveSpaceId] = useState<string | null>(null);
  const presentedRef = useRef(false);

  const [tabs, setTabs] = useState<WorkspaceTab[]>(() => {
    const start = loadHomePreferences().startupView;
    if (start === "today") {
      return [
        {
          id: "tab_initial",
          title: translate(lang, "app.route.calendar"),
          icon: "calendar",
          color: "#D97706",
          history: [{ kind: "calendar", view: "day" }],
          historyIndex: 0,
        },
      ];
    }
    return [
      {
        id: "tab_initial",
        title: translate(lang, "app.route.home"),
        icon: "home",
        color: "#9333EA",
        history: [{ kind: "home" }],
        historyIndex: 0,
      },
    ];
  });
  const [activeTabId, setActiveTabId] = useState("tab_initial");
  const [activeObjectDetail, setActiveObjectDetail] = useState<ObjectDetail | null>(null);

  const [sidebarOpen, setSidebarOpen] = useState(true);
  const [sidePanelOpen, setSidePanelOpen] = useState(false);
  const [sidePanelItems, setSidePanelItems] = useState<SidePanelItem[]>([
    { id: "sp_inspector", kind: "inspector" },
  ]);

  // Focus Mode (countdown timer runs isolated inside TitleBar to avoid 1Hz App re-renders)
  const [focusMode, setFocusMode] = useState(false);

  // Overlays & Modals
  const [cmdOpen, setCmdOpen] = useState(false);
  const [quickCreateTypeId, setQuickCreateTypeId] = useState<string | null | undefined>(undefined);
  const [addWeblinkState, setAddWeblinkState] = useState<{ open: boolean; initialUrl?: string }>({
    open: false,
  });
  const [simpleModal, setSimpleModal] = useState<null | "space" | "tag" | "collection">(null);
  const [tagEditState, setTagEditState] = useState<null | { tag?: Tag | null; initialName?: string }>(null);
  const [weblinkEnrichProgress, setWeblinkEnrichProgress] = useState<{
    jobId: string;
    spaceId: string;
    total: number;
    completed: number;
    enriched: number;
    failed: number;
    cancelling?: boolean;
  } | null>(null);
  const [tagMergeSource, setTagMergeSource] = useState<Tag | null>(null);
  const [tagDeleteTarget, setTagDeleteTarget] = useState<Tag | null>(null);
  const [settingsState, setSettingsState] = useState<{
    open: boolean;
    section: SettingsSection;
    objectTypeId: string | null;
  }>({ open: false, section: "appearance", objectTypeId: null });
  const [shortcutsOpen, setShortcutsOpen] = useState(false);
  const [toasts, setToasts] = useState<ToastItem[]>([]);
  const [fileDragMode, setFileDragMode] = useState<null | "embed" | "import">(null);

  const openSettings = useCallback(
    (section: SettingsSection = "appearance", objectTypeId: string | null = null) => {
      setSettingsState({ open: true, section, objectTypeId });
    },
    [],
  );

  const toggleThemeQuick = useCallback(() => {
    setTheme((t) => (isDarkTheme(t) ? "light" : "dark-dimmed"));
  }, []);

  const initialRoutedRef = useRef(false);
  const dbSettingsReadyRef = useRef(false);
  const lastDbValuesRef = useRef<Record<string, string>>({});
  const objectTypeReorderSeqRef = useRef(0);

  const persistDbSetting = useCallback((key: string, value: unknown) => {
    if (!dbSettingsReadyRef.current) return;
    const serialized = JSON.stringify(value);
    if (lastDbValuesRef.current[key] === serialized) return;
    lastDbValuesRef.current[key] = serialized;
    api.setAppSetting(key, value).catch(() => {});
  }, []);

  const pushToast = useCallback((message: string, kind: "info" | "success" | "error" = "info") => {
    const id = `${Date.now()}_${Math.random().toString(36).slice(2, 6)}`;
    setToasts((prev) => [...prev.slice(-3), { id, message, kind }]);
    window.setTimeout(() => {
      setToasts((prev) => prev.filter((t) => t.id !== id));
    }, 3600);
  }, []);

  // Apply theme, font preset, editor font size, language, and editor/home preferences (+ mirror to encrypted DB)
  useEffect(() => {
    document.documentElement.setAttribute("data-theme", theme);
    saveThemeId(theme);
    api.setWindowTheme(theme).catch(() => {});
    persistDbSetting("theme", theme);
  }, [theme, persistDbSetting]);

  useEffect(() => {
    document.documentElement.setAttribute("data-ui-font", uiFontPreset);
    saveUiFontPreset(uiFontPreset);
    persistDbSetting("uiFontPreset", uiFontPreset);
  }, [uiFontPreset, persistDbSetting]);

  useEffect(() => {
    document.documentElement.setAttribute("data-font", fontPreset);
    saveFontPreset(fontPreset);
    persistDbSetting("fontPreset", fontPreset);
  }, [fontPreset, persistDbSetting]);

  useEffect(() => {
    document.documentElement.style.setProperty("--editor-font-size", `${editorFontSize}px`);
    localStorage.setItem("gapacities_font_size", String(editorFontSize));
    const tmr = window.setTimeout(() => persistDbSetting("editorFontSize", editorFontSize), 250);
    return () => window.clearTimeout(tmr);
  }, [editorFontSize, persistDbSetting]);

  useEffect(() => {
    saveEditorPreferences(editorPrefs);
    persistDbSetting("editorPrefs", editorPrefs);
  }, [editorPrefs, persistDbSetting]);

  useEffect(() => {
    persistDbSetting("homePrefs", homePrefs);
  }, [homePrefs, persistDbSetting]);

  useEffect(() => {
    persistDbSetting("language", lang);
  }, [lang, persistDbSetting]);

  useEffect(() => {
    persistDbSetting("syncAutoEnabled", autoSyncEnabled);
  }, [autoSyncEnabled, persistDbSetting]);

  const workspaceSessionPersisterRef = useRef(
    createWorkspaceSessionPersister({
      save: (payload) => api.setAppSetting("workspaceSession", payload),
      canPersist: () => dbSettingsReadyRef.current,
      debounceMs: 800,
    }),
  );

  // Ensure pending debounced workspaceSession writes are flushed before window close or vault lock
  useEffect(() => {
    const persister = workspaceSessionPersisterRef.current;
    const unregister = registerFlushHandler("app:workspaceSession", () => persister.flush());
    return () => {
      unregister();
      persister.reset();
    };
  }, []);

  // Persist open workspace tabs & sidebar visibility inside encrypted DB (never plaintext localStorage!)
  useEffect(() => {
    if (!dbSettingsReadyRef.current || !activeSpaceId || !bootstrap) return;
    if (bootstrap.activeSpace.id !== activeSpaceId) return;
    workspaceSessionPersisterRef.current.schedule(
      buildWorkspaceSessionPayload(activeSpaceId, activeTabId, sidebarOpen, tabs),
    );
  }, [tabs, activeTabId, sidebarOpen, activeSpaceId, bootstrap]);

  // Refresh localized titles & colors on open non-object tabs whenever display language or metadata changes
  useEffect(() => {
    setTabs((prev) => {
      let changed = false;
      const next = prev.map((tab) => {
        const route = tab.history[tab.historyIndex];
        if (!route || route.kind === "object") return tab;
        const meta = describeRoute(route, bootstrap, lang);
        if (meta.title === tab.title && meta.color === tab.color && meta.icon === tab.icon) {
          return tab;
        }
        changed = true;
        return { ...tab, title: meta.title, color: meta.color, icon: meta.icon };
      });
      return changed ? next : prev;
    });
  }, [lang, bootstrap]);

  // Smooth zero-rerender drag resizing via CSS custom properties
  useEffect(() => {
    if (!resizingPanel) return;
    const onMove = (e: MouseEvent) => {
      if (resizingPanel === "left") {
        const next = Math.max(196, Math.min(380, e.clientX));
        sidebarWidthRef.current = next;
        document.documentElement.style.setProperty("--sidebar-w", `${next}px`);
      } else {
        const next = Math.max(260, Math.min(540, window.innerWidth - e.clientX - 40));
        sidePanelWidthRef.current = next;
        document.documentElement.style.setProperty("--sidepanel-w", `${next}px`);
      }
    };
    const onUp = () => {
      if (resizingPanel === "left") {
        localStorage.setItem("gapacities_sidebar_w", String(sidebarWidthRef.current));
      } else {
        localStorage.setItem("gapacities_sidepanel_w", String(sidePanelWidthRef.current));
      }
      setResizingPanel(null);
    };
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
    document.body.style.cursor = "col-resize";
    return () => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
      document.body.style.cursor = "";
    };
  }, [resizingPanel]);

  const clearSensitiveCaches = useCallback(() => {
    clearImageAssetCache();
    clearMentionTypeMetaCache();
  }, []);

  const handleFocusComplete = useCallback(() => {
    pushToast(translate(lang, "app.toast.focusComplete"), "success");
  }, [pushToast, lang]);

  const applyBootPayload = useCallback(
    (payload: WorkspaceBootPayload) => {
      setSecurityStatus(payload.security);
      setPendingInitialSync(shouldResumeInitialSync(payload));
      if (payload.security.isLocked || payload.security.recoveryMode || !payload.bootstrap) {
        clearSensitiveCaches();
        workspaceSessionPersisterRef.current.reset();
        dbSettingsReadyRef.current = false;
        lastDbValuesRef.current = {};
        setBootstrap(null);
        setBootObjectDetail(null);
        setActiveObjectDetail(null);
        return;
      }
      const boot = payload.bootstrap;
      setBootstrap(boot);
      setActiveSpaceId(boot.activeSpace.id);

      // Hydrate encrypted DB-backed app_settings once per unlock/restore cycle
      let effectiveHomePrefs = loadHomePreferences();
      if (!dbSettingsReadyRef.current) {
        const s = boot.appSettings || {};
        lastDbValuesRef.current = {};
        if (
          s.theme === "light" ||
          s.theme === "light-dimmed" ||
          s.theme === "dark" ||
          s.theme === "dark-dimmed"
        ) {
          lastDbValuesRef.current.theme = JSON.stringify(s.theme);
          setTheme(s.theme);
        }
        if (s.uiFontPreset === "modern" || s.uiFontPreset === "ud") {
          lastDbValuesRef.current.uiFontPreset = JSON.stringify(s.uiFontPreset);
          setUiFontPreset(s.uiFontPreset);
        }
        if (s.fontPreset === "sans" || s.fontPreset === "serif" || s.fontPreset === "mono") {
          lastDbValuesRef.current.fontPreset = JSON.stringify(s.fontPreset);
          setFontPreset(s.fontPreset);
        }
        if (typeof s.editorFontSize === "number" && s.editorFontSize >= 12 && s.editorFontSize <= 24) {
          lastDbValuesRef.current.editorFontSize = JSON.stringify(s.editorFontSize);
          setEditorFontSize(s.editorFontSize);
        }
        if (s.editorPrefs && typeof s.editorPrefs === "object") {
          const parsed = parseEditorPreferences(s.editorPrefs);
          lastDbValuesRef.current.editorPrefs = JSON.stringify(parsed);
          setEditorPrefs(parsed);
        }
        if (s.homePrefs && typeof s.homePrefs === "object") {
          effectiveHomePrefs = parseHomePreferences(s.homePrefs);
          lastDbValuesRef.current.homePrefs = JSON.stringify(effectiveHomePrefs);
          setHomePrefs(effectiveHomePrefs);
          saveHomePreferences(effectiveHomePrefs);
        }
        if (s.language === "en" || s.language === "ja") {
          lastDbValuesRef.current.language = JSON.stringify(s.language);
          setLang(s.language);
        }
        if (typeof s.weblinkAutoFetch === "boolean") {
          setWeblinkAutoFetchEnabled(s.weblinkAutoFetch);
        }
        if (typeof s.syncAutoEnabled === "boolean") {
          lastDbValuesRef.current.syncAutoEnabled = JSON.stringify(s.syncAutoEnabled);
          setAutoSyncEnabled(s.syncAutoEnabled);
        }
        if (typeof s.activeSpaceId === "string" && s.activeSpaceId.trim()) {
          lastDbValuesRef.current.activeSpaceId = JSON.stringify(s.activeSpaceId.trim());
        }
        workspaceSessionPersisterRef.current.seedPersisted(s.workspaceSession);
        dbSettingsReadyRef.current = true;
      }

      if (!initialRoutedRef.current) {
        initialRoutedRef.current = true;
        const sess = boot.appSettings?.workspaceSession as
          | {
              spaceId?: string;
              activeTabId?: string;
              sidebarOpen?: boolean;
              tabs?: { id: string; title: string; icon: string; color?: string; route: AppRoute }[];
            }
          | undefined;
        if (typeof sess?.sidebarOpen === "boolean") {
          setSidebarOpen(sess.sidebarOpen);
        }
        const start = effectiveHomePrefs.startupView;
        if (start === "pinned" && boot.pinnedObjects.length > 0) {
          const welcome = boot.pinnedObjects[0];
          if (payload.initialObject && payload.initialObject.object.id === welcome.id) {
            setBootObjectDetail(payload.initialObject);
            setActiveObjectDetail(payload.initialObject);
          }
          setTabs([
            {
              id: "tab_initial",
              title: welcome.title,
              icon: welcome.icon || welcome.typeIcon,
              color: welcome.typeColor,
              history: [{ kind: "object", objectId: welcome.id }],
              historyIndex: 0,
            },
          ]);
        } else if (
          start === "home" &&
          sess &&
          sess.spaceId === boot.activeSpace.id &&
          Array.isArray(sess.tabs) &&
          sess.tabs.length > 0
        ) {
          const restoredTabs: WorkspaceTab[] = sess.tabs
            .filter(
              (t) =>
                t &&
                typeof t.id === "string" &&
                t.route &&
                typeof t.route.kind === "string" &&
                t.route.kind !== "draft_object",
            )
            .slice(0, 12)
            .map((t) => ({
              id: t.id,
              title: typeof t.title === "string" ? t.title : "Home",
              icon: typeof t.icon === "string" ? t.icon : "home",
              color: t.color,
              history: [t.route],
              historyIndex: 0,
            }));
          if (restoredTabs.length > 0) {
            setTabs(restoredTabs);
            const matchedActive = restoredTabs.find((t) => t.id === sess.activeTabId);
            setActiveTabId(matchedActive ? matchedActive.id : restoredTabs[0].id);
          }
        }
      }
    },
    [clearSensitiveCaches, setLang],
  );

  const loadBootstrap = useCallback(
    async (spaceId?: string | null) => {
      try {
        const targetSpaceId = spaceId === undefined ? activeSpaceId : spaceId;
        const payload = await api.bootWorkspace(targetSpaceId);
        applyBootPayload(payload);
      } catch (e) {
        setBootFailed(true);
        pushToast(extractErrorMessage(e), "error");
      }
    },
    [activeSpaceId, applyBootPayload, pushToast],
  );

  const loadSyncedWorkspace = useCallback(() => {
    void loadBootstrap(null);
  }, [loadBootstrap]);

  // Lightweight workspace refresh without redundant security_status + initialObject queries
  const refreshBootstrap = useCallback(
    async (spaceId?: string | null) => {
      try {
        const targetSpaceId = spaceId === undefined ? activeSpaceId : spaceId;
        const boot = await api.getBootstrap(targetSpaceId);
        setBootstrap(boot);
        setActiveSpaceId(boot.activeSpace.id);
      } catch (e) {
        if (extractErrorCode(e) === "VAULT_LOCKED") {
          void loadBootstrap(spaceId);
          return;
        }
        pushToast(extractErrorMessage(e), "error");
      }
    },
    [activeSpaceId, loadBootstrap, pushToast],
  );

  useEffect(() => {
    let alive = true;
    const p = initialBootPromise ?? api.bootWorkspace(null);
    p.then((payload) => {
      if (alive) applyBootPayload(payload);
    }).catch((e) => {
      if (alive) {
        setBootFailed(true);
        pushToast(extractErrorMessage(e), "error");
      }
    });
    return () => {
      alive = false;
    };
  }, []);

  // Uncloak the native window once the first frame of real content is committed & painted.
  // Combine Paint Timing observation with rAF and a short fallback timer for occluded/cloaked WebViews.
  const firstFrameReady =
    bootFailed ||
    pendingInitialSync ||
    Boolean(
      securityStatus && (securityStatus.isLocked || securityStatus.recoveryMode || bootstrap),
    );
  useEffect(() => {
    if (!firstFrameReady || presentedRef.current) return;
    presentedRef.current = true;
    let done = false;
    let raf1 = 0;
    let raf2 = 0;
    let observer: PerformanceObserver | null = null;
    const reveal = () => {
      if (done) return;
      done = true;
      cancelAnimationFrame(raf1);
      if (raf2) cancelAnimationFrame(raf2);
      observer?.disconnect();
      window.clearTimeout(fallback);
      api.presentWindow().catch(() => {});
    };
    const fallback = window.setTimeout(reveal, 75);
    try {
      observer = new PerformanceObserver((list) => {
        if (list.getEntriesByName("first-contentful-paint").length > 0) {
          raf2 = requestAnimationFrame(reveal);
        }
      });
      observer.observe({ type: "paint", buffered: true });
    } catch {
      // ignore if PerformanceObserver paint is unavailable
    }
    raf1 = requestAnimationFrame(() => {
      raf2 = requestAnimationFrame(reveal);
    });
    return () => {
      done = true;
      cancelAnimationFrame(raf1);
      if (raf2) cancelAnimationFrame(raf2);
      observer?.disconnect();
      window.clearTimeout(fallback);
    };
  }, [firstFrameReady]);

  // Safe window-close guard: flush all pending debounced editor/title saves before destroying the window!
  useEffect(() => {
    let unlisten: (() => void) | null = null;
    let closing = false;
    try {
      const win = getCurrentWindow();
      win
        .onCloseRequested(async (event) => {
          if (closing) return;
          closing = true;
          event.preventDefault();
          try {
            await flushAllPendingSaves(3000);
          } finally {
            await win.destroy();
          }
        })
        .then((fn) => {
          unlisten = fn;
        })
        .catch(() => {});
    } catch {
      // Running outside Tauri (e.g. plain Vite browser dev)
    }
    const onBeforeUnload = () => {
      void flushAllPendingSaves(1000);
    };
    window.addEventListener("beforeunload", onBeforeUnload);
    return () => {
      window.removeEventListener("beforeunload", onBeforeUnload);
      unlisten?.();
    };
  }, []);

  // Listen for proactive Rust idle-lock watchdog event so UI & in-memory Blob caches clear immediately
  useEffect(() => {
    let alive = true;
    let unlisten: (() => void) | null = null;
    try {
      listen("vault:locked", () => {
        if (!alive) return;
        clearSensitiveCaches();
        workspaceSessionPersisterRef.current.reset();
        dbSettingsReadyRef.current = false;
        lastDbValuesRef.current = {};
        setBootstrap(null);
        setBootObjectDetail(null);
        setActiveObjectDetail(null);
        setWeblinkEnrichProgress(null);
        api
          .getSecurityStatus()
          .then((s) => {
            if (alive) setSecurityStatus(s);
          })
          .catch(() => {});
      })
        .then((fn) => {
          if (alive) unlisten = fn;
          else fn();
        })
        .catch(() => {});
    } catch {
      // ignore outside Tauri
    }
    return () => {
      alive = false;
      unlisten?.();
    };
  }, [clearSensitiveCaches]);

  // Listen for local Browser Clipper extension saves & "Open in Gapacities" requests
  const openObjectRef = useRef<((objectId: string, opts?: { newTab?: boolean; sidePanel?: boolean }) => void) | null>(null);
  const handleSwitchSpaceRef = useRef<((spaceId: string) => Promise<void>) | null>(null);
  const clipperSpaceIdRef = useRef<string | null>(activeSpaceId);
  clipperSpaceIdRef.current = activeSpaceId;
  const activeObjectDetailRef = useRef<ObjectDetail | null>(activeObjectDetail);
  activeObjectDetailRef.current = activeObjectDetail;

  useEffect(() => {
    let alive = true;
    const unlisteners: Array<() => void> = [];
    try {
      listen<{ spaceId?: string; objectId?: string; sourceObjectId?: string; kind?: string }>(
        "clipper:changed",
        (event) => {
          if (!alive) return;
          const p = event.payload || {};
          void refreshBootstrap();
          const curId = activeObjectDetailRef.current?.object.id;
          const refreshTargets = [p.objectId, p.sourceObjectId].filter(
            (id): id is string => Boolean(id && id === curId),
          );
          for (const tid of refreshTargets) {
            api
              .getObjectDetail(tid)
              .then((fresh) => {
                if (alive) notifyObjectUpdated(fresh);
              })
              .catch(() => {});
          }
        },
      )
        .then((fn) => {
          if (alive) unlisteners.push(fn);
          else fn();
        })
        .catch(() => {});

      listen<{ spaceId?: string; objectId?: string }>("clipper:open-object", async (event) => {
        if (!alive) return;
        const { spaceId, objectId } = event.payload || {};
        if (!objectId) return;
        if (spaceId && spaceId !== clipperSpaceIdRef.current && handleSwitchSpaceRef.current) {
          await handleSwitchSpaceRef.current(spaceId);
        }
        if (alive) {
          openObjectRef.current?.(objectId);
        }
      })
        .then((fn) => {
          if (alive) unlisteners.push(fn);
          else fn();
        })
        .catch(() => {});

      listen<SyncStateEventPayload>("vault:sync-state", (event) => {
        if (!alive) return;
        const p = event.payload || { phase: "idle" };
        if (p.phase === "syncing") {
          setSyncIndicator((prev) => ({
            ...prev,
            initialized: true,
            phase: "syncing",
          }));
          return;
        }
        if (p.phase === "quarantined") {
          setSyncIndicator((prev) => ({
            ...prev,
            initialized: true,
            phase: "quarantined",
          }));
          return;
        }
        if (p.phase === "offline") {
          api
            .getSyncStatus()
            .then((st) => {
              if (!alive) return;
              setSyncIndicator({
                initialized: st.initialized,
                phase: st.quarantinedReason ? "quarantined" : "offline",
                headSeq: st.lastVerifiedHeadSeq,
                pendingOps: st.pendingOutboxOps,
              });
            })
            .catch(() => {});
          return;
        }
        if (p.phase === "synced") {
          api
            .getSyncStatus()
            .then((st) => {
              if (!alive) return;
              setSyncIndicator({
                initialized: st.initialized,
                phase: st.quarantinedReason ? "quarantined" : "synced",
                headSeq: p.headSeq ?? st.lastVerifiedHeadSeq,
                pendingOps: st.pendingOutboxOps,
              });
            })
            .catch(() => {
              if (!alive) return;
              setSyncIndicator((prev) => ({
                ...prev,
                initialized: true,
                phase: "synced",
                headSeq: p.headSeq ?? prev.headSeq,
                pendingOps: 0,
              }));
            });

          if ((p.pulledCommits ?? 0) > 0) {
            void refreshBootstrap();
            const curId = activeObjectDetailRef.current?.object.id;
            if (curId) {
              api
                .getObjectDetail(curId)
                .then((fresh) => {
                  if (alive) notifyObjectUpdated(fresh);
                })
                .catch(() => {});
            }
          }
        }
      })
        .then((fn) => {
          if (alive) unlisteners.push(fn);
          else fn();
        })
        .catch(() => {});
    } catch {
      // ignore outside Tauri
    }
    return () => {
      alive = false;
      for (const fn of unlisteners) fn();
    };
  }, [refreshBootstrap]);

  // Hydrate & refresh Cloud Sync indicator when unlocked or when workspace / settings dialog updates
  const isUnlockedForSync = Boolean(
    bootstrap && securityStatus && !securityStatus.isLocked && !securityStatus.recoveryMode,
  );
  useEffect(() => {
    if (!isUnlockedForSync) {
      setSyncIndicator({ initialized: false, phase: "idle", headSeq: 0, pendingOps: 0 });
      return;
    }
    let alive = true;
    api
      .getSyncStatus()
      .then((st) => {
        if (!alive) return;
        setSyncIndicator((prev) => ({
          initialized: st.initialized,
          phase: !st.initialized
            ? "idle"
            : st.quarantinedReason
              ? "quarantined"
              : prev.phase === "syncing"
                ? "syncing"
                : prev.phase === "offline"
                  ? "offline"
                  : "synced",
          headSeq: st.lastVerifiedHeadSeq,
          pendingOps: st.pendingOutboxOps,
        }));
      })
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, [isUnlockedForSync, bootstrap, settingsState.open]);

  const handleManualSyncNow = useCallback(async () => {
    try {
      setSyncIndicator((prev) => ({ ...prev, phase: "syncing" }));
      await flushAllPendingSaves(2000);
      const rep = await api.runSyncNow();
      pushToast(translate(lang, "settings.sync.toast.synced", { seq: rep.headSeq }), "success");
    } catch (e) {
      pushToast(extractErrorMessage(e, lang), "error");
    }
  }, [lang, pushToast]);

  // Low-frequency fallback idle auto-lock check (primary locking is push-notified via vault:locked)
  const needsIdlePoll = Boolean(
    securityStatus?.passphraseEnabled &&
      !securityStatus.isLocked &&
      securityStatus.autoLockMinutes > 0,
  );
  useEffect(() => {
    if (!needsIdlePoll) return;
    const id = window.setInterval(() => {
      api
        .getSecurityStatus()
        .then((s) => {
          setSecurityStatus((prev) =>
            prev &&
            prev.isLocked === s.isLocked &&
            prev.recoveryMode === s.recoveryMode &&
            prev.passphraseEnabled === s.passphraseEnabled &&
            prev.confidentialObjectCount === s.confidentialObjectCount &&
            prev.autoLockMinutes === s.autoLockMinutes
              ? prev
              : s,
          );
          if (s.isLocked || s.recoveryMode) {
            clearSensitiveCaches();
            workspaceSessionPersisterRef.current.reset();
            dbSettingsReadyRef.current = false;
            lastDbValuesRef.current = {};
            setBootstrap(null);
            setBootObjectDetail(null);
            setActiveObjectDetail(null);
          }
        })
        .catch(() => {});
    }, 60_000);
    return () => window.clearInterval(id);
  }, [needsIdlePoll, clearSensitiveCaches]);

  const activeTab = tabs.find((t) => t.id === activeTabId) || tabs[0];
  const currentRoute: AppRoute = activeTab.history[activeTab.historyIndex] || { kind: "calendar" };

  const addToSidePanel = useCallback((item: SidePanelItem) => {
    setSidePanelOpen(true);
    setSidePanelItems((prev) => {
      if (item.kind === "object" && prev.some((p) => p.kind === "object" && p.objectId === item.objectId)) {
        return prev;
      }
      if (item.kind === "inspector" && prev.some((p) => p.kind === "inspector")) {
        return prev;
      }
      const next = [item, ...prev];
      return next.slice(0, 3);
    });
  }, []);

  const navigate = useCallback(
    (route: AppRoute, opts?: { newTab?: boolean; sidePanel?: boolean }) => {
      if (opts?.sidePanel && route.kind === "object") {
        addToSidePanel({ id: `sp_obj_${route.objectId}`, kind: "object", objectId: route.objectId });
        return;
      }

      // Kick off flushing any pending debounced writes before changing active route/tab
      void flushAllPendingSaves(1500);
      setBootObjectDetail(null);
      if (route.kind === "draft_object") {
        setActiveObjectDetail(null);
      }

      const meta = describeRoute(route, bootstrap, lang);
      if (opts?.newTab) {
        const nid = makeTabId();
        setTabs((prev) => [
          ...prev,
          { id: nid, title: meta.title, icon: meta.icon, color: meta.color, history: [route], historyIndex: 0 },
        ]);
        setActiveTabId(nid);
        return;
      }

      setTabs((prev) => pushRouteToActiveTab(prev, activeTabId, route, meta));
    },
    [activeTabId, bootstrap, lang, addToSidePanel],
  );

  const openObject = useCallback(
    (objectId: string, opts?: { newTab?: boolean; sidePanel?: boolean }) => {
      navigate({ kind: "object", objectId }, opts);
    },
    [navigate],
  );
  openObjectRef.current = openObject;

  const openDraftObject = useCallback(
    (
      spec: {
        typeId: string;
        templateId?: string;
        skipDefaultTemplate?: boolean;
        titleOverride?: string;
      },
      opts?: { newTab?: boolean },
    ) => {
      navigate(
        {
          kind: "draft_object",
          draftId: makeDraftId(),
          typeId: spec.typeId,
          templateId: spec.templateId,
          skipDefaultTemplate: spec.skipDefaultTemplate,
          titleOverride: spec.titleOverride,
        },
        opts,
      );
    },
    [navigate],
  );

  const openTemplateEditor = useCallback(
    (templateId: string, opts?: { newTab?: boolean }) => {
      navigate({ kind: "template", templateId }, opts);
    },
    [navigate],
  );

  // One-click object creation using drafts:
  // - Weblink -> Opens dedicated Add Weblink dialog (auto URL parser & thumbnail preview!)
  // - File -> Opens native file picker
  // - Daily Note -> Opens Today's Calendar Day view lazily (no empty DB record!)
  // - All other types -> Opens an ephemeral in-memory draft with Title focused; persists only on first edit!
  const handleInstantCreateType = useCallback(
    async (ot: ObjectType) => {
      if (!bootstrap) return;
      if (ot.slug === "weblink") {
        setAddWeblinkState({ open: true });
        return;
      }
      if (ot.slug === "file") {
        try {
          const ingested = await api.pickAndIngestFiles(bootstrap.activeSpace.id, null, true);
          if (ingested.length === 0) return;
          void refreshBootstrap(bootstrap.activeSpace.id);
          const firstCreated = ingested.find((r) => r.createdObject)?.createdObject;
          if (firstCreated) {
            openObject(firstCreated.object.id);
          }
          pushToast(
            translate(lang, "file.toast.importedAsObjects", { count: ingested.length }),
            "success",
          );
        } catch (e) {
          pushToast(extractErrorMessage(e), "error");
        }
        return;
      }
      if (ot.slug === "daily_note") {
        setCalendarJumpTick((n) => n + 1);
        navigate({ kind: "calendar", date: getLocalTodayYmd(), view: "day" });
        return;
      }
      openDraftObject({ typeId: ot.id });
    },
    [bootstrap, lang, refreshBootstrap, openObject, openDraftObject, navigate, pushToast],
  );

  const handleInstantCreateBlankType = useCallback(
    async (ot: ObjectType) => {
      if (!bootstrap) return;
      openDraftObject({ typeId: ot.id, skipDefaultTemplate: true });
    },
    [bootstrap, openDraftObject],
  );

  const handleCreateFromTemplateId = useCallback(
    async (templateId: string) => {
      if (!bootstrap) return;
      const tpl = (bootstrap.templates || []).find((x) => x.id === templateId);
      if (tpl) {
        const ot = bootstrap.objectTypes.find((x) => x.id === tpl.typeId);
        if (ot?.slug !== "daily_note") {
          openDraftObject({ typeId: tpl.typeId, templateId });
          return;
        }
      }
      try {
        const fallbackTitle =
          tpl && !tpl.defaultTitle.trim() ? translate(lang, "common.untitled") : null;
        const detail = await api.createObjectFromTemplate(templateId, fallbackTitle, null);
        void refreshBootstrap(bootstrap.activeSpace.id);
        if (tpl) {
          pushToast(
            translate(lang, "db.toast.createdFromTemplate", { name: tpl.name }),
            "success",
          );
        }
        openObject(detail.object.id);
      } catch (e) {
        pushToast(extractErrorMessage(e), "error");
      }
    },
    [bootstrap, lang, refreshBootstrap, openObject, openDraftObject, pushToast],
  );

  const handleCreateNewTemplateForType = useCallback(
    async (ot: ObjectType) => {
      if (!bootstrap) return;
      try {
        const created = await api.upsertTemplate({
          spaceId: bootstrap.activeSpace.id,
          typeId: ot.id,
          name: translate(lang, "template.studio.newDefaultName", {
            type: localizeTypeName(ot, lang),
          }),
          description: "",
          icon: ot.icon,
          defaultTitle: "",
          subtitle: "",
          coverColor: ot.color,
          properties: {},
          blocks: [{ blockType: "paragraph", content: "", props: {} }],
        });
        await refreshBootstrap(bootstrap.activeSpace.id);
        openTemplateEditor(created.id);
      } catch (e) {
        pushToast(extractErrorMessage(e), "error");
      }
    },
    [bootstrap, lang, refreshBootstrap, openTemplateEditor, pushToast],
  );

  const handleUpdateObjectTypeLayout = useCallback(
    async (typeId: string, layout: PageLayout) => {
      if (!bootstrap) return;
      const targetSpaceId = bootstrap.activeSpace.id;
      const current = bootstrap.objectTypes.find((ot) => ot.id === typeId);
      if (!current || current.layout === layout) return;
      setBootstrap((prev) =>
        prev
          ? {
              ...prev,
              objectTypes: prev.objectTypes.map((ot) =>
                ot.id === typeId ? { ...ot, layout } : ot,
              ),
            }
          : prev,
      );
      try {
        await api.updateObjectTypeLayout(typeId, layout);
      } catch (e) {
        void refreshBootstrap(targetSpaceId);
        pushToast(extractErrorMessage(e), "error");
      }
    },
    [bootstrap, refreshBootstrap, pushToast],
  );

  const handleCreateWithTitle = useCallback(
    async (typeId: string, title: string) => {
      if (!bootstrap) return;
      const trimmed = title.trim();
      if (!trimmed) {
        openDraftObject({ typeId });
        return;
      }
      try {
        const detail = await api.createObject({
          spaceId: bootstrap.activeSpace.id,
          typeId,
          title: trimmed,
        });
        void refreshBootstrap(bootstrap.activeSpace.id);
        openObject(detail.object.id);
      } catch (e) {
        pushToast(extractErrorMessage(e), "error");
      }
    },
    [bootstrap, refreshBootstrap, openObject, openDraftObject, pushToast],
  );

  const canNavigateHistory = Boolean(
    bootstrap &&
      securityStatus &&
      !securityStatus.isLocked &&
      !securityStatus.recoveryMode &&
      !resizingPanel &&
      !cmdOpen &&
      !addWeblinkState.open &&
      quickCreateTypeId === undefined &&
      simpleModal === null &&
      !settingsState.open &&
      tagEditState === null &&
      tagMergeSource === null &&
      tagDeleteTarget === null &&
      !shortcutsOpen,
  );

  const stepHistory = useCallback(
    (direction: HistoryDirection) => {
      if (!canStepTabHistory(tabs, activeTabId, direction)) return;
      void flushAllPendingSaves(1500);
      setBootObjectDetail(null);
      setTabs((prev) =>
        stepTabHistory(prev, activeTabId, direction, (route) =>
          describeRoute(route, bootstrap, lang),
        ),
      );
    },
    [tabs, activeTabId, bootstrap, lang],
  );

  const goBack = useCallback(() => {
    stepHistory("back");
  }, [stepHistory]);

  const goForward = useCallback(() => {
    stepHistory("forward");
  }, [stepHistory]);

  const closeTab = useCallback(
    (id: string) => {
      void flushAllPendingSaves(1500);
      setTabs((prev) => {
        if (prev.length <= 1) return prev;
        const idx = prev.findIndex((t) => t.id === id);
        const next = prev.filter((t) => t.id !== id);
        if (id === activeTabId) {
          const fallback = next[Math.max(0, idx - 1)] || next[0];
          setActiveTabId(fallback.id);
        }
        return next;
      });
    },
    [activeTabId],
  );

  const newTab = useCallback(() => {
    navigate({ kind: "home" }, { newTab: true });
  }, [navigate]);

  const toggleFocusMode = useCallback(() => {
    setFocusMode((cur) => {
      const next = !cur;
      if (next) {
        pushToast(translate(lang, "app.toast.focusStarted"), "info");
      }
      return next;
    });
  }, [pushToast, lang]);

  const jumpToday = useCallback(() => {
    if (!bootstrap) return;
    setCalendarJumpTick((n) => n + 1);
    navigate({ kind: "calendar", date: getLocalTodayYmd(), view: "day" });
  }, [bootstrap, navigate]);

  const handleLockVault = useCallback(async () => {
    try {
      await flushAllPendingSaves(2500);
      const sec = await api.lockVault();
      clearSensitiveCaches();
      workspaceSessionPersisterRef.current.reset();
      dbSettingsReadyRef.current = false;
      lastDbValuesRef.current = {};
      setSecurityStatus(sec);
      setBootstrap(null);
      setBootObjectDetail(null);
      setActiveObjectDetail(null);
      pushToast(translate(lang, "app.toast.vaultLocked"), "info");
    } catch (e) {
      pushToast(extractErrorMessage(e), "error");
    }
  }, [pushToast, lang, clearSensitiveCaches]);

  const handleToggleLanguage = useCallback(() => {
    const next: Language = lang === "en" ? "ja" : "en";
    setLang(next);
    pushToast(translate(next, "app.toast.languageSwitched"), "info");
  }, [lang, setLang, pushToast]);

  // Global keyboard shortcuts
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      const ctrl = e.ctrlKey || e.metaKey;
      const k = e.key.toLowerCase();

      if (ctrl && (k === "k" || k === "p")) {
        e.preventDefault();
        setCmdOpen((v) => !v);
      } else if (ctrl && e.shiftKey && k === "h") {
        e.preventDefault();
        navigate({ kind: "home" });
      } else if (ctrl && k === "u") {
        e.preventDefault();
        setQuickCreateTypeId(null);
      } else if (ctrl && k === ",") {
        e.preventDefault();
        setSettingsState((s) =>
          s.open ? { ...s, open: false } : { open: true, section: "appearance", objectTypeId: null },
        );
      } else if (ctrl && e.shiftKey && k === "b") {
        e.preventDefault();
        setShortcutsOpen((v) => !v);
      } else if (ctrl && e.shiftKey && k === "l" && securityStatus?.passphraseEnabled) {
        e.preventDefault();
        handleLockVault();
      } else if (ctrl && k === "\\") {
        e.preventDefault();
        setSidebarOpen((v) => !v);
      } else if (ctrl && k === "t") {
        e.preventDefault();
        newTab();
      } else if (ctrl && k === "w" && tabs.length > 1) {
        e.preventDefault();
        closeTab(activeTabId);
      } else if ((e.altKey && e.key === "ArrowLeft") || e.key === "BrowserBack") {
        e.preventDefault();
        if (canNavigateHistory) goBack();
      } else if ((e.altKey && e.key === "ArrowRight") || e.key === "BrowserForward") {
        e.preventDefault();
        if (canNavigateHistory) goForward();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [
    activeTabId,
    tabs.length,
    securityStatus?.passphraseEnabled,
    canNavigateHistory,
    navigate,
    goBack,
    goForward,
    newTab,
    closeTab,
    handleLockVault,
  ]);

  // Global mouse side-button navigation (Back = button 3, Forward = button 4)
  const canNavigateHistoryRef = useRef(canNavigateHistory);
  canNavigateHistoryRef.current = canNavigateHistory;
  const stepHistoryRef = useRef(stepHistory);
  stepHistoryRef.current = stepHistory;

  useEffect(() => {
    return registerSideButtonHistoryNavigation(window, {
      canNavigate: () => canNavigateHistoryRef.current,
      onNavigate: (direction) => stepHistoryRef.current(direction),
    });
  }, []);

  // Native Tauri OS File Drag & Drop Coordinator:
  // - Inside active BlockEditor -> delegates one-time DropTicket to embed at caret/drop Y
  // - Anywhere else in workspace -> imports dropped file(s) as encrypted standalone File object(s)
  const activeSpaceIdRef = useRef<string | null>(activeSpaceId);
  activeSpaceIdRef.current = activeSpaceId;
  const langLiveRef = useRef<Language>(lang);
  langLiveRef.current = lang;

  useEffect(() => {
    let alive = true;
    let unDrag: (() => void) | null = null;
    let unDrop: (() => void) | null = null;

    try {
      listen<{ kind: string; count: number; logicalX: number; logicalY: number }>(
        "vault:file-drag",
        (ev) => {
          if (!alive) return;
          const p = ev.payload;
          const ed = getActiveEditorFileDropHandler();
          if (p.kind === "leave") {
            ed?.onDragHover(0, 0, false);
            setFileDragMode(null);
            return;
          }
          if (ed && ed.isInsideEditor(p.logicalX, p.logicalY)) {
            ed.onDragHover(p.logicalX, p.logicalY, true);
            setFileDragMode("embed");
          } else {
            ed?.onDragHover(0, 0, false);
            setFileDragMode("import");
          }
        },
      )
        .then((fn) => {
          if (alive) unDrag = fn;
          else fn();
        })
        .catch(() => {});

      listen<FileDropTicketPayload>("vault:file-drop", async (ev) => {
        if (!alive) return;
        const payload = ev.payload;
        const ed = getActiveEditorFileDropHandler();
        ed?.onDragHover(0, 0, false);
        setFileDragMode(null);

        if (ed && ed.isInsideEditor(payload.logicalX, payload.logicalY)) {
          const handled = await ed.onDropFiles(payload);
          if (handled) return;
        }

        const sid = activeSpaceIdRef.current;
        if (!sid) return;
        try {
          const results = await api.ingestDroppedFiles(payload.ticketId, sid, null, true);
          if (results.length > 0) {
            void refreshBootstrap(sid);
            const firstObj = results.find((r) => r.createdObject)?.createdObject;
            if (firstObj) {
              openObject(firstObj.object.id);
            }
            pushToast(
              translate(langLiveRef.current, "file.toast.importedAsObjects", {
                count: results.length,
              }),
              "success",
            );
          }
        } catch (err) {
          pushToast(extractErrorMessage(err, langLiveRef.current), "error");
        }
      })
        .then((fn) => {
          if (alive) unDrop = fn;
          else fn();
        })
        .catch(() => {});
    } catch {
      // Running outside Tauri (e.g. plain Vite browser dev)
    }

    return () => {
      alive = false;
      unDrag?.();
      unDrop?.();
    };
  }, [openObject, pushToast, refreshBootstrap]);

  // Listen for background Weblink metadata fetch progress.
  useEffect(() => {
    let alive = true;
    let unEnrich: (() => void) | null = null;
    try {
      listen<WeblinkEnrichProgressEvent>("weblink:enrich-progress", (ev) => {
        if (!alive) return;
        const p = ev.payload;
        if (p.updatedObject) {
          notifyObjectUpdated(p.updatedObject);
        }
        if (p.done) {
          setWeblinkEnrichProgress((prev) => (prev && prev.jobId === p.jobId ? null : prev));
          if (p.spaceId && p.spaceId === activeSpaceIdRef.current) {
            void refreshBootstrap(p.spaceId);
          }
          if (p.cancelled) {
            pushToast(
              translate(langLiveRef.current, "weblink.enrich.toast.cancelled", {
                enriched: p.enriched,
                completed: p.completed,
                total: p.total,
              }),
              "info",
            );
          } else if (p.enriched > 0) {
            pushToast(
              translate(langLiveRef.current, "weblink.enrich.toast.done", {
                enriched: p.enriched,
                total: p.total,
              }),
              "success",
            );
          } else if (p.failed > 0) {
            pushToast(
              translate(langLiveRef.current, "weblink.enrich.toast.noneFetched", {
                total: p.total,
              }),
              "info",
            );
          }
          return;
        }
        setWeblinkEnrichProgress((prev) => ({
          jobId: p.jobId,
          spaceId: p.spaceId,
          total: p.total,
          completed: p.completed,
          enriched: p.enriched,
          failed: p.failed,
          cancelling: prev?.jobId === p.jobId ? prev.cancelling : false,
        }));
      })
        .then((fn) => {
          if (alive) unEnrich = fn;
          else fn();
        })
        .catch(() => {});
    } catch {
      // Running outside Tauri (e.g. plain Vite browser dev)
    }
    return () => {
      alive = false;
      unEnrich?.();
    };
  }, [pushToast, refreshBootstrap]);

  const syncActiveTabTitle = useCallback(
    (detail: ObjectDetail) => {
      setActiveObjectDetail(detail);
      const nextTitle = detail.object.title;
      const nextIcon = detail.object.icon || detail.object.typeIcon;
      const nextColor = detail.object.typeColor;
      setTabs((prev) => {
        const idx = prev.findIndex((t) => t.id === activeTabId);
        if (idx < 0) return prev;
        const cur = prev[idx];
        if (cur.title === nextTitle && cur.icon === nextIcon && cur.color === nextColor) {
          return prev;
        }
        const next = prev.slice();
        next[idx] = { ...cur, title: nextTitle, icon: nextIcon, color: nextColor };
        return next;
      });
    },
    [activeTabId],
  );

  // Memoized callbacks for React.memo(TitleBar) and React.memo(LeftSidebar)
  const handleToggleSidebar = useCallback(() => setSidebarOpen((v) => !v), []);
  const handleToggleSidePanel = useCallback(() => {
    setSidePanelOpen((prev) => {
      const next = !prev;
      if (next) {
        setSidePanelItems((items) =>
          items.length === 0 ? [{ id: "sp_inspector", kind: "inspector" }] : items,
        );
      }
      return next;
    });
  }, []);
  const handleSelectTab = useCallback((tid: string) => {
    void flushAllPendingSaves(1500);
    setActiveTabId(tid);
  }, []);
  const sidebarOpenRef = useRef(sidebarOpen);
  sidebarOpenRef.current = sidebarOpen;
  const sidePanelItemsRef = useRef(sidePanelItems);
  sidePanelItemsRef.current = sidePanelItems;
  const spaceSwitchSeqRef = useRef(0);

  const handleSwitchSpace = useCallback(
    async (sid: string) => {
      const seq = ++spaceSwitchSeqRef.current;
      await flushAllPendingSaves(1500);
      if (spaceSwitchSeqRef.current !== seq) return;
      clearSensitiveCaches();
      try {
        await enqueueObjectSave("app:activeSpaceId", async () => {
          if (spaceSwitchSeqRef.current !== seq) return;
          const boot = await api.getBootstrap(sid);
          if (spaceSwitchSeqRef.current !== seq) return;
          const nextSpaceId = boot.activeSpace.id;
          const homeTab: WorkspaceTab = {
            id: makeTabId(),
            title: translate(langLiveRef.current, "app.route.home"),
            icon: "home",
            color: "#9333EA",
            history: [{ kind: "home" }],
            historyIndex: 0,
          };
          setBootstrap(boot);
          setActiveSpaceId(nextSpaceId);
          setBootObjectDetail(null);
          setActiveObjectDetail(null);
          const remainingSidePanel = sidePanelItemsRef.current.filter(
            (item) => item.kind === "inspector",
          );
          setSidePanelItems(remainingSidePanel);
          if (remainingSidePanel.length === 0) {
            setSidePanelOpen(false);
          }
          setTabs([homeTab]);
          setActiveTabId(homeTab.id);

          workspaceSessionPersisterRef.current.schedule(
            buildWorkspaceSessionPayload(nextSpaceId, homeTab.id, sidebarOpenRef.current, [
              homeTab,
            ]),
          );

          const serialized = JSON.stringify(nextSpaceId);
          if (lastDbValuesRef.current.activeSpaceId !== serialized) {
            lastDbValuesRef.current.activeSpaceId = serialized;
            try {
              await api.setAppSetting("activeSpaceId", nextSpaceId);
            } catch {
              if (lastDbValuesRef.current.activeSpaceId === serialized) {
                delete lastDbValuesRef.current.activeSpaceId;
              }
            }
          }
        });
      } catch (e) {
        if (spaceSwitchSeqRef.current !== seq) return;
        if (extractErrorCode(e) === "VAULT_LOCKED") {
          void loadBootstrap(sid);
          return;
        }
        pushToast(extractErrorMessage(e), "error");
      }
    },
    [clearSensitiveCaches, loadBootstrap, pushToast],
  );
  handleSwitchSpaceRef.current = handleSwitchSpace;
  const handleSpaceDeleted = useCallback(
    async (result: DeleteSpaceResult, deletedSpaceName: string) => {
      const seq = ++spaceSwitchSeqRef.current;
      setSettingsState((s) => ({ ...s, open: false }));
      clearSensitiveCaches();
      workspaceSessionPersisterRef.current.reset();
      setWeblinkEnrichProgress((prev) =>
        prev && prev.spaceId === result.deletedSpaceId ? null : prev,
      );
      delete lastDbValuesRef.current.activeSpaceId;
      try {
        await enqueueObjectSave("app:activeSpaceId", async () => {
          if (spaceSwitchSeqRef.current !== seq) return;
          const boot = await api.getBootstrap(result.nextSpaceId);
          if (spaceSwitchSeqRef.current !== seq) return;
          const nextSpaceId = boot.activeSpace.id;
          const homeTab: WorkspaceTab = {
            id: makeTabId(),
            title: translate(langLiveRef.current, "app.route.home"),
            icon: "home",
            color: "#9333EA",
            history: [{ kind: "home" }],
            historyIndex: 0,
          };
          setBootstrap(boot);
          setActiveSpaceId(nextSpaceId);
          setBootObjectDetail(null);
          setActiveObjectDetail(null);
          const remainingSidePanel = sidePanelItemsRef.current.filter(
            (item) => item.kind === "inspector",
          );
          setSidePanelItems(remainingSidePanel);
          if (remainingSidePanel.length === 0) {
            setSidePanelOpen(false);
          }
          setTabs([homeTab]);
          setActiveTabId(homeTab.id);

          workspaceSessionPersisterRef.current.schedule(
            buildWorkspaceSessionPayload(nextSpaceId, homeTab.id, sidebarOpenRef.current, [
              homeTab,
            ]),
          );

          const serialized = JSON.stringify(nextSpaceId);
          lastDbValuesRef.current.activeSpaceId = serialized;
          try {
            await api.setAppSetting("activeSpaceId", nextSpaceId);
          } catch {
            if (lastDbValuesRef.current.activeSpaceId === serialized) {
              delete lastDbValuesRef.current.activeSpaceId;
            }
          }
        });
        pushToast(
          translate(langLiveRef.current, "settings.space.deletedToast", {
            name: deletedSpaceName,
          }),
          "info",
        );
      } catch (e) {
        if (spaceSwitchSeqRef.current !== seq) return;
        if (extractErrorCode(e) === "VAULT_LOCKED") {
          void loadBootstrap(null);
          return;
        }
        pushToast(extractErrorMessage(e), "error");
        void loadBootstrap(null);
      }
    },
    [clearSensitiveCaches, loadBootstrap, pushToast],
  );
  const handleOpenNewSpace = useCallback(() => setSimpleModal("space"), []);
  const handleOpenAddWeblink = useCallback(
    (initialUrl?: string) => setAddWeblinkState({ open: true, initialUrl }),
    [],
  );
  const handleOpenCommandPalette = useCallback(() => setCmdOpen(true), []);
  const handleOpenTypeStudio = useCallback(
    (tid?: string) => openSettings("object_types", tid ?? "__new__"),
    [openSettings],
  );
  const handleCreateTag = useCallback(() => setTagEditState({}), []);
  const handleCreateCollection = useCallback(() => setSimpleModal("collection"), []);
  const handleOpenSettingsSidebar = useCallback(
    (section?: SettingsSection) => openSettings(section ?? "appearance"),
    [openSettings],
  );
  const handleOpenShortcuts = useCallback(() => setShortcutsOpen(true), []);

  const currentSpaceId = bootstrap?.activeSpace.id ?? null;

  const handleReorderObjectTypes = useCallback(
    async (orderedTypeIds: string[]) => {
      if (!currentSpaceId || orderedTypeIds.length === 0) return;
      const spaceId = currentSpaceId;
      objectTypeReorderSeqRef.current += 1;
      const seq = objectTypeReorderSeqRef.current;

      setBootstrap((prev) => {
        if (!prev || prev.activeSpace.id !== spaceId) return prev;
        const byId = new Map(prev.objectTypes.map((ot) => [ot.id, ot]));
        const reordered: ObjectType[] = [];
        const seen = new Set<string>();
        for (const id of orderedTypeIds) {
          const match = byId.get(id);
          if (match && !seen.has(id)) {
            seen.add(id);
            reordered.push(match);
          }
        }
        for (const ot of prev.objectTypes) {
          if (!seen.has(ot.id)) reordered.push(ot);
        }
        return {
          ...prev,
          objectTypes: applyObjectTypeSortOrder(reordered),
        };
      });

      try {
        const persisted = await api.reorderObjectTypes(spaceId, orderedTypeIds);
        if (objectTypeReorderSeqRef.current !== seq) return;
        setBootstrap((prev) =>
          prev && prev.activeSpace.id === spaceId ? { ...prev, objectTypes: persisted } : prev,
        );
      } catch (e) {
        if (objectTypeReorderSeqRef.current !== seq) return;
        pushToast(extractErrorMessage(e), "error");
        void refreshBootstrap(spaceId);
      }
    },
    [currentSpaceId, pushToast, refreshBootstrap],
  );

  const handleTogglePinTag = useCallback(
    async (tag: Tag) => {
      const nextPinned = !tag.pinned;
      try {
        await api.updateTag({ id: tag.id, pinned: nextPinned });
        await refreshBootstrap(tag.spaceId);
        pushToast(
          translate(lang, nextPinned ? "tags.toast.pinned" : "tags.toast.unpinned", {
            name: tag.name,
          }),
          "info",
        );
      } catch (e) {
        pushToast(extractErrorMessage(e), "error");
      }
    },
    [lang, refreshBootstrap, pushToast],
  );

  const handleTagMerged = useCallback(
    (sourceTag: Tag, targetTag: Tag) => {
      setTabs((prev) =>
        prev.map((tab) => {
          const nextHistory = tab.history.map((r) =>
            r.kind === "tag" && r.tagId === sourceTag.id
              ? ({ kind: "tag", tagId: targetTag.id } as AppRoute)
              : r,
          );
          const cur = nextHistory[tab.historyIndex];
          if (cur && cur.kind === "tag" && cur.tagId === targetTag.id) {
            return {
              ...tab,
              history: nextHistory,
              title: `#${targetTag.name}`,
              color: targetTag.color,
            };
          }
          return { ...tab, history: nextHistory };
        }),
      );
      void refreshBootstrap(targetTag.spaceId);
    },
    [refreshBootstrap],
  );

  const handleTagDeleted = useCallback(
    (tag: Tag) => {
      setTabs((prev) =>
        prev.map((tab) => {
          const nextHistory = tab.history.map((r) =>
            r.kind === "tag" && r.tagId === tag.id ? ({ kind: "tags" } as AppRoute) : r,
          );
          const cur = nextHistory[tab.historyIndex];
          if (cur && cur.kind === "tags") {
            return {
              ...tab,
              history: nextHistory,
              title: translate(lang, "app.route.tags"),
              icon: "hash",
              color: "#4F46E5",
            };
          }
          return { ...tab, history: nextHistory };
        }),
      );
      void refreshBootstrap(tag.spaceId);
    },
    [lang, refreshBootstrap],
  );

  const handleDraftMaterialized = useCallback(
    (draftId: string, detail: ObjectDetail) => {
      setActiveObjectDetail(detail);
      setTabs((prev) =>
        replaceDraftObjectInTabs(prev, draftId, detail.object.id, {
          title: detail.object.title,
          icon: detail.object.icon || detail.object.typeIcon,
          color: detail.object.typeColor,
        }),
      );
    },
    [],
  );

  const handleDiscardDraft = useCallback(
    (draftId: string) => {
      setActiveObjectDetail(null);
      setTabs((prev) =>
        removeDraftObjectFromTabs(prev, draftId, (route) =>
          describeRoute(route, bootstrap, lang),
        ),
      );
    },
    [bootstrap, lang],
  );

  const handleObjectDeleted = useCallback(
    (deletedObjectId: string) => {
      setBootObjectDetail((prev) => (prev?.object.id === deletedObjectId ? null : prev));
      setActiveObjectDetail((prev) => (prev?.object.id === deletedObjectId ? null : prev));
      const hadDeletedSidePanelItem = sidePanelItems.some(
        (item) =>
          (item.kind === "object" || item.kind === "local_graph") &&
          item.objectId === deletedObjectId,
      );
      if (hadDeletedSidePanelItem) {
        const nextItems = sidePanelItems.filter(
          (item) =>
            !(
              (item.kind === "object" || item.kind === "local_graph") &&
              item.objectId === deletedObjectId
            ),
        );
        setSidePanelItems(nextItems);
        if (nextItems.length === 0) setSidePanelOpen(false);
      }
      setTabs((prev) =>
        removeDeletedObjectFromTabs(prev, deletedObjectId, (route) =>
          describeRoute(route, bootstrap, lang),
        ),
      );
    },
    [bootstrap, lang, sidePanelItems],
  );

  // Vault Locked Gate
  if (securityStatus?.isLocked) {
    return (
      <VaultLockScreen
        securityStatus={securityStatus}
        onUnlocked={(sec) => {
          setSecurityStatus(sec);
          loadBootstrap(activeSpaceId);
        }}
      />
    );
  }

  // Startup Recovery Mode Gate (when active DB fails AEAD / integrity check)
  if (securityStatus?.recoveryMode) {
    return (
      <VaultRecoveryScreen
        securityStatus={securityStatus}
        onRecovered={() => {
          void loadBootstrap(null);
        }}
      />
    );
  }

  if (!bootstrap && pendingInitialSync) {
    return (
      <main className="lock-screen">
        <div className="lock-card pending-sync-card">
          <Suspense fallback={<span>{t("common.loading")}</span>}>
            <SyncSettingsPanel
              autoSyncEnabled={autoSyncEnabled}
              onToggleAutoSync={setAutoSyncEnabled}
              onWorkspaceMutated={loadSyncedWorkspace}
              onToast={pushToast}
            />
          </Suspense>
        </div>
        <div className="toast-container" aria-live="polite">
          {toasts.map((toast) => (
            <div key={toast.id} className={`toast ${toast.kind}`}>{toast.message}</div>
          ))}
        </div>
      </main>
    );
  }

  if (!bootstrap || !securityStatus) {
    return <div className="lock-screen" />;
  }

  const handlePaletteAction = async (action: string) => {
    if (action === "home") navigate({ kind: "home" });
    else if (action === "add_weblink") setAddWeblinkState({ open: true });
    else if (action === "quick_create") setQuickCreateTypeId(null);
    else if (action === "today") jumpToday();
    else if (action === "tasks") navigate({ kind: "tasks" });
    else if (action === "graph") navigate({ kind: "graph" });
    else if (action === "tags") navigate({ kind: "tags" });
    else if (action === "focus") toggleFocusMode();
    else if (action === "theme") toggleThemeQuick();
    else if (action === "language") handleToggleLanguage();
    else if (action === "settings") openSettings("appearance");
    else if (action === "lock") handleLockVault();
    else if (action === "snapshot") {
      try {
        const snap = await api.createSnapshot("palette");
        pushToast(t("app.toast.snapshotSaved", { filename: snap.filename }), "success");
      } catch (e) {
        pushToast(extractErrorMessage(e), "error");
      }
    }
  };

  const handleToggleInspector = () => {
    const hasInspector = sidePanelItems.some((item) => item.kind === "inspector");
    if (sidePanelOpen && hasInspector) {
      setSidePanelOpen(false);
    } else {
      addToSidePanel({ id: "sp_inspector", kind: "inspector" });
    }
  };

  return (
    <div className="app-shell">
      <TitleBar
        tabs={tabs}
        activeTabId={activeTabId}
        sidebarOpen={sidebarOpen}
        sidePanelOpen={sidePanelOpen}
        focusMode={focusMode}
        canGoBack={canStepTabHistory(tabs, activeTabId, "back")}
        canGoForward={canStepTabHistory(tabs, activeTabId, "forward")}
        syncIndicator={syncIndicator}
        settingsOpen={settingsState.open}
        onClickSync={() => void handleManualSyncNow()}
        onOpenSyncSettings={() => openSettings("sync")}
        onOpenCloudflareSettings={() => openSettings("cloudflare")}
        onToggleSidebar={handleToggleSidebar}
        onToggleSidePanel={handleToggleSidePanel}
        onGoBack={goBack}
        onGoForward={goForward}
        onSelectTab={handleSelectTab}
        onCloseTab={closeTab}
        onNewTab={newTab}
        onToggleFocusMode={toggleFocusMode}
        onFocusComplete={handleFocusComplete}
      />

      <div className={`workspace-body ${!sidebarOpen || focusMode ? "sidebar-closed" : ""}`}>
        {sidebarOpen && !focusMode && (
          <>
            <LeftSidebar
              bootstrap={bootstrap}
              currentRoute={currentRoute}
              theme={theme}
              focusMode={focusMode}
              passphraseEnabled={securityStatus.passphraseEnabled}
              onNavigate={navigate}
              onSwitchSpace={handleSwitchSpace}
              onOpenNewSpace={handleOpenNewSpace}
              onQuickCreateType={handleInstantCreateType}
              onQuickCreateBlankType={handleInstantCreateBlankType}
              onCreateFromTemplate={(tpl) => void handleCreateFromTemplateId(tpl.id)}
              onOpenTemplateEditor={(tid) => openTemplateEditor(tid)}
              onCreateTemplateForType={(ot) => void handleCreateNewTemplateForType(ot)}
              onOpenAddWeblink={handleOpenAddWeblink}
              onOpenCommandPalette={handleOpenCommandPalette}
              onJumpToday={jumpToday}
              onOpenTypeStudio={handleOpenTypeStudio}
              onReorderObjectTypes={handleReorderObjectTypes}
              onCreateTag={handleCreateTag}
              onTogglePinTag={handleTogglePinTag}
              onCreateCollection={handleCreateCollection}
              onToggleTheme={toggleThemeQuick}
              onToggleFocusMode={toggleFocusMode}
              onOpenSettings={handleOpenSettingsSidebar}
              onOpenShortcuts={handleOpenShortcuts}
              onLockVault={handleLockVault}
            />
            <div
              className={`panel-resizer ${resizingPanel === "left" ? "dragging" : ""}`}
              onMouseDown={() => setResizingPanel("left")}
              title={t("app.resizeSidebar")}
            />
          </>
        )}

        <div className="main-sheet-frame">
          <main className="main-canvas">
          <ErrorBoundary
            resetKey={`${activeSpaceId ?? ""}:${activeTabId}:${currentRoute.kind}:${"objectId" in currentRoute ? currentRoute.objectId : "templateId" in currentRoute ? currentRoute.templateId : ""}`}
            onGoHome={() => navigate({ kind: "home" })}
          >
          {currentRoute.kind === "home" && (
            <HomeView
              bootstrap={bootstrap}
              homePrefs={homePrefs}
              onChangeHomePrefs={handleChangeHomePrefs}
              onNavigate={navigate}
              onOpenObject={openObject}
              onJumpToday={jumpToday}
              onQuickCreate={() => setQuickCreateTypeId(null)}
              onQuickCreateType={handleInstantCreateType}
              onOpenTypeStudio={() => openSettings("object_types", "__new__")}
              onBootstrapRefresh={() => refreshBootstrap(bootstrap.activeSpace.id)}
              onToast={pushToast}
            />
          )}

          {(currentRoute.kind === "object" || currentRoute.kind === "draft_object") && (
            <ObjectView
              key={
                currentRoute.kind === "draft_object"
                  ? currentRoute.draftId
                  : (currentRoute.sessionKey ?? currentRoute.objectId)
              }
              objectId={currentRoute.kind === "object" ? currentRoute.objectId : null}
              draftSpec={
                currentRoute.kind === "draft_object"
                  ? {
                      draftId: currentRoute.draftId,
                      spaceId: bootstrap.activeSpace.id,
                      typeId: currentRoute.typeId,
                      templateId: currentRoute.templateId,
                      skipDefaultTemplate: currentRoute.skipDefaultTemplate,
                      titleOverride: currentRoute.titleOverride,
                    }
                  : null
              }
              initialDetail={currentRoute.kind === "object" ? bootObjectDetail : null}
              bootstrap={bootstrap}
              passphraseEnabled={securityStatus.passphraseEnabled}
              editorPrefs={editorPrefs}
              typeUiConfigVersion={typeUiConfigVersion}
              onTypeUiConfigChanged={() => setTypeUiConfigVersion((v) => v + 1)}
              onChangeTypeLayout={handleUpdateObjectTypeLayout}
              onDetailLoaded={syncActiveTabTitle}
              onMaterialized={handleDraftMaterialized}
              onDiscardDraft={handleDiscardDraft}
              onBootstrapRefresh={() => refreshBootstrap(bootstrap.activeSpace.id)}
              onOpenObject={openObject}
              onOpenType={(tid) => navigate({ kind: "object_type", typeId: tid })}
              onOpenTypeSettings={(tid) => openSettings("object_types", tid)}
              onOpenTemplateEditor={(tid) => openTemplateEditor(tid)}
              onOpenTag={(tid) => navigate({ kind: "tag", tagId: tid })}
              onOpenLocalGraph={(oid) => navigate({ kind: "graph", centerObjectId: oid })}
              onOpenInSidePanel={(oid) =>
                addToSidePanel({ id: `sp_obj_${oid}`, kind: "object", objectId: oid })
              }
              onOpenAddWeblink={(initialUrl) => setAddWeblinkState({ open: true, initialUrl })}
              onDuplicated={(newId) => openObject(newId)}
              onDeleted={handleObjectDeleted}
              onToast={pushToast}
            />
          )}

          <Suspense fallback={null}>
          {currentRoute.kind === "template" && (
            <TemplateEditorView
              key={currentRoute.templateId}
              templateId={currentRoute.templateId}
              bootstrap={bootstrap}
              editorPrefs={editorPrefs}
              onBootstrapRefresh={() => refreshBootstrap(bootstrap.activeSpace.id)}
              onOpenObject={openObject}
              onCreateFromTemplate={(tid) => void handleCreateFromTemplateId(tid)}
              onOpenType={(tid) => navigate({ kind: "object_type", typeId: tid })}
              onOpenTypeSettings={(tid) => openSettings("object_types", tid)}
              onOpenTemplate={(tid) => openTemplateEditor(tid)}
              onDeleted={(tid) => navigate({ kind: "object_type", typeId: tid })}
              onToast={pushToast}
            />
          )}

          {currentRoute.kind === "object_type" && (() => {
            const ot = bootstrap.objectTypes.find((t) => t.id === currentRoute.typeId);
            if (!ot) return <div className="empty-state">{t("app.empty.objectTypeNotFound")}</div>;
            return (
              <DatabaseView
                key={ot.id}
                title={typePlural(ot)}
                description={ot.description}
                icon={ot.icon}
                color={ot.color}
                bootstrap={bootstrap}
                filterTypeId={ot.id}
                objectType={ot}
                typeUiConfigVersion={typeUiConfigVersion}
                initialViewMode={ot.slug === "book" || ot.slug === "weblink" ? "gallery" : "wall"}
                onConfigureType={() => openSettings("object_types", ot.id)}
                onCreateNew={() => handleInstantCreateType(ot)}
                onCreateBlank={() => void handleInstantCreateBlankType(ot)}
                onCreateFromTemplate={(tid) => void handleCreateFromTemplateId(tid)}
                onOpenTemplateEditor={(tid) => openTemplateEditor(tid)}
                onCreateNewTemplate={() => void handleCreateNewTemplateForType(ot)}
                onOpenAddWeblink={() => setAddWeblinkState({ open: true })}
                onCreateCollection={() => setSimpleModal("collection")}
                onSaveAsQuery={() => navigate({ kind: "queries" })}
                onBootstrapRefresh={() => refreshBootstrap(bootstrap.activeSpace.id)}
                onOpenObject={openObject}
                onToast={pushToast}
              />
            );
          })()}

          {currentRoute.kind === "tags" && (
            <TagsView
              bootstrap={bootstrap}
              onOpenTag={(tid, opts) => navigate({ kind: "tag", tagId: tid }, opts)}
              onCreateTag={(initialName) => setTagEditState({ initialName })}
              onEditTag={(tg) => setTagEditState({ tag: tg })}
              onMergeTag={(tg) => setTagMergeSource(tg)}
              onDeleteTag={(tg) => setTagDeleteTarget(tg)}
              onTogglePinTag={handleTogglePinTag}
            />
          )}

          {currentRoute.kind === "tag" && (() => {
            const tg = bootstrap.tags.find((t) => t.id === currentRoute.tagId);
            if (!tg) return <div className="empty-state">{t("app.empty.tagNotFound")}</div>;
            return (
              <DatabaseView
                key={tg.id}
                title={`#${tg.name}`}
                description={tg.description || t("app.tagDefaultDesc")}
                icon="hash"
                color={tg.color}
                bootstrap={bootstrap}
                filterTagId={tg.id}
                tagItem={tg}
                typeUiConfigVersion={typeUiConfigVersion}
                initialViewMode="wall"
                onBackToAllTags={() => navigate({ kind: "tags" })}
                onTogglePinTag={handleTogglePinTag}
                onEditTag={(item) => setTagEditState({ tag: item })}
                onMergeTag={(item) => setTagMergeSource(item)}
                onDeleteTag={(item) => setTagDeleteTarget(item)}
                onOpenAddWeblink={() => setAddWeblinkState({ open: true })}
                onCreateCollection={() => setSimpleModal("collection")}
                onSaveAsQuery={() => navigate({ kind: "queries" })}
                onBootstrapRefresh={() => refreshBootstrap(bootstrap.activeSpace.id)}
                onOpenObject={openObject}
                onToast={pushToast}
              />
            );
          })()}

          {currentRoute.kind === "collection" && (() => {
            const col = bootstrap.collections.find((c) => c.id === currentRoute.collectionId);
            if (!col) return <div className="empty-state">{t("app.empty.collectionNotFound")}</div>;
            return (
              <DatabaseView
                key={col.id}
                title={col.name}
                description={col.description}
                icon={col.icon}
                color={col.color}
                bootstrap={bootstrap}
                filterCollectionId={col.id}
                typeUiConfigVersion={typeUiConfigVersion}
                initialViewMode="gallery"
                onOpenAddWeblink={() => setAddWeblinkState({ open: true })}
                onCreateCollection={() => setSimpleModal("collection")}
                onSaveAsQuery={() => navigate({ kind: "queries" })}
                onBootstrapRefresh={() => refreshBootstrap(bootstrap.activeSpace.id)}
                onOpenObject={openObject}
                onToast={pushToast}
              />
            );
          })()}

          {currentRoute.kind === "calendar" && (
            <CalendarView
              bootstrap={bootstrap}
              initialDate={currentRoute.date}
              initialView={currentRoute.view}
              initialSubTab={currentRoute.subTab}
              jumpTick={calendarJumpTick}
              editorPrefs={editorPrefs}
              onOpenObject={openObject}
              onOpenTypeSettings={(tid) => openSettings("object_types", tid)}
              onDailyDetailLoaded={(d) => setActiveObjectDetail(d)}
              onOpenAddWeblink={(initialUrl) => setAddWeblinkState({ open: true, initialUrl })}
              onBootstrapRefresh={() => refreshBootstrap(bootstrap.activeSpace.id)}
              onToast={pushToast}
            />
          )}

          {currentRoute.kind === "tasks" && (
            <TasksView
              bootstrap={bootstrap}
              onOpenObject={openObject}
              onBootstrapRefresh={() => refreshBootstrap(bootstrap.activeSpace.id)}
              onToast={pushToast}
            />
          )}

          {currentRoute.kind === "graph" && (
            <GraphView
              bootstrap={bootstrap}
              centerObjectId={currentRoute.centerObjectId}
              theme={isDarkTheme(theme) ? "dark" : "light"}
              uiFontPreset={uiFontPreset}
              onOpenObject={openObject}
              onToast={pushToast}
            />
          )}

          {currentRoute.kind === "queries" && (
            <QueriesView
              bootstrap={bootstrap}
              initialQueryId={currentRoute.queryId}
              onOpenObject={openObject}
              onBootstrapRefresh={() => refreshBootstrap(bootstrap.activeSpace.id)}
              onToast={pushToast}
            />
          )}

          {currentRoute.kind === "trash" && (
            <TrashView
              bootstrap={bootstrap}
              onBootstrapRefresh={() => refreshBootstrap(bootstrap.activeSpace.id)}
              onToast={pushToast}
            />
          )}
          </Suspense>
          </ErrorBoundary>
          </main>

          {sidePanelOpen && !focusMode && (
            <>
              <div
                className={`panel-resizer ${resizingPanel === "right" ? "dragging" : ""}`}
                onMouseDown={() => setResizingPanel("right")}
                title={t("app.resizeSidePanel")}
              />
              <Suspense fallback={null}>
              <RightSidePanel
                items={sidePanelItems}
                activeObject={activeObjectDetail}
                allTags={bootstrap.tags}
                spaceId={bootstrap.activeSpace.id}
                onCloseItem={(id) =>
                  setSidePanelItems((prev) => {
                    const next = prev.filter((x) => x.id !== id);
                    if (next.length === 0) setSidePanelOpen(false);
                    return next;
                  })
                }
                onSwapWithMain={(objId) => {
                  const prevMainId =
                    currentRoute.kind === "object" ? currentRoute.objectId : null;
                  openObject(objId);
                  if (prevMainId && prevMainId !== objId) {
                    setSidePanelItems((prev) =>
                      prev.map((item) =>
                        item.kind === "object" && item.objectId === objId
                          ? { id: `sp_obj_${prevMainId}`, kind: "object", objectId: prevMainId }
                          : item,
                      ),
                    );
                  }
                }}
                onOpenObject={(id, inSide) => openObject(id, { sidePanel: inSide })}
                onOpenTag={(tid) => navigate({ kind: "tag", tagId: tid })}
                onAddInspector={() => addToSidePanel({ id: "sp_inspector", kind: "inspector" })}
                onAddLocalGraph={(oid) =>
                  addToSidePanel({ id: `sp_lg_${oid}`, kind: "local_graph", objectId: oid })
                }
              />
              </Suspense>
            </>
          )}

          {/* Right-side utility bar */}
          {!focusMode && (
            <div className="right-utility-rail" aria-label={t("app.rail.ariaLabel")}>
              <button
                className="icon-btn"
                onClick={() => setCmdOpen(true)}
                title={t("app.rail.search")}
              >
                <Search size={14} />
              </button>
              <button
                className={`icon-btn ${sidePanelOpen && sidePanelItems.some((i) => i.kind === "inspector") ? "active" : ""}`}
                onClick={handleToggleInspector}
                title={t("app.rail.inspector")}
              >
                <ListTree size={14} />
              </button>
              <button
                className={`icon-btn ${currentRoute.kind === "graph" ? "active" : ""}`}
                onClick={() =>
                  navigate(
                    currentRoute.kind === "object"
                      ? { kind: "graph", centerObjectId: currentRoute.objectId }
                      : { kind: "graph" },
                  )
                }
                title={currentRoute.kind === "object" ? t("app.rail.localGraph") : t("app.rail.graphView")}
              >
                <Network size={14} />
              </button>
              <button
                className={`icon-btn ${sidePanelOpen ? "active" : ""}`}
                onClick={handleToggleSidePanel}
                title={t("app.rail.sidePanel")}
              >
                <PanelRight size={14} />
              </button>
              <div style={{ flex: 1 }} />
              <button
                className="icon-btn"
                onClick={handleToggleLanguage}
                title={t("app.rail.language")}
              >
                <Languages size={14} />
              </button>
              <button
                className={`icon-btn ${focusMode ? "active" : ""}`}
                onClick={toggleFocusMode}
                title={t("app.rail.focus")}
              >
                <CircleDashed size={14} />
              </button>
            </div>
          )}
        </div>
      </div>

      {/* Overlays & Modals */}
      <Suspense fallback={null}>
      {cmdOpen && (
        <CommandPalette
          bootstrap={bootstrap}
          passphraseEnabled={securityStatus.passphraseEnabled}
          onClose={() => setCmdOpen(false)}
          onOpenObject={openObject}
          onOpenType={(tid) => navigate({ kind: "object_type", typeId: tid })}
          onOpenTag={(tid, opts) => navigate({ kind: "tag", tagId: tid }, opts)}
          onOpenAddWeblink={(initialUrl) => setAddWeblinkState({ open: true, initialUrl })}
          onCreateWithTitle={handleCreateWithTitle}
          onCreateFromTemplate={(tid) => void handleCreateFromTemplateId(tid)}
          onOpenTemplate={(tid, opts) => openTemplateEditor(tid, opts)}
          onAction={handlePaletteAction}
        />
      )}

      {addWeblinkState.open && (
        <AddWeblinkModal
          bootstrap={bootstrap}
          initialUrl={addWeblinkState.initialUrl}
          onClose={() => setAddWeblinkState({ open: false })}
          onCreated={(detail, openAfter) => {
            if (openAfter) {
              openObject(detail.object.id);
            }
          }}
          onOpenExisting={(oid) => openObject(oid)}
          onBootstrapRefresh={() => refreshBootstrap(bootstrap.activeSpace.id)}
          onToast={pushToast}
        />
      )}

      {quickCreateTypeId !== undefined && (
        <QuickCreateModal
          bootstrap={bootstrap}
          defaultTypeId={quickCreateTypeId ?? undefined}
          onClose={() => setQuickCreateTypeId(undefined)}
          onCreated={(oid) => {
            void refreshBootstrap(bootstrap.activeSpace.id);
            openObject(oid);
          }}
          onOpenDraft={(spec) => openDraftObject(spec)}
          onSwitchToWeblink={(initialUrl) => {
            setQuickCreateTypeId(undefined);
            setAddWeblinkState({ open: true, initialUrl });
          }}
          onToast={pushToast}
        />
      )}

      {simpleModal && (
        <SimpleCreateModal
          kind={simpleModal}
          spaceId={bootstrap.activeSpace.id}
          onClose={() => setSimpleModal(null)}
          onCreated={(createdId) => {
            if (simpleModal === "space" && createdId) {
              void handleSwitchSpace(createdId);
            } else {
              void refreshBootstrap(bootstrap.activeSpace.id);
            }
          }}
          onToast={pushToast}
        />
      )}

      {settingsState.open && (
        <SettingsModal
          bootstrap={bootstrap}
          initialSection={settingsState.section}
          initialObjectTypeId={settingsState.objectTypeId}
          theme={theme}
          uiFontPreset={uiFontPreset}
          fontPreset={fontPreset}
          editorFontSize={editorFontSize}
          editorPrefs={editorPrefs}
          homePrefs={homePrefs}
          securityStatus={securityStatus}
          autoSyncEnabled={autoSyncEnabled}
          syncRevision={syncIndicator.headSeq * 1000 + syncIndicator.pendingOps}
          onToggleAutoSync={setAutoSyncEnabled}
          onChangeTheme={setTheme}
          onChangeUiFontPreset={setUiFontPreset}
          onChangeFontPreset={setFontPreset}
          onChangeEditorFontSize={setEditorFontSize}
          onChangeEditorPrefs={setEditorPrefs}
          onChangeHomePrefs={handleChangeHomePrefs}
          onTypeUiConfigChanged={() => setTypeUiConfigVersion((v) => v + 1)}
          onBootstrapRefresh={() => refreshBootstrap(bootstrap.activeSpace.id)}
          onSwitchSpace={(sid) => {
            void handleSwitchSpace(sid);
          }}
          onSpaceDeleted={(result, deletedName) => {
            void handleSpaceDeleted(result, deletedName);
          }}
          onSecurityUpdated={(s) => {
            setSecurityStatus(s);
            if (s.isLocked) {
              clearSensitiveCaches();
              workspaceSessionPersisterRef.current.reset();
              dbSettingsReadyRef.current = false;
              lastDbValuesRef.current = {};
              setBootstrap(null);
              setBootObjectDetail(null);
              setActiveObjectDetail(null);
              setWeblinkEnrichProgress(null);
            }
          }}
          onVaultRestored={() => {
            clearSensitiveCaches();
            workspaceSessionPersisterRef.current.reset();
            dbSettingsReadyRef.current = false;
            lastDbValuesRef.current = {};
            initialRoutedRef.current = false;
            setActiveSpaceId(null);
            setWeblinkEnrichProgress(null);
            void loadBootstrap(null);
          }}
          onOpenTagsView={() => navigate({ kind: "tags" })}
          onOpenTemplateEditor={(tid) => openTemplateEditor(tid)}
          onClose={() => setSettingsState((s) => ({ ...s, open: false }))}
          onToast={pushToast}
        />
      )}

      {tagEditState && (
        <TagEditModal
          spaceId={bootstrap.activeSpace.id}
          existingTags={bootstrap.tags}
          tag={tagEditState.tag}
          initialName={tagEditState.initialName}
          onClose={() => setTagEditState(null)}
          onSaved={() => {
            void refreshBootstrap(bootstrap.activeSpace.id);
          }}
          onToast={pushToast}
        />
      )}

      {tagMergeSource && (
        <TagMergeModal
          sourceTag={tagMergeSource}
          allTags={bootstrap.tags}
          onClose={() => setTagMergeSource(null)}
          onMerged={handleTagMerged}
          onToast={pushToast}
        />
      )}

      {tagDeleteTarget && (
        <TagDeleteModal
          tag={tagDeleteTarget}
          onClose={() => setTagDeleteTarget(null)}
          onDeleted={handleTagDeleted}
          onToast={pushToast}
        />
      )}

      {shortcutsOpen && <ShortcutsModal onClose={() => setShortcutsOpen(false)} />}
      </Suspense>

      {fileDragMode && (
        <div className="file-drop-window-banner">
          <Paperclip size={14} style={{ color: "var(--accent)" }} />
          <span>
            {fileDragMode === "embed" ? t("file.drop.embedHint") : t("file.drop.importObjectHint")}
          </span>
        </div>
      )}

      {/* Toasts & Live Weblink Enrichment Progress */}
      <div className="toast-container">
        {weblinkEnrichProgress && (
          <div className="weblink-enrich-toast" role="status" aria-live="polite">
            <div className="weblink-enrich-toast-row">
              <div style={{ display: "flex", alignItems: "center", gap: 7, minWidth: 0 }}>
                <Loader2 size={13.5} className="spin" style={{ color: "var(--accent)", flexShrink: 0 }} />
                <Globe size={13} style={{ color: "var(--text-muted)", flexShrink: 0 }} />
                <span
                  style={{
                    fontWeight: 550,
                    overflow: "hidden",
                    textOverflow: "ellipsis",
                    whiteSpace: "nowrap",
                  }}
                >
                  {weblinkEnrichProgress.cancelling
                    ? t("weblink.enrich.cancelling")
                    : t("weblink.enrich.progress", {
                        completed: weblinkEnrichProgress.completed,
                        total: weblinkEnrichProgress.total,
                      })}
                </span>
              </div>
              <button
                type="button"
                className="btn btn-sm btn-ghost"
                style={{ height: 22, fontSize: 11, padding: "0 7px", flexShrink: 0 }}
                disabled={Boolean(weblinkEnrichProgress.cancelling)}
                onClick={() => {
                  const jid = weblinkEnrichProgress.jobId;
                  setWeblinkEnrichProgress((prev) =>
                    prev && prev.jobId === jid ? { ...prev, cancelling: true } : prev,
                  );
                  api.cancelWeblinkEnrichment(jid).catch(() => {});
                }}
                title={t("weblink.enrich.cancelBtn")}
              >
                <X size={11.5} />
                <span>{t("weblink.enrich.cancelBtn")}</span>
              </button>
            </div>
            <div className="weblink-enrich-progress-track">
              <div
                className="weblink-enrich-progress-fill"
                style={{
                  width: `${Math.min(
                    100,
                    Math.round(
                      (weblinkEnrichProgress.completed / Math.max(1, weblinkEnrichProgress.total)) *
                        100,
                    ),
                  )}%`,
                }}
              />
            </div>
          </div>
        )}
        {toasts.map((t) => (
          <div key={t.id} className={`toast ${t.kind}`}>
            <span>{t.message}</span>
          </div>
        ))}
      </div>
    </div>
  );
};
