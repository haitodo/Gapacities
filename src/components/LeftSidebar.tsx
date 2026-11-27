import React, { useCallback, useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import {
  Calendar,
  Check,
  CheckCircle2,
  ChevronsUpDown,
  CircleDashed,
  Filter,
  FolderPlus,
  Globe,
  Hash,
  Home,
  Keyboard,
  Layers,
  LayoutGrid,
  Lock,
  Moon,
  MoreHorizontal,
  Network,
  Pin,
  PinOff,
  Plus,
  Search,
  Settings,
  Settings2,
  Sparkles,
  Sun,
  Trash2,
} from "lucide-react";
import type {
  AppRoute,
  ObjectTemplateSummary,
  ObjectType,
  SpaceBootstrap,
  Tag,
} from "../types/models";
import { useI18n } from "../i18n";
import { StudioIcon } from "./Icon";
import type { SettingsSection } from "./SettingsModal";
import { getTagBadgeStyle, getTypeBadgeStyle } from "../utils/palette";
import { isDarkTheme, type ThemeId } from "../utils/preferences";
import {
  computeSidebarDropTarget,
  evaluateSidebarDragIntent,
  reorderObjectTypesById,
  type SidebarItemRect,
} from "../utils/sidebarDnd";
import { looksLikeUrl } from "../utils/url";

interface TypeDragState {
  typeId: string;
  label: string;
  icon: string;
  color: string;
  pointerX: number;
  pointerY: number;
  insertIndex: number;
  indicatorY: number;
  indicatorLeft: number;
  indicatorWidth: number;
  isNoOp: boolean;
  isOutsideBounds: boolean;
  isIndicatorVisible: boolean;
}

interface LeftSidebarProps {
  bootstrap: SpaceBootstrap;
  currentRoute: AppRoute;
  theme: ThemeId;
  focusMode: boolean;
  passphraseEnabled: boolean;
  width?: number;
  onNavigate: (route: AppRoute, opts?: { newTab?: boolean; sidePanel?: boolean }) => void;
  onSwitchSpace: (spaceId: string) => void;
  onOpenNewSpace: () => void;
  onQuickCreateType: (objectType: ObjectType) => void;
  onQuickCreateBlankType?: (objectType: ObjectType) => void;
  onCreateFromTemplate?: (template: ObjectTemplateSummary) => void;
  onOpenTemplateEditor?: (templateId: string) => void;
  onCreateTemplateForType?: (objectType: ObjectType) => void;
  onOpenAddWeblink: (initialUrl?: string) => void;
  onOpenCommandPalette: () => void;
  onJumpToday: () => void;
  onOpenTypeStudio: (typeId?: string) => void;
  onReorderObjectTypes?: (orderedTypeIds: string[]) => void;
  onCreateTag: () => void;
  onTogglePinTag: (tag: Tag) => void;
  onCreateCollection: () => void;
  onToggleTheme: () => void;
  onToggleFocusMode: () => void;
  onOpenSettings: (section?: SettingsSection) => void;
  onOpenShortcuts: () => void;
  onLockVault: () => void;
}

export const LeftSidebar: React.FC<LeftSidebarProps> = React.memo(({
  bootstrap,
  currentRoute,
  theme,
  focusMode,
  passphraseEnabled,
  width,
  onNavigate,
  onSwitchSpace,
  onOpenNewSpace,
  onQuickCreateType,
  onQuickCreateBlankType,
  onCreateFromTemplate,
  onOpenTemplateEditor,
  onCreateTemplateForType,
  onOpenAddWeblink,
  onOpenCommandPalette,
  onJumpToday,
  onOpenTypeStudio,
  onReorderObjectTypes,
  onCreateTag,
  onTogglePinTag,
  onCreateCollection,
  onToggleTheme,
  onToggleFocusMode,
  onOpenSettings,
  onOpenShortcuts,
  onLockVault,
}) => {
  const { t, typeName, typePlural } = useI18n();
  const [spaceMenuOpen, setSpaceMenuOpen] = useState(false);
  const [newMenuOpen, setNewMenuOpen] = useState(false);
  const [newMenuQuery, setNewMenuQuery] = useState("");
  const [newMenuIdx, setNewMenuIdx] = useState(0);
  const [typeMenu, setTypeMenu] = useState<{ typeId: string; top: number; left: number } | null>(
    null,
  );
  const [collapsedSections, setCollapsedSections] = useState<Record<string, boolean>>({});
  const [typeDrag, setTypeDrag] = useState<TypeDragState | null>(null);
  const newSearchRef = useRef<HTMLInputElement | null>(null);
  const sidebarScrollRef = useRef<HTMLDivElement | null>(null);
  const typeListRef = useRef<HTMLDivElement | null>(null);
  const objectTypesRef = useRef<ObjectType[]>(bootstrap.objectTypes);
  const onReorderRef = useRef(onReorderObjectTypes);
  const typePluralRef = useRef(typePlural);
  const dragCleanupRef = useRef<(() => void) | null>(null);
  const dragStateRef = useRef<TypeDragState | null>(null);
  const suppressClickUntilRef = useRef<number>(0);
  const suppressClickCleanupRef = useRef<(() => void) | null>(null);

  objectTypesRef.current = bootstrap.objectTypes;
  onReorderRef.current = onReorderObjectTypes;
  typePluralRef.current = typePlural;

  const armTrailingClickSuppression = useCallback(() => {
    suppressClickUntilRef.current = performance.now() + 200;
    suppressClickCleanupRef.current?.();
    const swallowClick = (ce: MouseEvent) => {
      ce.preventDefault();
      ce.stopPropagation();
      cleanupSwallow();
    };
    const onNextPointerDown = () => {
      cleanupSwallow();
    };
    const timerId = window.setTimeout(() => cleanupSwallow(), 0);
    const cleanupSwallow = () => {
      window.clearTimeout(timerId);
      suppressClickUntilRef.current = 0;
      window.removeEventListener("click", swallowClick, true);
      window.removeEventListener("pointerdown", onNextPointerDown, true);
      if (suppressClickCleanupRef.current === cleanupSwallow) {
        suppressClickCleanupRef.current = null;
      }
    };
    suppressClickCleanupRef.current = cleanupSwallow;
    window.addEventListener("click", swallowClick, true);
    window.addEventListener("pointerdown", onNextPointerDown, true);
  }, []);

  useEffect(() => {
    return () => {
      dragCleanupRef.current?.();
      suppressClickCleanupRef.current?.();
      document.body.classList.remove("is-dragging-sidebar-types");
    };
  }, []);

  // Cancel any in-flight drag when switching spaces or collapsing the Object Types section.
  useEffect(() => {
    if (!dragCleanupRef.current) return;
    dragCleanupRef.current();
    dragStateRef.current = null;
    setTypeDrag(null);
  }, [bootstrap.activeSpace.id, collapsedSections.types]);

  const startTypePointerInteraction = useCallback(
    (ot: ObjectType, e: React.PointerEvent<HTMLElement>) => {
      if (!onReorderRef.current || objectTypesRef.current.length <= 1) return;
      if (e.button !== 0 || !e.isPrimary) return;
      if (e.ctrlKey || e.metaKey || e.shiftKey || e.altKey) return;

      dragCleanupRef.current?.();

      const pointerId = e.pointerId;
      const startX = e.clientX;
      const startY = e.clientY;
      const startTime = performance.now();
      const dragLabel = typePluralRef.current(ot);
      const scrollContainer = sidebarScrollRef.current;

      let isDragging = false;
      let disarmed = false;
      let cancelledByEscape = false;
      let lastClientX = startX;
      let lastClientY = startY;
      let autoScrollRaf: number | null = null;

      const measureAndUpdateDrag = (clientX: number, clientY: number) => {
        const listEl = typeListRef.current;
        if (!listEl) return;
        const rows = listEl.querySelectorAll<HTMLElement>(".sidebar-type-row[data-type-id]");
        const rects: SidebarItemRect[] = [];
        for (let i = 0; i < rows.length; i++) {
          const id = rows[i].getAttribute("data-type-id");
          if (!id) continue;
          const r = rows[i].getBoundingClientRect();
          rects.push({ id, top: r.top, bottom: r.bottom, left: r.left, right: r.right });
        }
        const scrollRect = scrollContainer?.getBoundingClientRect();
        const bounds = scrollRect
          ? {
              top: scrollRect.top,
              bottom: scrollRect.bottom,
              left: scrollRect.left,
              right: scrollRect.right,
            }
          : undefined;
        const target = computeSidebarDropTarget(clientX, clientY, rects, ot.id, bounds);
        if (!target) return;

        const nextDrag: TypeDragState = {
          typeId: ot.id,
          label: dragLabel,
          icon: ot.icon,
          color: ot.color,
          pointerX: clientX,
          pointerY: clientY,
          insertIndex: target.insertIndex,
          indicatorY: target.indicatorY,
          indicatorLeft: target.indicatorLeft,
          indicatorWidth: target.indicatorWidth,
          isNoOp: target.isNoOp,
          isOutsideBounds: target.isOutsideBounds,
          isIndicatorVisible: target.isIndicatorVisible,
        };
        dragStateRef.current = nextDrag;
        setTypeDrag(nextDrag);
      };

      const runAutoScrollStep = () => {
        autoScrollRaf = null;
        if (!isDragging || cancelledByEscape) return;
        if (scrollContainer) {
          const rect = scrollContainer.getBoundingClientRect();
          const edge = 36;
          let deltaY = 0;
          if (lastClientY < rect.top + edge) {
            const ratio = Math.min(1, (rect.top + edge - lastClientY) / edge);
            deltaY = -Math.max(2, Math.round(ratio * 10));
          } else if (lastClientY > rect.bottom - edge) {
            const ratio = Math.min(1, (lastClientY - (rect.bottom - edge)) / edge);
            deltaY = Math.max(2, Math.round(ratio * 10));
          }
          if (deltaY !== 0) {
            const before = scrollContainer.scrollTop;
            scrollContainer.scrollTop += deltaY;
            if (scrollContainer.scrollTop !== before) {
              measureAndUpdateDrag(lastClientX, lastClientY);
            }
          }
        }
        autoScrollRaf = requestAnimationFrame(runAutoScrollStep);
      };

      const stopVisualDrag = () => {
        if (autoScrollRaf !== null) {
          cancelAnimationFrame(autoScrollRaf);
          autoScrollRaf = null;
        }
        document.body.classList.remove("is-dragging-sidebar-types");
        dragStateRef.current = null;
        setTypeDrag(null);
      };

      const cleanupAll = () => {
        if (autoScrollRaf !== null) {
          cancelAnimationFrame(autoScrollRaf);
          autoScrollRaf = null;
        }
        window.removeEventListener("pointermove", onPointerMove, true);
        window.removeEventListener("pointerup", onPointerUp, true);
        window.removeEventListener("pointercancel", onCancel, true);
        window.removeEventListener("blur", onCancel);
        window.removeEventListener("keydown", onKeyDown, true);
        document.body.classList.remove("is-dragging-sidebar-types");
        if (dragCleanupRef.current === cleanupAll) {
          dragCleanupRef.current = null;
        }
      };

      const activateDrag = (clientX: number, clientY: number) => {
        isDragging = true;
        setSpaceMenuOpen(false);
        setNewMenuOpen(false);
        setTypeMenu(null);
        window.getSelection()?.removeAllRanges();
        document.body.classList.add("is-dragging-sidebar-types");
        measureAndUpdateDrag(clientX, clientY);
        autoScrollRaf = requestAnimationFrame(runAutoScrollStep);
      };

      const onKeyDown = (ke: KeyboardEvent) => {
        if (isDragging && ke.key === "Escape") {
          ke.preventDefault();
          ke.stopPropagation();
          cancelledByEscape = true;
          stopVisualDrag();
          window.removeEventListener("pointermove", onPointerMove, true);
          window.removeEventListener("keydown", onKeyDown, true);
        }
      };

      const onPointerMove = (me: PointerEvent) => {
        if (me.pointerId !== pointerId || disarmed || cancelledByEscape) return;
        lastClientX = me.clientX;
        lastClientY = me.clientY;

        if (!isDragging) {
          const decision = evaluateSidebarDragIntent({
            dx: me.clientX - startX,
            dy: me.clientY - startY,
            elapsedMs: performance.now() - startTime,
          });
          if (decision === "cancel") {
            disarmed = true;
            cleanupAll();
            return;
          }
          if (decision === "pending") return;
          me.preventDefault();
          activateDrag(me.clientX, me.clientY);
          return;
        }

        me.preventDefault();
        measureAndUpdateDrag(me.clientX, me.clientY);
      };

      const onPointerUp = (ue: PointerEvent) => {
        if (ue.pointerId !== pointerId) return;
        const finalDrag = dragStateRef.current;
        cleanupAll();

        if (cancelledByEscape) {
          armTrailingClickSuppression();
          return;
        }

        if (isDragging) {
          armTrailingClickSuppression();
          dragStateRef.current = null;
          setTypeDrag(null);
          if (finalDrag && !finalDrag.isNoOp && !finalDrag.isOutsideBounds) {
            const currentList = objectTypesRef.current;
            const nextList = reorderObjectTypesById(
              currentList,
              finalDrag.typeId,
              finalDrag.insertIndex,
            );
            if (nextList !== currentList) {
              onReorderRef.current?.(nextList.map((item) => item.id));
            }
          }
        }
      };

      const onCancel = () => {
        const wasActive = isDragging;
        cleanupAll();
        dragStateRef.current = null;
        setTypeDrag(null);
        if (wasActive) {
          armTrailingClickSuppression();
        }
      };

      dragCleanupRef.current = cleanupAll;
      window.addEventListener("pointermove", onPointerMove, true);
      window.addEventListener("pointerup", onPointerUp, true);
      window.addEventListener("pointercancel", onCancel, true);
      window.addEventListener("blur", onCancel);
      window.addEventListener("keydown", onKeyDown, true);
    },
    [armTrailingClickSuppression],
  );

  const toggleSection = (key: string) => {
    setCollapsedSections((prev) => ({ ...prev, [key]: !prev[key] }));
  };

  useEffect(() => {
    if (newMenuOpen) {
      setNewMenuQuery("");
      setNewMenuIdx(0);
      requestAnimationFrame(() => newSearchRef.current?.focus());
    }
  }, [newMenuOpen]);

  useEffect(() => {
    if (!typeMenu) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setTypeMenu(null);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [typeMenu]);

  const clickOpts = (e: React.MouseEvent) => ({
    newTab: e.ctrlKey || e.metaKey,
    sidePanel: e.shiftKey,
  });

  const activeSpace = bootstrap.activeSpace;
  const darkActive = isDarkTheme(theme);
  const pinnedTags = bootstrap.tags.filter((tg) => tg.pinned);
  const creatableTypes = bootstrap.objectTypes.filter((t) => t.slug !== "daily_note");
  const filteredNewTypes = creatableTypes.filter((ot) => {
    const q = newMenuQuery.trim().toLowerCase();
    if (!q) return true;
    return (
      ot.name.toLowerCase().includes(q) ||
      ot.pluralName.toLowerCase().includes(q) ||
      typeName(ot).toLowerCase().includes(q) ||
      typePlural(ot).toLowerCase().includes(q) ||
      ot.slug.toLowerCase().includes(q)
    );
  });

  const isUrlInNewQuery = looksLikeUrl(newMenuQuery);

  const handleSelectNewType = (ot: ObjectType) => {
    setNewMenuOpen(false);
    if (ot.slug === "weblink") {
      onOpenAddWeblink();
    } else {
      onQuickCreateType(ot);
    }
  };

  const activeMenuType = typeMenu
    ? bootstrap.objectTypes.find((t) => t.id === typeMenu.typeId) || null
    : null;
  const activeMenuTemplates = activeMenuType
    ? (bootstrap.templates || []).filter((tpl) => tpl.typeId === activeMenuType.id)
    : [];
  const filteredNewTemplates = newMenuQuery.trim()
    ? (bootstrap.templates || [])
        .filter((tpl) => {
          const ot = bootstrap.objectTypes.find((x) => x.id === tpl.typeId);
          if (ot?.slug === "daily_note") return false;
          const q = newMenuQuery.trim().toLowerCase();
          return (
            tpl.name.toLowerCase().includes(q) ||
            tpl.description.toLowerCase().includes(q) ||
            (ot ? typeName(ot).toLowerCase().includes(q) : false)
          );
        })
        .slice(0, 5)
    : [];

  return (
    <aside className="left-sidebar" style={width ? { width } : undefined}>
      {/* Compact Capacities Space Switcher ([icon] My Studio ↕) */}
      <div className="space-switcher-wrap">
        <button
          className="space-switcher-btn"
          onClick={() => {
            setSpaceMenuOpen((v) => !v);
            setNewMenuOpen(false);
            setTypeMenu(null);
          }}
        >
          <StudioIcon name={activeSpace.icon} size={15} color="var(--text-primary)" rawColor />
          <span className="space-name">{activeSpace.name}</span>
          <ChevronsUpDown size={13} style={{ color: "var(--text-muted)", flexShrink: 0 }} />
        </button>

        {spaceMenuOpen && (
          <>
            <div className="popover-backdrop" onClick={() => setSpaceMenuOpen(false)} />
            <div className="floating-popover" style={{ top: 38, left: 8, minWidth: 224 }}>
              <div className="popover-heading">{t("sidebar.changeSpace")}</div>
              {bootstrap.spaces.map((sp) => {
                const active = sp.id === activeSpace.id;
                return (
                  <button
                    key={sp.id}
                    className={`popover-item ${active ? "active" : ""}`}
                    onClick={() => {
                      setSpaceMenuOpen(false);
                      if (!active) onSwitchSpace(sp.id);
                    }}
                  >
                    <StudioIcon
                      name={sp.icon}
                      size={14}
                      color={active ? "var(--text-primary)" : "var(--text-muted)"}
                      rawColor
                    />
                    <span className="nav-item-label" style={{ fontWeight: active ? 600 : 450 }}>
                      {sp.name}
                    </span>
                    {active && <Check size={13} />}
                  </button>
                );
              })}
              <div className="popover-sep" />
              <button
                className="popover-item"
                onClick={() => {
                  setSpaceMenuOpen(false);
                  onOpenNewSpace();
                }}
              >
                <Plus size={14} />
                <span>{t("sidebar.createSpace")}</span>
              </button>
              <button
                className="popover-item"
                onClick={() => {
                  setSpaceMenuOpen(false);
                  onOpenSettings("space");
                }}
              >
                <Settings size={14} />
                <span>{t("sidebar.spaceSettings")}</span>
              </button>
            </div>
          </>
        )}
      </div>

      {/* Authentic Capacities Quick Access Row (+ New pill | Search square) */}
      <div className="sidebar-quick-actions">
        <button
          className={`sidebar-new-pill ${newMenuOpen ? "open" : ""}`}
          onClick={() => {
            setNewMenuOpen((v) => !v);
            setSpaceMenuOpen(false);
            setTypeMenu(null);
          }}
          title={t("sidebar.newTooltip")}
        >
          <Plus size={15} style={{ color: "var(--text-muted)" }} />
          <span>{t("sidebar.new")}</span>
        </button>
        <button
          className="sidebar-search-sq"
          onClick={onOpenCommandPalette}
          title={t("sidebar.searchTooltip")}
        >
          <Search size={15} />
        </button>

        {/* Capacities + New Popover */}
        {newMenuOpen && (
          <>
            <div className="popover-backdrop" onClick={() => setNewMenuOpen(false)} />
            <div
              className="floating-popover"
              style={{ top: 38, left: 8, right: 8, minWidth: 234 }}
              onKeyDown={(e) => {
                if (e.nativeEvent.isComposing) return;
                if (e.key === "Escape") {
                  e.preventDefault();
                  setNewMenuOpen(false);
                } else if (e.key === "ArrowDown" && filteredNewTypes.length > 0) {
                  e.preventDefault();
                  setNewMenuIdx((i) => (i + 1) % filteredNewTypes.length);
                } else if (e.key === "ArrowUp" && filteredNewTypes.length > 0) {
                  e.preventDefault();
                  setNewMenuIdx((i) => (i - 1 + filteredNewTypes.length) % filteredNewTypes.length);
                } else if (e.key === "Enter") {
                  e.preventDefault();
                  if (isUrlInNewQuery) {
                    const url = newMenuQuery.trim();
                    setNewMenuOpen(false);
                    onOpenAddWeblink(url);
                  } else if (filteredNewTypes[newMenuIdx]) {
                    handleSelectNewType(filteredNewTypes[newMenuIdx]);
                  }
                }
              }}
            >
              <div className="popover-search-box">
                <Search size={12} style={{ color: "var(--text-muted)", flexShrink: 0 }} />
                <input
                  ref={newSearchRef}
                  value={newMenuQuery}
                  onChange={(e) => {
                    setNewMenuQuery(e.target.value);
                    setNewMenuIdx(0);
                  }}
                  onPaste={(e) => {
                    const pasted = e.clipboardData.getData("text").trim();
                    if (looksLikeUrl(pasted)) {
                      e.preventDefault();
                      setNewMenuOpen(false);
                      onOpenAddWeblink(pasted);
                    }
                  }}
                  placeholder={t("sidebar.searchTypeOrPasteUrl")}
                />
              </div>

              {isUrlInNewQuery ? (
                <button
                  className="popover-item active"
                  onClick={() => {
                    const url = newMenuQuery.trim();
                    setNewMenuOpen(false);
                    onOpenAddWeblink(url);
                  }}
                >
                  <Globe size={14} />
                  <div style={{ minWidth: 0, flex: 1 }}>
                    <div style={{ fontWeight: 600 }}>{t("sidebar.addWeblink")}</div>
                    <div
                      style={{
                        fontSize: 11,
                        color: "var(--text-muted)",
                        overflow: "hidden",
                        textOverflow: "ellipsis",
                        whiteSpace: "nowrap",
                      }}
                    >
                      {newMenuQuery.trim()}
                    </div>
                  </div>
                </button>
              ) : (
                <>
                  <div className="popover-heading">{t("sidebar.createObjectHeading")}</div>
                  {filteredNewTypes.map((ot, i) => (
                    <button
                      key={ot.id}
                      className={`popover-item ${newMenuIdx === i ? "active" : ""}`}
                      onMouseEnter={() => setNewMenuIdx(i)}
                      onClick={() => handleSelectNewType(ot)}
                    >
                      <span className="type-icon-pill" style={getTypeBadgeStyle(ot.color)}>
                        <StudioIcon name={ot.icon} size={12.5} color={ot.color} />
                      </span>
                      <span className="nav-item-label" style={{ fontWeight: 480 }}>
                        {typeName(ot)}
                      </span>
                      {ot.slug === "weblink" && (
                        <span style={{ fontSize: 10.5, color: "var(--text-muted)" }}>
                          {t("sidebar.autoUrlParse")}
                        </span>
                      )}
                    </button>
                  ))}

                  {filteredNewTypes.length === 0 && filteredNewTemplates.length === 0 && (
                    <div style={{ padding: "8px 10px", fontSize: 12, color: "var(--text-muted)" }}>
                      {t("sidebar.noMatchingType")}
                    </div>
                  )}

                  {filteredNewTemplates.length > 0 && onCreateFromTemplate && (
                    <>
                      <div className="popover-sep" />
                      <div className="popover-heading">{t("sidebar.typeMenu.fromTemplate")}</div>
                      {filteredNewTemplates.map((tpl) => {
                        const ot = bootstrap.objectTypes.find((x) => x.id === tpl.typeId);
                        const col = tpl.coverColor || ot?.color || "#6366F1";
                        return (
                          <button
                            key={tpl.id}
                            className="popover-item"
                            onClick={() => {
                              setNewMenuOpen(false);
                              onCreateFromTemplate(tpl);
                            }}
                          >
                            <span className="type-icon-pill" style={getTypeBadgeStyle(col)}>
                              <StudioIcon name={tpl.icon || ot?.icon || "sparkles"} size={12.5} color={col} />
                            </span>
                            <span className="nav-item-label" style={{ fontWeight: 480 }}>
                              {tpl.name}
                            </span>
                          </button>
                        );
                      })}
                    </>
                  )}

                  <div className="popover-sep" />
                  <button
                    className="popover-item"
                    onClick={() => {
                      setNewMenuOpen(false);
                      onOpenTypeStudio();
                    }}
                  >
                    <Plus size={14} style={{ color: "var(--text-muted)" }} />
                    <span>{t("sidebar.newObjectType")}</span>
                  </button>
                  <div className="popover-footer">
                    <span>{t("common.popoverNav")}</span>
                    <span>{t("common.popoverEsc")}</span>
                    <span>{t("common.popoverSelect")}</span>
                  </div>
                </>
              )}
            </div>
          </>
        )}
      </div>

      {/* Scrollable Navigation */}
      <div ref={sidebarScrollRef} className="sidebar-scroll">
        {/* Core Capacities Navigation (Home, Calendar, Tasks, Graph, Queries, Tags) */}
        <div className="sidebar-section">
          <button
            className={`nav-item ${currentRoute.kind === "home" ? "active" : ""}`}
            onClick={(e) => onNavigate({ kind: "home" }, clickOpts(e))}
            title={t("sidebar.homeTooltip")}
          >
            <Home size={15} style={{ color: "var(--text-muted)" }} />
            <span className="nav-item-label">{t("sidebar.home")}</span>
          </button>
          <button
            className={`nav-item ${currentRoute.kind === "calendar" ? "active" : ""}`}
            onClick={(e) => onNavigate({ kind: "calendar", view: "day" }, clickOpts(e))}
            onDoubleClick={onJumpToday}
            title={t("sidebar.calendarTooltip")}
          >
            <Calendar size={15} style={{ color: "var(--text-muted)" }} />
            <span className="nav-item-label">{t("sidebar.calendar")}</span>
          </button>
          <button
            className={`nav-item ${currentRoute.kind === "tasks" ? "active" : ""}`}
            onClick={(e) => onNavigate({ kind: "tasks" }, clickOpts(e))}
          >
            <CheckCircle2 size={15} style={{ color: "var(--text-muted)" }} />
            <span className="nav-item-label">{t("sidebar.tasks")}</span>
          </button>
          <button
            className={`nav-item ${currentRoute.kind === "graph" ? "active" : ""}`}
            onClick={(e) => onNavigate({ kind: "graph" }, clickOpts(e))}
          >
            <Network size={15} style={{ color: "var(--text-muted)" }} />
            <span className="nav-item-label">{t("sidebar.graph")}</span>
          </button>
          <button
            className={`nav-item ${currentRoute.kind === "queries" ? "active" : ""}`}
            onClick={(e) => onNavigate({ kind: "queries" }, clickOpts(e))}
          >
            <Filter size={15} style={{ color: "var(--text-muted)" }} />
            <span className="nav-item-label">{t("sidebar.queries")}</span>
            {bootstrap.savedQueries.length > 0 && (
              <span className="nav-item-count">{bootstrap.savedQueries.length}</span>
            )}
          </button>
          <div className="nav-row-wrap">
            <button
              className={`nav-item ${currentRoute.kind === "tags" ? "active" : ""}`}
              onClick={(e) => onNavigate({ kind: "tags" }, clickOpts(e))}
              title={t("sidebar.tagsTooltip")}
            >
              <Hash size={15} style={{ color: "var(--text-muted)" }} />
              <span className="nav-item-label">{t("sidebar.tags")}</span>
              {bootstrap.tags.length > 0 && (
                <span className="nav-item-count hide-on-hover">{bootstrap.tags.length}</span>
              )}
            </button>
            <div className="nav-row-actions">
              <button
                type="button"
                className="nav-item-quick-btn primary"
                title={t("sidebar.createTagTooltip")}
                onClick={(e) => {
                  e.stopPropagation();
                  onCreateTag();
                }}
              >
                <Plus size={13} />
              </button>
            </div>
          </div>
        </div>

        {/* Pinned Section (Pinned Objects & Pinned Tags) */}
        {(bootstrap.pinnedObjects.length > 0 || pinnedTags.length > 0) && (
          <div className="sidebar-section">
            <div className="sidebar-section-header">
              <button className="sidebar-section-toggle" onClick={() => toggleSection("pinned")}>
                <Pin size={12} />
                <span>{t("sidebar.pinned")}</span>
              </button>
            </div>
            {!collapsedSections.pinned && (
              <>
                {bootstrap.pinnedObjects.map((obj) => (
                  <button
                    key={obj.id}
                    className={`nav-item ${
                      currentRoute.kind === "object" && currentRoute.objectId === obj.id ? "active" : ""
                    }`}
                    onClick={(e) => onNavigate({ kind: "object", objectId: obj.id }, clickOpts(e))}
                    title={t("sidebar.pinnedItemTooltip", { title: obj.title })}
                  >
                    <span className="type-icon-pill" style={getTypeBadgeStyle(obj.typeColor)}>
                      <StudioIcon name={obj.icon || obj.typeIcon} size={12} color={obj.typeColor} />
                    </span>
                    <span className="nav-item-label">{obj.title}</span>
                  </button>
                ))}
                {pinnedTags.map((tag) => (
                  <div key={`ptag_${tag.id}`} className="nav-row-wrap">
                    <button
                      className={`nav-item ${
                        currentRoute.kind === "tag" && currentRoute.tagId === tag.id ? "active" : ""
                      }`}
                      onClick={(e) => onNavigate({ kind: "tag", tagId: tag.id }, clickOpts(e))}
                      title={t("sidebar.pinnedTagTooltip", { name: tag.name })}
                    >
                      <span className="type-icon-pill" style={getTagBadgeStyle(tag.color)}>
                        <Hash size={11.5} />
                      </span>
                      <span className="nav-item-label">{tag.name}</span>
                      <span className="nav-item-count hide-on-hover">{tag.objectCount}</span>
                    </button>
                    <div className="nav-row-actions">
                      <button
                        type="button"
                        className="nav-item-quick-btn"
                        title={t("sidebar.unpinTagTooltip")}
                        onClick={(e) => {
                          e.stopPropagation();
                          onTogglePinTag(tag);
                        }}
                      >
                        <PinOff size={12} />
                      </button>
                    </div>
                  </div>
                ))}
              </>
            )}
          </div>
        )}

        {/* Object Types Section (High-Contrast Badges + Hover ... & +) */}
        <div className="sidebar-section">
          <div className="sidebar-section-header">
            <button className="sidebar-section-toggle" onClick={() => toggleSection("types")}>
              <LayoutGrid size={12} />
              <span>{t("sidebar.objectTypes")}</span>
            </button>
            <button
              className="sidebar-section-action"
              onClick={() => onOpenTypeStudio()}
              title={t("sidebar.createCustomTypeTooltip")}
            >
              <Plus size={13} />
            </button>
          </div>
          {!collapsedSections.types && (
            <div
              ref={typeListRef}
              className={`sidebar-type-list ${typeDrag ? "is-dragging" : ""}`}
            >
              {bootstrap.objectTypes.map((ot, idx) => {
                const isDaily = ot.slug === "daily_note";
                const isMenuOpen = typeMenu?.typeId === ot.id;
                const isDraggingThis = typeDrag?.typeId === ot.id;
                const localizedPlural = typePlural(ot);
                const localizedSingular = typeName(ot);
                const canReorder = Boolean(
                  onReorderObjectTypes && bootstrap.objectTypes.length > 1,
                );
                return (
                  <div
                    key={ot.id}
                    data-type-id={ot.id}
                    className={`nav-row-wrap sidebar-type-row ${isMenuOpen ? "menu-open" : ""} ${
                      isDraggingThis ? "is-dragging-source" : ""
                    }`}
                  >
                    <button
                      type="button"
                      className={`nav-item ${
                        currentRoute.kind === "object_type" && currentRoute.typeId === ot.id
                          ? "active"
                          : ""
                      }`}
                      onPointerDown={
                        canReorder ? (e) => startTypePointerInteraction(ot, e) : undefined
                      }
                      onKeyDown={
                        canReorder
                          ? (e) => {
                              if (e.altKey && !e.ctrlKey && !e.metaKey && !e.shiftKey) {
                                if (e.key === "ArrowUp" && idx > 0) {
                                  e.preventDefault();
                                  const next = reorderObjectTypesById(
                                    bootstrap.objectTypes,
                                    ot.id,
                                    idx - 1,
                                  );
                                  if (next !== bootstrap.objectTypes) {
                                    onReorderObjectTypes?.(next.map((item) => item.id));
                                  }
                                } else if (
                                  e.key === "ArrowDown" &&
                                  idx < bootstrap.objectTypes.length - 1
                                ) {
                                  e.preventDefault();
                                  const next = reorderObjectTypesById(
                                    bootstrap.objectTypes,
                                    ot.id,
                                    idx + 2,
                                  );
                                  if (next !== bootstrap.objectTypes) {
                                    onReorderObjectTypes?.(next.map((item) => item.id));
                                  }
                                }
                              }
                            }
                          : undefined
                      }
                      onClick={(e) => {
                        if (performance.now() < suppressClickUntilRef.current) {
                          e.preventDefault();
                          return;
                        }
                        onNavigate({ kind: "object_type", typeId: ot.id }, clickOpts(e));
                      }}
                    >
                      <span className="type-icon-pill" style={getTypeBadgeStyle(ot.color)}>
                        <StudioIcon name={ot.icon} size={12.5} color={ot.color} />
                      </span>
                      <span className="nav-item-label">{localizedPlural}</span>
                      <span className="nav-item-count hide-on-hover">{ot.objectCount}</span>
                    </button>
                    <div className="nav-row-actions">
                      <button
                        type="button"
                        className={`nav-item-quick-btn ${isMenuOpen ? "active" : ""}`}
                        title={t("sidebar.typeMenuTooltip", { name: localizedPlural })}
                        onClick={(e) => {
                          e.stopPropagation();
                          setSpaceMenuOpen(false);
                          setNewMenuOpen(false);
                          if (isMenuOpen) {
                            setTypeMenu(null);
                            return;
                          }
                          const rect = e.currentTarget.getBoundingClientRect();
                          setTypeMenu({
                            typeId: ot.id,
                            top: Math.min(rect.bottom + 4, window.innerHeight - 170),
                            left: Math.min(rect.left - 8, window.innerWidth - 230),
                          });
                        }}
                      >
                        <MoreHorizontal size={13} />
                      </button>
                      <button
                        type="button"
                        className="nav-item-quick-btn primary"
                        title={
                          isDaily
                            ? t("sidebar.openTodayDailyNote")
                            : ot.slug === "weblink"
                              ? t("sidebar.openAddWeblinkDialog")
                              : t("sidebar.createNewType", { name: localizedSingular })
                        }
                        onClick={(e) => {
                          e.stopPropagation();
                          if (isDaily) onJumpToday();
                          else if (ot.slug === "weblink") onOpenAddWeblink();
                          else onQuickCreateType(ot);
                        }}
                      >
                        <Plus size={13} />
                      </button>
                    </div>
                  </div>
                );
              })}
            </div>
          )}
        </div>

        {/* Collections */}
        <div className="sidebar-section">
          <div className="sidebar-section-header">
            <button className="sidebar-section-toggle" onClick={() => toggleSection("collections")}>
              <Layers size={12} />
              <span>{t("sidebar.collections")}</span>
            </button>
            <button
              className="sidebar-section-action"
              onClick={onCreateCollection}
              title={t("sidebar.createCollectionTooltip")}
            >
              <Plus size={13} />
            </button>
          </div>
          {!collapsedSections.collections &&
            bootstrap.collections.map((col) => (
              <button
                key={col.id}
                className={`nav-item ${
                  currentRoute.kind === "collection" && currentRoute.collectionId === col.id
                    ? "active"
                    : ""
                }`}
                onClick={(e) => onNavigate({ kind: "collection", collectionId: col.id }, clickOpts(e))}
              >
                <span className="type-icon-pill" style={getTypeBadgeStyle(col.color)}>
                  <StudioIcon name={col.icon} size={12} color={col.color} />
                </span>
                <span className="nav-item-label">{col.name}</span>
                <span className="nav-item-count">{col.objectCount}</span>
              </button>
            ))}
        </div>

        {/* Trash */}
        <div className="sidebar-section" style={{ marginBottom: 2 }}>
          <button
            className={`nav-item ${currentRoute.kind === "trash" ? "active" : ""}`}
            onClick={(e) => onNavigate({ kind: "trash" }, clickOpts(e))}
          >
            <Trash2 size={14} style={{ color: "var(--text-muted)" }} />
            <span className="nav-item-label">{t("sidebar.trash")}</span>
            {bootstrap.trashCount > 0 && (
              <span className="nav-item-count">{bootstrap.trashCount}</span>
            )}
          </button>
        </div>
      </div>

      {/* Fixed-position Object Type ... Popover (never clipped by sidebar scroll!) */}
      {typeMenu && activeMenuType && (
        <>
          <div className="popover-backdrop" onClick={() => setTypeMenu(null)} />
          <div
            className="floating-popover"
            style={{
              position: "fixed",
              top: typeMenu.top,
              left: typeMenu.left,
              minWidth: 214,
              zIndex: 90,
            }}
          >
            <div className="popover-heading">{typePlural(activeMenuType)}</div>
            <button
              className="popover-item"
              onClick={() => {
                const target = activeMenuType;
                setTypeMenu(null);
                if (target.slug === "daily_note") onJumpToday();
                else if (target.slug === "weblink") onOpenAddWeblink();
                else onQuickCreateType(target);
              }}
            >
              <Plus size={14} />
              <span>
                {activeMenuType.slug === "daily_note"
                  ? t("sidebar.openTodayDailyNote")
                  : activeMenuType.slug === "weblink"
                    ? t("sidebar.addWeblinkEllipsis")
                    : t("sidebar.newItem", { name: typeName(activeMenuType) })}
              </span>
            </button>
            {activeMenuType.defaultTemplateId &&
              onQuickCreateBlankType &&
              activeMenuType.slug !== "daily_note" &&
              activeMenuType.slug !== "weblink" &&
              activeMenuType.slug !== "file" && (
                <button
                  className="popover-item"
                  onClick={() => {
                    const target = activeMenuType;
                    setTypeMenu(null);
                    onQuickCreateBlankType(target);
                  }}
                >
                  <Plus size={14} style={{ color: "var(--text-muted)" }} />
                  <span>{t("sidebar.typeMenu.newBlank", { name: typeName(activeMenuType) })}</span>
                </button>
              )}
            {activeMenuTemplates.length > 0 && (
              <>
                <div className="popover-sep" />
                <div className="popover-heading">{t("sidebar.typeMenu.fromTemplate")}</div>
                {activeMenuTemplates.map((tpl) => {
                  const col = tpl.coverColor || activeMenuType.color;
                  return (
                    <div key={tpl.id} style={{ display: "flex", alignItems: "center", gap: 2 }}>
                      <button
                        className="popover-item"
                        style={{ flex: 1, minWidth: 0 }}
                        onClick={() => {
                          setTypeMenu(null);
                          if (activeMenuType.slug === "daily_note") {
                            onOpenTemplateEditor?.(tpl.id);
                          } else {
                            onCreateFromTemplate?.(tpl);
                          }
                        }}
                      >
                        <StudioIcon name={tpl.icon || activeMenuType.icon} size={13} color={col} />
                        <span
                          style={{
                            flex: 1,
                            overflow: "hidden",
                            textOverflow: "ellipsis",
                            whiteSpace: "nowrap",
                          }}
                        >
                          {tpl.name}
                        </span>
                        {activeMenuType.defaultTemplateId === tpl.id && (
                          <span style={{ fontSize: 10.5, color: "var(--warning)" }}>★</span>
                        )}
                      </button>
                      {onOpenTemplateEditor && (
                        <button
                          type="button"
                          className="icon-btn"
                          style={{ width: 22, height: 22 }}
                          title={t("db.editTemplateTooltip")}
                          onClick={(e) => {
                            e.stopPropagation();
                            setTypeMenu(null);
                            onOpenTemplateEditor(tpl.id);
                          }}
                        >
                          <Sparkles size={11.5} />
                        </button>
                      )}
                    </div>
                  );
                })}
              </>
            )}
            {onCreateTemplateForType && activeMenuType.slug !== "weblink" && (
              <button
                className="popover-item"
                onClick={() => {
                  const target = activeMenuType;
                  setTypeMenu(null);
                  onCreateTemplateForType(target);
                }}
              >
                <Sparkles size={13.5} style={{ color: "var(--accent)" }} />
                <span>{t("sidebar.typeMenu.newTemplate")}</span>
              </button>
            )}
            <div className="popover-sep" />
            <button
              className="popover-item"
              onClick={() => {
                const id = activeMenuType.id;
                setTypeMenu(null);
                onOpenTypeStudio(id);
              }}
            >
              <Settings2 size={14} />
              <span>{t("sidebar.objectTypeSettings")}</span>
            </button>
            <div className="popover-sep" />
            <button
              className="popover-item"
              onClick={() => {
                setTypeMenu(null);
                onCreateCollection();
              }}
            >
              <FolderPlus size={14} />
              <span>{t("sidebar.newCollection")}</span>
            </button>
          </div>
        </>
      )}

      {/* Capacities Bottom Bar (Settings, Theme, Focus Mode, Shortcuts, Local Vault Badge) */}
      <div className="sidebar-footer">
        <button
          className="icon-btn"
          onClick={() => onOpenSettings("appearance")}
          title={t("sidebar.settingsTooltip")}
        >
          <Settings size={15} />
        </button>
        <button
          className="icon-btn"
          onClick={onToggleTheme}
          title={darkActive ? t("sidebar.switchLightTheme") : t("sidebar.switchDarkTheme")}
        >
          {darkActive ? <Sun size={15} /> : <Moon size={15} />}
        </button>
        <button
          className={`icon-btn ${focusMode ? "active" : ""}`}
          onClick={onToggleFocusMode}
          title={t("sidebar.focusTooltip")}
        >
          <CircleDashed size={15} />
        </button>
        <button
          className="icon-btn"
          onClick={onOpenShortcuts}
          title={t("sidebar.shortcutsTooltip")}
        >
          <Keyboard size={15} />
        </button>
        {passphraseEnabled ? (
          <button
            className="vault-status-pill"
            onClick={onLockVault}
            title={t("sidebar.lockTooltip")}
          >
            <Lock size={11} />
            <span>{t("sidebar.lock")}</span>
          </button>
        ) : (
          <button
            className="vault-status-pill"
            onClick={() => onOpenSettings("backup")}
            title={t("sidebar.localVaultTooltip")}
          >
            <span className="local-dot" />
            <span>{t("sidebar.local")}</span>
          </button>
        )}
      </div>

      {/* Portal Overlay for Sidebar Object Type Drag-and-Drop (never clipped by sidebar scroll!) */}
      {typeDrag &&
        createPortal(
          <>
            {!typeDrag.isNoOp && !typeDrag.isOutsideBounds && typeDrag.isIndicatorVisible && (
              <div
                className="sidebar-drop-indicator"
                style={{
                  top: typeDrag.indicatorY,
                  left: typeDrag.indicatorLeft,
                  width: typeDrag.indicatorWidth,
                }}
              />
            )}
            <div
              className={`sidebar-drag-ghost ${typeDrag.isOutsideBounds ? "is-outside" : ""}`}
              style={{
                left: Math.max(8, Math.min(window.innerWidth - 232, typeDrag.pointerX + 12)),
                top: Math.max(8, Math.min(window.innerHeight - 38, typeDrag.pointerY - 15)),
              }}
            >
              <span className="type-icon-pill" style={getTypeBadgeStyle(typeDrag.color)}>
                <StudioIcon name={typeDrag.icon} size={12.5} color={typeDrag.color} />
              </span>
              <span className="sidebar-drag-ghost-label">{typeDrag.label}</span>
            </div>
          </>,
          document.body,
        )}
    </aside>
  );
});
