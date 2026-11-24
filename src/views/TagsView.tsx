import React, { useEffect, useMemo, useRef, useState } from "react";
import {
  ArrowUpDown,
  Check,
  GitMerge,
  Hash,
  LayoutGrid,
  MoreHorizontal,
  Palette,
  Pencil,
  Pin,
  PinOff,
  Plus,
  Search,
  Table2,
  Tags as TagsIcon,
  Trash2,
  X,
} from "lucide-react";
import { useI18n } from "../i18n";
import type { SpaceBootstrap, Tag } from "../types/models";
import { formatShortDate } from "../utils/dates";
import {
  CAPACITIES_PALETTE,
  getTagBadgeStyle,
  resolveColorKey,
  type CapacitiesColorKey,
} from "../utils/palette";

type TagFilterTab = "all" | "pinned" | "used" | "unused";
type TagSortField = "count" | "name" | "created";
type TagLayoutMode = "grid" | "table" | "compact";

const VIEW_MODE_STORAGE_KEY = "gapacities_tags_view_mode";

function loadTagsViewMode(): TagLayoutMode {
  try {
    const raw = localStorage.getItem(VIEW_MODE_STORAGE_KEY);
    if (raw === "grid" || raw === "table" || raw === "compact") return raw;
  } catch {
    // ignore storage errors
  }
  return "grid";
}

interface TagsViewProps {
  bootstrap: SpaceBootstrap;
  onOpenTag: (tagId: string, opts?: { newTab?: boolean }) => void;
  onCreateTag: (initialName?: string) => void;
  onEditTag: (tag: Tag) => void;
  onMergeTag: (tag: Tag) => void;
  onDeleteTag: (tag: Tag) => void;
  onTogglePinTag: (tag: Tag) => void;
}

export const TagsView: React.FC<TagsViewProps> = ({
  bootstrap,
  onOpenTag,
  onCreateTag,
  onEditTag,
  onMergeTag,
  onDeleteTag,
  onTogglePinTag,
}) => {
  const { lang, t, colorLabel } = useI18n();
  const [search, setSearch] = useState("");
  const [filterTab, setFilterTab] = useState<TagFilterTab>("all");
  const [colorFilter, setColorFilter] = useState<CapacitiesColorKey | null>(null);
  const [sortBy, setSortBy] = useState<TagSortField>("count");
  const [sortDir, setSortDir] = useState<"asc" | "desc">("desc");
  const [pinnedFirst, setPinnedFirst] = useState(true);
  const [layout, setLayout] = useState<TagLayoutMode>(() => loadTagsViewMode());
  const [openToolbarMenu, setOpenToolbarMenu] = useState<null | "color" | "sort">(null);
  const [rowMenu, setRowMenu] = useState<{ tagId: string; top: number; left: number } | null>(null);
  const searchInputRef = useRef<HTMLInputElement | null>(null);

  useEffect(() => {
    try {
      localStorage.setItem(VIEW_MODE_STORAGE_KEY, layout);
    } catch {
      // ignore storage errors
    }
  }, [layout]);

  useEffect(() => {
    if (!openToolbarMenu && !rowMenu) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setOpenToolbarMenu(null);
        setRowMenu(null);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [openToolbarMenu, rowMenu]);

  // Quick `/` shortcut to focus tag search when not typing in an input
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "/" || e.ctrlKey || e.metaKey || e.altKey) return;
      const target = e.target as HTMLElement | null;
      if (
        target &&
        (target.tagName === "INPUT" ||
          target.tagName === "TEXTAREA" ||
          target.tagName === "SELECT" ||
          target.isContentEditable)
      ) {
        return;
      }
      e.preventDefault();
      searchInputRef.current?.focus();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  const counts = useMemo(() => {
    let pinned = 0;
    let used = 0;
    let unused = 0;
    for (const tg of bootstrap.tags) {
      if (tg.pinned) pinned += 1;
      if (tg.objectCount > 0) used += 1;
      else unused += 1;
    }
    return { total: bootstrap.tags.length, pinned, used, unused };
  }, [bootstrap.tags]);

  const usedColorOptions = useMemo(() => {
    const map = new Map<CapacitiesColorKey, number>();
    for (const tg of bootstrap.tags) {
      const k = resolveColorKey(tg.color);
      map.set(k, (map.get(k) ?? 0) + 1);
    }
    return CAPACITIES_PALETTE.filter((opt) => map.has(opt.key)).map((opt) => ({
      ...opt,
      count: map.get(opt.key) ?? 0,
    }));
  }, [bootstrap.tags]);

  const filteredAndSorted = useMemo(() => {
    const q = search.trim().replace(/^#/, "").toLowerCase();
    const list = bootstrap.tags.filter((tg) => {
      if (filterTab === "pinned" && !tg.pinned) return false;
      if (filterTab === "used" && tg.objectCount === 0) return false;
      if (filterTab === "unused" && tg.objectCount > 0) return false;
      if (colorFilter && resolveColorKey(tg.color) !== colorFilter) return false;
      if (q) {
        return (
          tg.name.toLowerCase().includes(q) ||
          tg.description.toLowerCase().includes(q)
        );
      }
      return true;
    });

    const locale = lang === "ja" ? "ja" : "en";
    return [...list].sort((a, b) => {
      if (pinnedFirst && a.pinned !== b.pinned) {
        return a.pinned ? -1 : 1;
      }
      let cmp = 0;
      if (sortBy === "count") {
        cmp = a.objectCount - b.objectCount;
      } else if (sortBy === "name") {
        cmp = a.name.localeCompare(b.name, locale);
      } else {
        cmp = a.createdAt.localeCompare(b.createdAt);
      }
      if (cmp === 0) {
        cmp = a.name.localeCompare(b.name, locale);
        return cmp;
      }
      return sortDir === "asc" ? cmp : -cmp;
    });
  }, [bootstrap.tags, search, filterTab, colorFilter, sortBy, sortDir, pinnedFirst, lang]);

  const activeRowMenuTag = rowMenu
    ? bootstrap.tags.find((tg) => tg.id === rowMenu.tagId) ?? null
    : null;

  const canMerge = bootstrap.tags.length >= 2;
  const trimmedSearch = search.trim().replace(/^#/, "");
  const exactSearchMatch =
    Boolean(trimmedSearch) &&
    bootstrap.tags.some((tg) => tg.name.toLowerCase() === trimmedSearch.toLowerCase());

  const openTagRowMenu = (e: React.MouseEvent, tagId: string) => {
    e.stopPropagation();
    setOpenToolbarMenu(null);
    if (rowMenu?.tagId === tagId) {
      setRowMenu(null);
      return;
    }
    const rect = e.currentTarget.getBoundingClientRect();
    setRowMenu({
      tagId,
      top: Math.min(rect.bottom + 4, window.innerHeight - 210),
      left: Math.max(12, Math.min(rect.right - 196, window.innerWidth - 216)),
    });
  };

  const handleSortHeaderClick = (field: TagSortField) => {
    if (sortBy === field) {
      setSortDir((d) => (d === "asc" ? "desc" : "asc"));
    } else {
      setSortBy(field);
      setSortDir(field === "name" ? "asc" : "desc");
    }
  };

  const showSplitSections =
    layout === "grid" &&
    filterTab === "all" &&
    pinnedFirst &&
    !trimmedSearch &&
    !colorFilter &&
    filteredAndSorted.some((tg) => tg.pinned) &&
    filteredAndSorted.some((tg) => !tg.pinned);

  const pinnedItems = showSplitSections
    ? filteredAndSorted.filter((tg) => tg.pinned)
    : [];
  const otherItems = showSplitSections
    ? filteredAndSorted.filter((tg) => !tg.pinned)
    : filteredAndSorted;

  const renderGridCard = (tag: Tag) => {
    const isMenuOpen = rowMenu?.tagId === tag.id;
    return (
      <div
        key={tag.id}
        className={`tag-hub-card ${isMenuOpen ? "menu-open" : ""}`}
        onClick={(e) => onOpenTag(tag.id, { newTab: e.ctrlKey || e.metaKey })}
      >
        <div className="tag-hub-card-top">
          <span className="tag-chip tag-hub-card-chip" style={getTagBadgeStyle(tag.color)}>
            <Hash size={12} />
            <span className="tag-hub-chip-text">{tag.name}</span>
          </span>
          <div className="tag-hub-card-actions">
            <button
              type="button"
              className={`icon-btn tag-pin-btn ${tag.pinned ? "pinned" : ""}`}
              style={{ width: 25, height: 25 }}
              title={tag.pinned ? t("tags.action.unpin") : t("tags.action.pin")}
              onClick={(e) => {
                e.stopPropagation();
                onTogglePinTag(tag);
              }}
            >
              <Pin size={12.5} fill={tag.pinned ? "currentColor" : "none"} />
            </button>
            <button
              type="button"
              className={`icon-btn ${isMenuOpen ? "active" : ""}`}
              style={{ width: 25, height: 25 }}
              title={t("tags.col.actions")}
              onClick={(e) => openTagRowMenu(e, tag.id)}
            >
              <MoreHorizontal size={13.5} />
            </button>
          </div>
        </div>

        <div className={`tag-hub-card-desc ${tag.description ? "" : "empty"}`}>
          {tag.description || t("tags.noDescription")}
        </div>

        <div className="tag-hub-card-footer">
          <span className={`tag-count-pill ${tag.objectCount === 0 ? "unused" : ""}`}>
            {t("tags.objectCount", { count: tag.objectCount })}
          </span>
          {tag.createdAt && (
            <span className="tag-created-meta">{formatShortDate(tag.createdAt, lang)}</span>
          )}
        </div>
      </div>
    );
  };

  return (
    <div style={{ display: "flex", flexDirection: "column", height: "100%", overflow: "hidden" }}>
      {/* ==================== ROW 1: HEADER ==================== */}
      <div className="db-header-row">
        <div style={{ display: "flex", alignItems: "center", gap: 10, minWidth: 0 }}>
          <span
            className="type-icon-pill"
            style={{ width: 30, height: 30, borderRadius: 8, ...getTagBadgeStyle("#4F46E5") }}
          >
            <Hash size={16} />
          </span>
          <div style={{ minWidth: 0 }}>
            <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
              <h1
                style={{
                  margin: 0,
                  fontSize: 20,
                  fontWeight: 700,
                  fontFamily: "var(--font-display)",
                  letterSpacing: "-0.02em",
                }}
              >
                {t("tags.title")}
              </h1>
              <span className="db-ctrl-count">{counts.total}</span>
            </div>
          </div>
        </div>

        <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
          <div className="search-input-wrap" style={{ height: 32, width: 260, maxWidth: "42vw" }}>
            <Search size={13.5} style={{ color: "var(--text-muted)", flexShrink: 0 }} />
            <input
              ref={searchInputRef}
              type="text"
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              placeholder={t("tags.searchPlaceholder")}
            />
            {search ? (
              <button
                type="button"
                className="icon-btn"
                style={{ width: 18, height: 18 }}
                onClick={() => setSearch("")}
                title={t("common.clear")}
              >
                <X size={11.5} />
              </button>
            ) : (
              <span className="kbd" style={{ fontSize: 10, padding: "0 4px" }}>/</span>
            )}
          </div>

          <button
            type="button"
            className="btn btn-primary"
            style={{ height: 32, padding: "0 12px", borderRadius: 10 }}
            onClick={() => onCreateTag()}
          >
            <Plus size={14} />
            <span>{t("tags.newBtn")}</span>
          </button>
        </div>
      </div>

      {/* ==================== ROW 2: FILTER TABS & CONTROLS ==================== */}
      <div className="db-views-bar" style={{ borderBottom: "1px solid var(--border-subtle)" }}>
        <div className="db-views-left">
          {(
            [
              ["all", t("tags.filter.all"), counts.total],
              ["pinned", t("tags.filter.pinned"), counts.pinned],
              ["used", t("tags.filter.used"), counts.used],
              ["unused", t("tags.filter.unused"), counts.unused],
            ] as [TagFilterTab, string, number][]
          ).map(([id, label, count]) => (
            <button
              key={id}
              type="button"
              className={`db-view-pill ${filterTab === id ? "active" : ""}`}
              onClick={() => setFilterTab(id)}
            >
              {id === "pinned" && <Pin size={12.5} />}
              <span>{label}</span>
              <span className="nav-item-count" style={{ fontSize: 11 }}>{count}</span>
            </button>
          ))}
        </div>

        <div className="db-controls-right">
          {/* Color Category Filter */}
          {usedColorOptions.length > 1 && (
            <div style={{ position: "relative" }}>
              <button
                type="button"
                className={`db-view-pill ${colorFilter ? "active" : ""}`}
                style={{ height: 31, padding: "0 10px" }}
                onClick={() => setOpenToolbarMenu((cur) => (cur === "color" ? null : "color"))}
                title={t("tags.colorFilter.tooltip")}
              >
                {colorFilter ? (
                  <span
                    className="tag-pill-dot"
                    style={{
                      background:
                        CAPACITIES_PALETTE.find((c) => c.key === colorFilter)?.hex ?? "#64748B",
                    }}
                  />
                ) : (
                  <Palette size={13.5} />
                )}
                <span style={{ fontSize: 12.5 }}>
                  {colorFilter
                    ? colorLabel(
                        colorFilter,
                        CAPACITIES_PALETTE.find((c) => c.key === colorFilter)?.label ?? colorFilter,
                      )
                    : t("tags.colorFilter.all")}
                </span>
                {colorFilter && (
                  <X
                    size={12}
                    onClick={(e) => {
                      e.stopPropagation();
                      setColorFilter(null);
                      setOpenToolbarMenu(null);
                    }}
                  />
                )}
              </button>

              {openToolbarMenu === "color" && (
                <>
                  <div className="popover-backdrop" onClick={() => setOpenToolbarMenu(null)} />
                  <div className="floating-popover" style={{ top: 36, right: 0, minWidth: 204 }}>
                    <button
                      type="button"
                      className={`popover-item ${colorFilter === null ? "active" : ""}`}
                      onClick={() => {
                        setColorFilter(null);
                        setOpenToolbarMenu(null);
                      }}
                    >
                      <Palette size={13} />
                      <span style={{ flex: 1 }}>{t("tags.colorFilter.all")}</span>
                      {colorFilter === null && <Check size={13} />}
                    </button>
                    <div className="popover-sep" />
                    {usedColorOptions.map((opt) => (
                      <button
                        key={opt.key}
                        type="button"
                        className={`popover-item ${colorFilter === opt.key ? "active" : ""}`}
                        onClick={() => {
                          setColorFilter(opt.key);
                          setOpenToolbarMenu(null);
                        }}
                      >
                        <span className="tag-pill-dot" style={{ background: opt.hex }} />
                        <span style={{ flex: 1 }}>{colorLabel(opt.key, opt.label)}</span>
                        <span className="nav-item-count">{opt.count}</span>
                        {colorFilter === opt.key && <Check size={13} />}
                      </button>
                    ))}
                  </div>
                </>
              )}
            </div>
          )}

          {/* Grouped Controls: Count + Sort + Layout Switcher */}
          <div className="db-control-pill-group">
            <span className="db-ctrl-count" title={t("tags.objectCount", { count: filteredAndSorted.length })}>
              {filteredAndSorted.length}
            </span>

            <button
              type="button"
              className={`db-ctrl-btn ${openToolbarMenu === "sort" ? "active" : ""}`}
              onClick={() => setOpenToolbarMenu((cur) => (cur === "sort" ? null : "sort"))}
              title={t("tags.sort.tooltip")}
            >
              <ArrowUpDown size={13} />
            </button>

            <div style={{ width: 1, height: 15, background: "var(--border-subtle)", margin: "0 2px" }} />

            <button
              type="button"
              className={`db-ctrl-btn ${layout === "grid" ? "active" : ""}`}
              onClick={() => setLayout("grid")}
              title={t("tags.view.grid")}
            >
              <LayoutGrid size={13} />
            </button>
            <button
              type="button"
              className={`db-ctrl-btn ${layout === "table" ? "active" : ""}`}
              onClick={() => setLayout("table")}
              title={t("tags.view.table")}
            >
              <Table2 size={13} />
            </button>
            <button
              type="button"
              className={`db-ctrl-btn ${layout === "compact" ? "active" : ""}`}
              onClick={() => setLayout("compact")}
              title={t("tags.view.compact")}
            >
              <TagsIcon size={13} />
            </button>
          </div>

          {openToolbarMenu === "sort" && (
            <>
              <div className="popover-backdrop" onClick={() => setOpenToolbarMenu(null)} />
              <div className="floating-popover" style={{ top: 36, right: 0, minWidth: 224 }}>
                <div className="popover-heading">{t("tags.sort.tooltip")}</div>
                {(
                  [
                    ["count", t("tags.sort.count")],
                    ["name", t("tags.sort.name")],
                    ["created", t("tags.sort.created")],
                  ] as [TagSortField, string][]
                ).map(([field, label]) => {
                  const active = sortBy === field;
                  return (
                    <button
                      key={field}
                      type="button"
                      className={`popover-item ${active ? "active" : ""}`}
                      onClick={() => handleSortHeaderClick(field)}
                    >
                      <span style={{ flex: 1 }}>{label}</span>
                      {active && (
                        <span style={{ fontSize: 11, color: "var(--text-muted)" }}>
                          {sortDir === "asc" ? "↑" : "↓"}
                        </span>
                      )}
                      {active && <Check size={13} />}
                    </button>
                  );
                })}
                <div className="popover-sep" />
                <button
                  type="button"
                  className="popover-item"
                  onClick={() => setPinnedFirst((v) => !v)}
                >
                  <Pin size={13} />
                  <span style={{ flex: 1 }}>{t("tags.sort.pinnedFirst")}</span>
                  {pinnedFirst && <Check size={13} />}
                </button>
              </div>
            </>
          )}
        </div>
      </div>

      {/* ==================== MAIN SCROLLABLE TAG CATALOG ==================== */}
      <div className="tags-hub-scroll">
        {bootstrap.tags.length === 0 ? (
          <div className="empty-state" style={{ padding: "72px 24px" }}>
            <div style={{ marginBottom: 14 }}>{t("tags.empty.none")}</div>
            <button type="button" className="btn btn-primary" onClick={() => onCreateTag()}>
              <Plus size={14} />
              <span>{t("tags.newBtn")}</span>
            </button>
          </div>
        ) : filteredAndSorted.length === 0 ? (
          <div className="empty-state" style={{ padding: "64px 24px" }}>
            <div style={{ marginBottom: 14 }}>{t("tags.empty.noMatch")}</div>
            <div style={{ display: "flex", alignItems: "center", justifyContent: "center", gap: 8, flexWrap: "wrap" }}>
              {trimmedSearch && !exactSearchMatch && (
                <button
                  type="button"
                  className="btn btn-primary btn-sm"
                  onClick={() => onCreateTag(trimmedSearch)}
                >
                  <Plus size={13.5} />
                  <span>{t("tags.empty.createFromQuery", { name: trimmedSearch })}</span>
                </button>
              )}
              {(search || filterTab !== "all" || colorFilter) && (
                <button
                  type="button"
                  className="btn btn-sm"
                  onClick={() => {
                    setSearch("");
                    setFilterTab("all");
                    setColorFilter(null);
                  }}
                >
                  {t("common.clearAll")}
                </button>
              )}
            </div>
          </div>
        ) : layout === "grid" ? (
          <div className="tags-hub-content">
            {showSplitSections ? (
              <>
                <div className="tags-section-block">
                  <div className="tags-section-heading">
                    <Pin size={12.5} />
                    <span>{t("tags.section.pinned")}</span>
                    <span className="nav-item-count">{pinnedItems.length}</span>
                  </div>
                  <div className="tags-hub-grid">{pinnedItems.map(renderGridCard)}</div>
                </div>
                <div className="tags-section-block">
                  <div className="tags-section-heading">
                    <Hash size={12.5} />
                    <span>{t("tags.section.other")}</span>
                    <span className="nav-item-count">{otherItems.length}</span>
                  </div>
                  <div className="tags-hub-grid">{otherItems.map(renderGridCard)}</div>
                </div>
              </>
            ) : (
              <div className="tags-hub-grid">{filteredAndSorted.map(renderGridCard)}</div>
            )}
          </div>
        ) : layout === "table" ? (
          <div className="tags-hub-content">
            <div className="data-table-wrap">
              <table className="data-table tags-hub-table">
                <thead>
                  <tr>
                    <th style={{ cursor: "pointer" }} onClick={() => handleSortHeaderClick("name")}>
                      {t("tags.col.tag")} {sortBy === "name" ? (sortDir === "asc" ? "↑" : "↓") : ""}
                    </th>
                    <th>{t("tags.col.description")}</th>
                    <th style={{ cursor: "pointer", width: 105 }} onClick={() => handleSortHeaderClick("count")}>
                      {t("tags.col.objects")} {sortBy === "count" ? (sortDir === "asc" ? "↑" : "↓") : ""}
                    </th>
                    <th style={{ cursor: "pointer", width: 120 }} onClick={() => handleSortHeaderClick("created")}>
                      {t("tags.col.created")} {sortBy === "created" ? (sortDir === "asc" ? "↑" : "↓") : ""}
                    </th>
                    <th style={{ width: 132, textAlign: "right" }}>{t("tags.col.actions")}</th>
                  </tr>
                </thead>
                <tbody>
                  {filteredAndSorted.map((tag) => (
                    <tr
                      key={tag.id}
                      onClick={(e) => onOpenTag(tag.id, { newTab: e.ctrlKey || e.metaKey })}
                    >
                      <td>
                        <div style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                          <span className="tag-chip" style={getTagBadgeStyle(tag.color)}>
                            <Hash size={11} />
                            <span>{tag.name}</span>
                          </span>
                          {tag.pinned && (
                            <Pin size={11.5} style={{ color: "var(--text-muted)", flexShrink: 0 }} />
                          )}
                        </div>
                      </td>
                      <td style={{ color: tag.description ? "var(--text-secondary)" : "var(--text-muted)", maxWidth: 420 }}>
                        <div style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                          {tag.description || t("tags.noDescription")}
                        </div>
                      </td>
                      <td>
                        <span className={`tag-count-pill ${tag.objectCount === 0 ? "unused" : ""}`}>
                          {t("tags.objectCount", { count: tag.objectCount })}
                        </span>
                      </td>
                      <td style={{ color: "var(--text-muted)", whiteSpace: "nowrap", fontSize: 12 }}>
                        {tag.createdAt ? formatShortDate(tag.createdAt, lang) : "—"}
                      </td>
                      <td onClick={(e) => e.stopPropagation()} style={{ textAlign: "right" }}>
                        <div className="tags-table-actions">
                          <button
                            type="button"
                            className={`icon-btn tag-pin-btn ${tag.pinned ? "pinned" : ""}`}
                            style={{ width: 26, height: 26 }}
                            title={tag.pinned ? t("tags.action.unpin") : t("tags.action.pin")}
                            onClick={() => onTogglePinTag(tag)}
                          >
                            <Pin size={12.5} fill={tag.pinned ? "currentColor" : "none"} />
                          </button>
                          <button
                            type="button"
                            className="icon-btn"
                            style={{ width: 26, height: 26 }}
                            title={t("tags.action.edit")}
                            onClick={() => onEditTag(tag)}
                          >
                            <Pencil size={12.5} />
                          </button>
                          {canMerge && (
                            <button
                              type="button"
                              className="icon-btn"
                              style={{ width: 26, height: 26 }}
                              title={t("tags.action.merge")}
                              onClick={() => onMergeTag(tag)}
                            >
                              <GitMerge size={12.5} />
                            </button>
                          )}
                          <button
                            type="button"
                            className="icon-btn"
                            style={{ width: 26, height: 26 }}
                            title={t("tags.action.delete")}
                            onClick={() => onDeleteTag(tag)}
                          >
                            <Trash2 size={12.5} />
                          </button>
                        </div>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          </div>
        ) : (
          <div className="tags-hub-content">
            <div className="tags-compact-cloud">
              {filteredAndSorted.map((tag) => {
                const isMenuOpen = rowMenu?.tagId === tag.id;
                return (
                  <div
                    key={tag.id}
                    className={`tag-compact-pill ${isMenuOpen ? "menu-open" : ""}`}
                    style={getTagBadgeStyle(tag.color)}
                    title={tag.description || `#${tag.name}`}
                    onClick={(e) => onOpenTag(tag.id, { newTab: e.ctrlKey || e.metaKey })}
                  >
                    {tag.pinned && <Pin size={11} style={{ opacity: 0.85, flexShrink: 0 }} />}
                    <Hash size={11.5} style={{ opacity: 0.8, flexShrink: 0 }} />
                    <span className="tag-compact-name">{tag.name}</span>
                    <span className="tag-compact-count">{tag.objectCount}</span>
                    <button
                      type="button"
                      className="tag-compact-more"
                      title={t("tags.col.actions")}
                      onClick={(e) => openTagRowMenu(e, tag.id)}
                    >
                      <MoreHorizontal size={12} />
                    </button>
                  </div>
                );
              })}
            </div>
          </div>
        )}
      </div>

      {/* Fixed-position Row Action Popover (never clipped by scroll containers) */}
      {rowMenu && activeRowMenuTag && (
        <>
          <div className="popover-backdrop" onClick={() => setRowMenu(null)} />
          <div
            className="floating-popover"
            style={{
              position: "fixed",
              top: rowMenu.top,
              left: rowMenu.left,
              minWidth: 196,
              zIndex: 90,
            }}
          >
            <div className="popover-heading">#{activeRowMenuTag.name}</div>
            <button
              type="button"
              className="popover-item"
              onClick={() => {
                const tg = activeRowMenuTag;
                setRowMenu(null);
                onTogglePinTag(tg);
              }}
            >
              {activeRowMenuTag.pinned ? <PinOff size={13.5} /> : <Pin size={13.5} />}
              <span>{activeRowMenuTag.pinned ? t("tags.action.unpin") : t("tags.action.pin")}</span>
            </button>
            <button
              type="button"
              className="popover-item"
              onClick={() => {
                const tg = activeRowMenuTag;
                setRowMenu(null);
                onEditTag(tg);
              }}
            >
              <Pencil size={13.5} />
              <span>{t("tags.action.edit")}</span>
            </button>
            {canMerge && (
              <button
                type="button"
                className="popover-item"
                onClick={() => {
                  const tg = activeRowMenuTag;
                  setRowMenu(null);
                  onMergeTag(tg);
                }}
              >
                <GitMerge size={13.5} />
                <span>{t("tags.action.merge")}</span>
              </button>
            )}
            <div className="popover-sep" />
            <button
              type="button"
              className="popover-item"
              style={{ color: "var(--danger)" }}
              onClick={() => {
                const tg = activeRowMenuTag;
                setRowMenu(null);
                onDeleteTag(tg);
              }}
            >
              <Trash2 size={13.5} />
              <span>{t("tags.action.delete")}</span>
            </button>
          </div>
        </>
      )}
    </div>
  );
};
