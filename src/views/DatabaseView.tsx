import React, { useEffect, useMemo, useRef, useState } from "react";
import {
  ArrowLeft,
  ArrowUpDown,
  Check,
  ChevronDown,
  ChevronRight,
  Columns3,
  Copy,
  ExternalLink,
  FileOutput,
  FolderPlus,
  GitMerge,
  Globe,
  Kanban,
  LayoutGrid,
  Link2,
  List as ListIcon,
  ListFilter,
  Lock,
  MoreHorizontal,
  Pencil,
  Pin,
  PinOff,
  Plus,
  RefreshCw,
  Rows3,
  Search,
  Settings2,
  SlidersHorizontal,
  Sparkles,
  Star,
  Table2,
  Tag as TagIcon,
  Trash2,
  X,
} from "lucide-react";
import { api, extractErrorMessage } from "../api/client";
import { useI18n } from "../i18n";
import type {
  DataViewMode,
  ObjectSummary,
  ObjectTemplateSummary,
  ObjectType,
  SavedQueryFilterRule,
  SpaceBootstrap,
  Tag,
} from "../types/models";
import { StudioIcon } from "../components/Icon";
import { MediaImage } from "../components/MediaImage";
import { formatShortDate } from "../utils/dates";
import { subscribeObjectUpdated } from "../utils/flushRegistry";
import { getTagBadgeStyle, getTypeBadgeStyle } from "../utils/palette";
import {
  resolveObjectTypeUiConfig,
  saveObjectTypeUiConfig,
  type ObjectTypeUiConfig,
} from "../utils/preferences";
import {
  extractHostname,
  looksLikeUrl,
  normalizeDisplayUrl,
  parseLabeledUrl,
} from "../utils/url";
import { resolveTemplateVariables } from "../utils/templateVars";

type FilterRule = SavedQueryFilterRule;
const PAGE_SIZE = 100;

interface DatabaseViewProps {
  title: string;
  description: string;
  icon: string;
  color: string;
  bootstrap: SpaceBootstrap;
  filterTypeId?: string;
  filterTagId?: string;
  filterCollectionId?: string;
  initialViewMode?: DataViewMode;
  initialFilters?: FilterRule[];
  initialGroupBy?: string;
  initialSortBy?: string;
  initialSortDir?: "asc" | "desc";
  initialSearch?: string;
  initialPinnedOnly?: boolean;
  objectType?: ObjectType;
  tagItem?: Tag;
  typeUiConfigVersion?: number;
  onConfigureType?: () => void;
  onBackToAllTags?: () => void;
  onTogglePinTag?: (tag: Tag) => void;
  onEditTag?: (tag: Tag) => void;
  onMergeTag?: (tag: Tag) => void;
  onDeleteTag?: (tag: Tag) => void;
  onCreateNew?: () => void;
  onCreateBlank?: () => void;
  onCreateFromTemplate?: (templateId: string) => void;
  onOpenTemplateEditor?: (templateId: string) => void;
  onCreateNewTemplate?: () => void;
  onOpenAddWeblink?: () => void;
  onCreateCollection?: () => void;
  onSaveAsQuery?: () => void;
  onBootstrapRefresh?: () => void;
  onOpenObject: (objectId: string, opts?: { newTab?: boolean; sidePanel?: boolean }) => void;
  onToast: (msg: string, kind?: "info" | "success" | "error") => void;
}

const READ_STATUS_CYCLE = ["Unread", "Reading", "Read"] as const;

export const DatabaseView: React.FC<DatabaseViewProps> = ({
  title,
  description: _description,
  icon,
  color,
  bootstrap,
  filterTypeId,
  filterTagId,
  filterCollectionId,
  initialViewMode = "gallery",
  initialFilters = [],
  initialGroupBy = "none",
  initialSortBy = "updated_at",
  initialSortDir = "desc",
  initialSearch = "",
  initialPinnedOnly = false,
  objectType,
  tagItem,
  typeUiConfigVersion = 0,
  onConfigureType,
  onBackToAllTags,
  onTogglePinTag,
  onEditTag,
  onMergeTag,
  onDeleteTag,
  onCreateNew,
  onCreateBlank,
  onCreateFromTemplate,
  onOpenTemplateEditor,
  onCreateNewTemplate,
  onOpenAddWeblink,
  onCreateCollection,
  onSaveAsQuery,
  onBootstrapRefresh,
  onOpenObject,
  onToast,
}) => {
  const { lang, t, typeName, propLabel, optLabel } = useI18n();
  const [uiCfg, setUiCfg] = useState<ObjectTypeUiConfig>(() =>
    resolveObjectTypeUiConfig(objectType ?? null),
  );
  const [viewMode, setViewMode] = useState<DataViewMode>(
    initialFilters.length > 0 || initialGroupBy !== "none" || !objectType
      ? initialViewMode
      : resolveObjectTypeUiConfig(objectType).defaultView,
  );
  const [activeSubView, setActiveSubView] = useState<
    "all" | "pinned" | "templates" | `col:${string}`
  >(initialPinnedOnly ? "pinned" : "all");
  const [confirmDeleteTplId, setConfirmDeleteTplId] = useState<string | null>(null);
  const [items, setItems] = useState<ObjectSummary[]>([]);
  const [loading, setLoading] = useState(true);
  const [loadingMore, setLoadingMore] = useState(false);
  const [hasMore, setHasMore] = useState(false);
  const templates = useMemo(
    () =>
      objectType
        ? (bootstrap.templates || []).filter((tpl) => tpl.typeId === objectType.id)
        : [],
    [bootstrap.templates, objectType],
  );

  // Search & Top-Right Popovers (mutually exclusive)
  const [searchOpen, setSearchOpen] = useState(Boolean(initialSearch));
  const [search, setSearch] = useState(initialSearch);
  const [debouncedSearch, setDebouncedSearch] = useState(initialSearch);
  const [openMenu, setOpenMenu] = useState<
    null | "filter" | "sort" | "group" | "layout" | "display" | "more" | "new_split"
  >(null);
  const [layoutSearch, setLayoutSearch] = useState("");
  const listSeqRef = useRef(0);

  // Debounce live search input (220ms; instant when cleared) so keystrokes don't flood SQLite FTS
  useEffect(() => {
    const trimmed = search.trim();
    if (!trimmed) {
      setDebouncedSearch("");
      return;
    }
    const id = window.setTimeout(() => setDebouncedSearch(trimmed), 220);
    return () => window.clearTimeout(id);
  }, [search]);

  // Active Filter Rules, Sort, and Group By
  const [filters, setFilters] = useState<FilterRule[]>(initialFilters);
  const [sortBy, setSortBy] = useState<string>(initialSortBy);
  const [sortDir, setSortDir] = useState<"asc" | "desc">(initialSortDir);
  const [groupBy, setGroupBy] = useState<string>(initialGroupBy); // "none" | "tag" | "month" | "pinned" | `prop:${key}`
  const [collapsedGroups, setCollapsedGroups] = useState<Set<string>>(new Set());

  // Sync per-type UI configuration when edited inside Settings or updated in DB
  useEffect(() => {
    const next = resolveObjectTypeUiConfig(objectType ?? null);
    setUiCfg(next);
  }, [objectType, typeUiConfigVersion]);

  // Close popovers on Escape
  useEffect(() => {
    if (!openMenu) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpenMenu(null);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [openMenu]);

  const activeColId = activeSubView.startsWith("col:")
    ? activeSubView.slice(4)
    : filterCollectionId ?? null;
  const serverSortBy = ["updated_at", "created_at", "title", "word_count"].includes(sortBy)
    ? sortBy
    : "updated_at";

  useEffect(() => {
    const seq = ++listSeqRef.current;
    setLoading(true);
    setLoadingMore(false);
    api
      .listObjects({
        spaceId: bootstrap.activeSpace.id,
        typeId: filterTypeId ?? null,
        tagId: filterTagId ?? null,
        collectionId: activeColId,
        search: debouncedSearch || null,
        pinnedOnly: activeSubView === "pinned" ? true : undefined,
        sortBy: serverSortBy,
        sortDir,
        limit: PAGE_SIZE,
        offset: 0,
      })
      .then((res) => {
        if (listSeqRef.current === seq) {
          setItems(res);
          setHasMore(res.length === PAGE_SIZE);
        }
      })
      .catch((e) => {
        if (listSeqRef.current === seq) onToast(extractErrorMessage(e), "error");
      })
      .finally(() => {
        if (listSeqRef.current === seq) setLoading(false);
      });
  }, [
    bootstrap.activeSpace.id,
    filterTypeId,
    filterTagId,
    activeColId,
    activeSubView,
    debouncedSearch,
    serverSortBy,
    sortDir,
    objectType?.objectCount,
    tagItem?.objectCount,
  ]);

  // Patch edited objects in-place without resetting pagination
  useEffect(() => {
    return subscribeObjectUpdated((updated) => {
      setItems((prev) => {
        const idx = prev.findIndex((x) => x.id === updated.object.id);
        if (idx < 0) return prev;
        const next = prev.slice();
        next[idx] = updated.object;
        return next;
      });
    });
  }, []);

  const handleLoadMore = async () => {
    if (loadingMore || !hasMore) return;
    const seq = listSeqRef.current;
    setLoadingMore(true);
    try {
      const next = await api.listObjects({
        spaceId: bootstrap.activeSpace.id,
        typeId: filterTypeId ?? null,
        tagId: filterTagId ?? null,
        collectionId: activeColId,
        search: debouncedSearch || null,
        pinnedOnly: activeSubView === "pinned" ? true : undefined,
        sortBy: serverSortBy,
        sortDir,
        limit: PAGE_SIZE,
        offset: items.length,
      });
      if (listSeqRef.current !== seq) return;
      setItems((prev) => {
        const seen = new Set(prev.map((x) => x.id));
        return [...prev, ...next.filter((x) => !seen.has(x.id))];
      });
      setHasMore(next.length === PAGE_SIZE);
    } catch (e) {
      if (listSeqRef.current === seq) onToast(extractErrorMessage(e), "error");
    } finally {
      if (listSeqRef.current === seq) setLoadingMore(false);
    }
  };

  const handleCreateFromTemplate = async (tpl: ObjectTemplateSummary) => {
    setOpenMenu(null);
    if (onCreateFromTemplate) {
      onCreateFromTemplate(tpl.id);
      return;
    }
    try {
      const fallbackTitle = tpl.defaultTitle.trim() ? null : t("common.untitled");
      const created = await api.createObjectFromTemplate(tpl.id, fallbackTitle);
      onBootstrapRefresh?.();
      onToast(t("db.toast.createdFromTemplate", { name: tpl.name }), "success");
      onOpenObject(created.object.id);
    } catch (e) {
      onToast(extractErrorMessage(e), "error");
    }
  };

  const tagMap = useMemo(() => new Map(bootstrap.tags.map((t) => [t.id, t])), [bootstrap.tags]);
  const schemaCols = objectType?.propertiesSchema || [];
  const isWeblinkType = objectType?.slug === "weblink";
  const typeCollections = useMemo(
    () =>
      objectType
        ? bootstrap.collections.filter((c) => !c.typeId || c.typeId === objectType.id).slice(0, 4)
        : [],
    [bootstrap.collections, objectType],
  );

  // Client-side multi-rule filtering + custom property sorting
  const visibleItems = useMemo(() => {
    let out = items;
    for (const rule of filters) {
      out = out.filter((obj) => {
        if (rule.field === "tag") {
          if (rule.op === "is_empty") return obj.tagIds.length === 0;
          if (rule.op === "is_not_empty") return obj.tagIds.length > 0;
          if (!rule.value) return true;
          const has = obj.tagIds.includes(rule.value);
          return rule.op === "is_not" ? !has : has;
        }
        if (rule.field === "pinned") {
          const v = obj.pinned;
          return rule.op === "is_not" ? !v : v;
        }
        if (rule.field === "confidential") {
          const v = obj.isConfidential;
          return rule.op === "is_not" ? !v : v;
        }
        if (rule.field === "has_cover") {
          const v = Boolean(obj.coverMediaId);
          return rule.op === "is_not" ? !v : v;
        }
        const rawVal =
          rule.field === "title"
            ? obj.title
            : rule.field.startsWith("prop:")
              ? obj.properties?.[rule.field.slice(5)]
              : "";
        if (Array.isArray(rawVal)) {
          const arr = rawVal.map((v) => String(v).trim()).filter(Boolean);
          if (rule.op === "is_empty") return arr.length === 0;
          if (rule.op === "is_not_empty") return arr.length > 0;
          if (!rule.value) return true;
          const rq = rule.value.toLowerCase();
          if (rule.op === "is") return arr.some((x) => x.toLowerCase() === rq);
          if (rule.op === "is_not") return !arr.some((x) => x.toLowerCase() === rq);
          return arr.some((x) => x.toLowerCase().includes(rq));
        }
        const strVal = rawVal !== undefined && rawVal !== null ? String(rawVal).trim() : "";
        if (rule.op === "is_empty") return strVal === "";
        if (rule.op === "is_not_empty") return strVal !== "";
        if (!rule.value) return true;
        const lv = strVal.toLowerCase();
        const rq = rule.value.toLowerCase();
        if (rule.op === "is") return lv === rq;
        if (rule.op === "is_not") return lv !== rq;
        return lv.includes(rq);
      });
    }

    if (sortBy.startsWith("prop:")) {
      const pKey = sortBy.slice(5);
      out = [...out].sort((a, b) => {
        const av = String(a.properties?.[pKey] ?? "");
        const bv = String(b.properties?.[pKey] ?? "");
        const cmp = av.localeCompare(bv, lang === "ja" ? "ja" : "en");
        return sortDir === "asc" ? cmp : -cmp;
      });
    }
    return out;
  }, [items, filters, sortBy, sortDir, lang]);

  // Grouping logic (supports Group By + Kanban)
  const effectiveGroupBy = useMemo(() => {
    if (viewMode === "kanban" && groupBy === "none") {
      const firstSelect = schemaCols.find((p) => p.propType === "select");
      return firstSelect ? `prop:${firstSelect.key}` : "tag";
    }
    return groupBy;
  }, [viewMode, groupBy, schemaCols]);

  const groupedBuckets = useMemo(() => {
    if (effectiveGroupBy === "none") return null;
    const map = new Map<string, { key: string; label: string; color?: string; items: ObjectSummary[] }>();
    const add = (key: string, label: string, item: ObjectSummary, color?: string) => {
      const existing = map.get(key);
      if (existing) existing.items.push(item);
      else map.set(key, { key, label, color, items: [item] });
    };

    // Pre-seed select options in schema order so empty Kanban columns are visible
    if (effectiveGroupBy.startsWith("prop:")) {
      const pKey = effectiveGroupBy.slice(5);
      const def = schemaCols.find((p) => p.key === pKey);
      if (def && viewMode === "kanban") {
        def.options.forEach((opt) => map.set(opt, { key: opt, label: optLabel(opt), items: [] }));
      }
      for (const obj of visibleItems) {
        const raw = obj.properties?.[pKey];
        if (Array.isArray(raw)) {
          const vals = raw.map((v) => String(v).trim()).filter(Boolean);
          if (vals.length === 0) add("__other__", t("common.other"), obj);
          else add(vals[0], optLabel(vals[0]), obj);
        } else {
          const s = raw !== undefined && raw !== null && String(raw).trim() !== "" ? String(raw) : "";
          if (!s) add("__other__", t("common.other"), obj);
          else add(s, optLabel(s), obj);
        }
      }
    } else if (effectiveGroupBy === "tag") {
      for (const obj of visibleItems) {
        const firstTag = obj.tagIds[0] ? tagMap.get(obj.tagIds[0]) : null;
        if (firstTag) add(firstTag.id, firstTag.name, obj, firstTag.color);
        else add("__other__", t("common.other"), obj);
      }
    } else if (effectiveGroupBy === "month") {
      for (const obj of visibleItems) {
        const ym = obj.createdAt.slice(0, 7) || t("common.other");
        add(ym, ym, obj);
      }
    } else if (effectiveGroupBy === "pinned") {
      for (const obj of visibleItems) {
        add(obj.pinned ? "pinned" : "other", obj.pinned ? t("sidebar.pinned") : t("common.other"), obj);
      }
    }

    return Array.from(map.values());
  }, [effectiveGroupBy, visibleItems, schemaCols, tagMap, viewMode, t, optLabel]);

  const updateDisplayCfg = (patch: Partial<ObjectTypeUiConfig>) => {
    setUiCfg((prev) => {
      const next = { ...prev, ...patch };
      if (objectType?.id) {
        saveObjectTypeUiConfig(objectType.id, next, objectType.slug);
        api
          .updateObjectTypeUiConfig(objectType.id, next as unknown as Record<string, unknown>)
          .then(() => {
            onBootstrapRefresh?.();
          })
          .catch(() => {});
      }
      return next;
    });
  };

  const handleItemClick = (e: React.MouseEvent, id: string) => {
    onOpenObject(id, { newTab: e.ctrlKey || e.metaKey, sidePanel: e.shiftKey });
  };

  const handleOpenExternal = (e: React.MouseEvent, rawUrl: string) => {
    e.stopPropagation();
    const { url } = parseLabeledUrl(rawUrl);
    if (!looksLikeUrl(url)) return;
    api.openExternalUrl(normalizeDisplayUrl(url)).catch((err) => onToast(extractErrorMessage(err), "error"));
  };

  const handleCycleWeblinkStatus = async (e: React.MouseEvent, obj: ObjectSummary) => {
    e.stopPropagation();
    const cur = String(obj.properties?.readStatus || "Unread");
    const idx = READ_STATUS_CYCLE.indexOf(cur as (typeof READ_STATUS_CYCLE)[number]);
    const next = READ_STATUS_CYCLE[(idx + 1) % READ_STATUS_CYCLE.length];
    try {
      await api.updateObjectMeta({
        id: obj.id,
        properties: { ...(obj.properties || {}), readStatus: next },
      });
      setItems((prev) =>
        prev.map((x) =>
          x.id === obj.id ? { ...x, properties: { ...x.properties, readStatus: next } } : x,
        ),
      );
    } catch (err) {
      onToast(extractErrorMessage(err), "error");
    }
  };

  const handleToggleTaskObject = async (e: React.MouseEvent, obj: ObjectSummary) => {
    e.stopPropagation();
    const nextCompleted = !Boolean(obj.properties?.completed);
    try {
      await api.toggleTask("task_object", obj.id, null, nextCompleted);
      setItems((prev) =>
        prev.map((x) =>
          x.id === obj.id ? { ...x, properties: { ...x.properties, completed: nextCompleted } } : x,
        ),
      );
      onBootstrapRefresh?.();
    } catch (err) {
      onToast(extractErrorMessage(err), "error");
    }
  };

  const handleAddFilterRule = () => {
    const defaultField = bootstrap.tags.length > 0 ? "tag" : "title";
    setFilters((prev) => [
      ...prev,
      {
        id: `f_${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 5)}`,
        field: defaultField,
        op: defaultField === "tag" ? "is" : "contains",
        value: defaultField === "tag" ? bootstrap.tags[0]?.id || "" : "",
      },
    ]);
  };

  const handleSaveCurrentAsQuery = async () => {
    const qName = `${title} (${t(`db.view.${viewMode}` as const)})`;
    const tagRule = filters.find((f) => f.field === "tag" && f.op === "is" && f.value);
    try {
      await api.upsertSavedQuery({
        spaceId: bootstrap.activeSpace.id,
        name: qName,
        description: t("db.savedQueryDesc", { title }),
        icon: icon || "filter",
        viewMode,
        filterJson: {
          typeId: filterTypeId || undefined,
          tagId: tagRule?.value || filterTagId || undefined,
          collectionId: activeColId || undefined,
          search: search.trim() || undefined,
          pinnedOnly: activeSubView === "pinned" ? true : undefined,
          sortBy,
          sortDir,
          groupBy: groupBy !== "none" ? groupBy : undefined,
          filters: filters.length > 0 ? filters : undefined,
        },
      });
      onBootstrapRefresh?.();
      onToast(t("db.toast.savedQuery", { name: qName }), "success");
      onSaveAsQuery?.();
    } catch (err) {
      onToast(extractErrorMessage(err), "error");
    }
  };

  const galleryMinWidth = uiCfg.cardSize === "sm" ? 215 : uiCfg.cardSize === "lg" ? 316 : 258;

  const renderCard = (obj: ObjectSummary, masonry = false) => {
    const isWeblink = obj.typeSlug === "weblink";
    const isTask = obj.typeSlug === "task";
    const isHighlight = obj.typeSlug === "highlight";
    const urlVal = typeof obj.properties?.url === "string" ? obj.properties.url : "";
    const displayUrl = urlVal.replace(/^https?:\/\//i, "").replace(/\/$/, "");
    const faviconDataUrl =
      typeof obj.properties?.faviconDataUrl === "string" ? obj.properties.faviconDataUrl : null;
    const readStatus = String(obj.properties?.readStatus || "");
    const hlColorName = String(obj.properties?.highlightColor || "").toLowerCase();
    const hlAccent =
      hlColorName === "green"
        ? "#10B981"
        : hlColorName === "blue"
          ? "#3B82F6"
          : hlColorName === "pink"
            ? "#EC4899"
            : hlColorName === "gray"
              ? "#64748B"
              : "#EAB308";

    return (
      <div
        key={obj.id}
        className={`studio-card ${masonry ? "wall-item" : ""} ${isHighlight ? "is-highlight" : ""}`}
        style={isHighlight ? { borderLeft: `3.5px solid ${hlAccent}` } : undefined}
        onClick={(e) => handleItemClick(e, obj.id)}
      >
        {/* Top Micro Type Eyebrow (Exact Capacities Card Header!) */}
        <div
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            gap: 6,
            padding: "9px 12px 6px",
          }}
        >
          <span
            style={{
              display: "inline-flex",
              alignItems: "center",
              gap: 5,
              fontSize: 11.5,
              fontWeight: 550,
              color: "var(--text-muted)",
              minWidth: 0,
            }}
          >
            <span
              className="type-icon-pill"
              style={{ width: 18, height: 18, borderRadius: 4, ...getTypeBadgeStyle(obj.typeColor) }}
            >
              <StudioIcon name={obj.icon || obj.typeIcon} size={11} color={obj.typeColor} />
            </span>
            <span style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
              {typeName(obj.typeName, obj.typeSlug)}
            </span>
          </span>

          <div style={{ display: "flex", alignItems: "center", gap: 5, color: "var(--text-muted)", fontSize: 11, flexShrink: 0 }}>
            {isWeblink && readStatus && (
              <button
                type="button"
                onClick={(e) => handleCycleWeblinkStatus(e, obj)}
                title={t("db.cycleStatusTooltip")}
                className="badge-pill"
                style={{
                  border: "none",
                  cursor: "pointer",
                  height: 19,
                  background:
                    readStatus === "Read"
                      ? "var(--success-soft)"
                      : readStatus === "Reading"
                        ? "var(--info-soft)"
                        : "var(--bg-el-subtle)",
                  color:
                    readStatus === "Read"
                      ? "var(--success)"
                      : readStatus === "Reading"
                        ? "var(--info)"
                        : "var(--text-secondary)",
                }}
              >
                {optLabel(readStatus)}
              </button>
            )}
            {obj.isConfidential && <Lock size={11} style={{ color: "var(--success)" }} />}
            {obj.pinned && <Pin size={11} style={{ color: "var(--text-primary)" }} />}
            {obj.backlinkCount > 0 && (
              <span style={{ display: "inline-flex", alignItems: "center", gap: 2 }}>
                <Link2 size={10.5} /> {obj.backlinkCount}
              </span>
            )}
          </div>
        </div>

        {/* Inset Rounded Cover Thumbnail (Capacities Weblink & Cover Style!) */}
        {uiCfg.cardShowCover && obj.coverMediaId && (
          <div className={`weblink-card-inset-thumb ${uiCfg.coverFit === "contain" ? "contain" : ""}`}>
            <MediaImage mediaId={obj.coverMediaId} alt={obj.title} />
            {isWeblink && urlVal && (
              <button
                className="card-quick-ext"
                title={t("common.openInBrowser")}
                onClick={(e) => handleOpenExternal(e, urlVal)}
              >
                <ExternalLink size={12.5} />
              </button>
            )}
          </div>
        )}

        <div className="studio-card-body" style={{ paddingTop: uiCfg.cardShowCover && obj.coverMediaId ? 10 : 4 }}>
          <div style={{ display: "flex", alignItems: "flex-start", gap: 7 }}>
            {isTask && (
              <input
                type="checkbox"
                className="todo-checkbox"
                style={{ marginTop: 3 }}
                checked={Boolean(obj.properties?.completed)}
                onClick={(e) => e.stopPropagation()}
                onChange={(e) => handleToggleTaskObject(e as unknown as React.MouseEvent, obj)}
              />
            )}
            <div
              className="studio-card-title"
              style={
                isTask && obj.properties?.completed
                  ? { textDecoration: "line-through", color: "var(--text-muted)" }
                  : undefined
              }
            >
              {obj.title}
            </div>
          </div>

          {uiCfg.cardShowExcerpt && obj.subtitle && !isWeblink && (
            <div className="studio-card-excerpt" style={{ color: "var(--text-secondary)" }}>
              {obj.subtitle}
            </div>
          )}

          {uiCfg.cardShowExcerpt && !isWeblink && obj.excerpt && (
            <div className="studio-card-excerpt" style={{ color: "var(--text-muted)" }}>
              {obj.excerpt}
            </div>
          )}

          {/* Weblink Domain + External Open Row (Exact Capacities Weblink Card Footer!) */}
          {isWeblink && urlVal && (
            <div
              style={{
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                gap: 6,
                marginTop: 4,
              }}
            >
              <div className="weblink-domain-row" style={{ minWidth: 0, flex: 1 }}>
                {faviconDataUrl ? (
                  <img src={faviconDataUrl} alt="" className="weblink-favicon" style={{ width: 14, height: 14 }} />
                ) : (
                  <Globe size={12.5} style={{ color: "var(--text-muted)", flexShrink: 0 }} />
                )}
                <span style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap", fontSize: 12 }}>
                  {displayUrl}
                </span>
              </div>
              <button
                type="button"
                className="icon-btn"
                style={{ width: 22, height: 22 }}
                title={t("common.openInBrowser")}
                onClick={(e) => handleOpenExternal(e, urlVal)}
              >
                <ExternalLink size={12} />
              </button>
            </div>
          )}

          {/* Key Card Properties */}
          {uiCfg.cardShowProperties && schemaCols.length > 0 && !isWeblink && (
            <div style={{ display: "flex", flexWrap: "wrap", gap: 4, marginTop: 2 }}>
              {schemaCols
                .filter((p) => {
                  if (!p.showInCard) return false;
                  const val = obj.properties?.[p.key];
                  if (val === undefined || val === null || val === "") return false;
                  if (Array.isArray(val) && val.length === 0) return false;
                  return true;
                })
                .slice(0, 4)
                .map((p) => {
                  const v = obj.properties[p.key];
                  const ratingNum = p.propType === "rating" ? Number(v || 0) : 0;
                  const parsedUrl =
                    p.propType === "url" && typeof v === "string" ? parseLabeledUrl(v) : null;
                  return (
                    <span
                      key={p.key}
                      style={{
                        fontSize: 11,
                        padding: "1px 6px",
                        borderRadius: 4.5,
                        background: "var(--bg-el-subtle)",
                        color: "var(--text-secondary)",
                      }}
                    >
                      {propLabel(p.label)}:{" "}
                      {p.propType === "rating"
                        ? Number.isInteger(ratingNum)
                          ? "★".repeat(Math.max(0, ratingNum))
                          : `★ ${ratingNum}`
                        : p.propType === "url" && parsedUrl && looksLikeUrl(parsedUrl.url)
                          ? parsedUrl.label || extractHostname(parsedUrl.url)
                          : p.propType === "checkbox"
                            ? v
                              ? t("common.done")
                              : t("common.incomplete")
                            : Array.isArray(v)
                              ? v.map((x) => optLabel(String(x))).join(", ")
                              : optLabel(String(v))}
                    </span>
                  );
                })}
            </div>
          )}

          {/* Bottom Hairline Tags Strip (Capacities exact "🏷 Empty" or High-Contrast Tag Chips!) */}
          {uiCfg.cardShowTags && (
            <div className="card-tags-divider" style={{ marginTop: "auto" }}>
              <TagIcon size={11} style={{ opacity: 0.65, flexShrink: 0 }} />
              {obj.tagIds.length === 0 ? (
                <span style={{ opacity: 0.65 }}>{t("common.empty")}</span>
              ) : (
                obj.tagIds.slice(0, 4).map((tid) => {
                  const t = tagMap.get(tid);
                  if (!t) return null;
                  return (
                    <span
                      key={tid}
                      style={{
                        fontSize: 11,
                        padding: "1px 6px",
                        borderRadius: 4.8,
                        fontWeight: 500,
                        ...getTagBadgeStyle(t.color),
                      }}
                    >
                      {t.name}
                    </span>
                  );
                })
              )}
            </div>
          )}
        </div>
      </div>
    );
  };

  const renderCollectionBlock = (list: ObjectSummary[]) => {
    if (viewMode === "list") {
      return (
        <div className="data-list">
          {list.map((obj) => {
            const isWeblink = obj.typeSlug === "weblink";
            const isTask = obj.typeSlug === "task";
            const urlVal = typeof obj.properties?.url === "string" ? obj.properties.url : "";
            const faviconDataUrl =
              typeof obj.properties?.faviconDataUrl === "string" ? obj.properties.faviconDataUrl : null;
            return (
              <div
                key={obj.id}
                className="data-list-row"
                onClick={(e) => handleItemClick(e, obj.id)}
              >
                {isTask && (
                  <input
                    type="checkbox"
                    className="todo-checkbox"
                    style={{ marginTop: 0 }}
                    checked={Boolean(obj.properties?.completed)}
                    onClick={(e) => e.stopPropagation()}
                    onChange={(e) => handleToggleTaskObject(e as unknown as React.MouseEvent, obj)}
                  />
                )}
                {uiCfg.cardShowCover && obj.coverMediaId ? (
                  <MediaImage mediaId={obj.coverMediaId} alt={obj.title} className="list-row-thumb" />
                ) : faviconDataUrl ? (
                  <img src={faviconDataUrl} alt="" className="weblink-favicon" style={{ width: 17, height: 17 }} />
                ) : (
                  <span
                    className="type-icon-pill"
                    style={getTypeBadgeStyle(obj.typeColor)}
                  >
                    <StudioIcon name={obj.icon || obj.typeIcon} size={12.5} color={obj.typeColor} />
                  </span>
                )}
                <div style={{ flex: 1, minWidth: 0 }}>
                  <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                    <span
                      style={{
                        fontWeight: 600,
                        fontSize: 13.5,
                        textDecoration: isTask && obj.properties?.completed ? "line-through" : undefined,
                        color: isTask && obj.properties?.completed ? "var(--text-muted)" : undefined,
                        overflow: "hidden",
                        textOverflow: "ellipsis",
                        whiteSpace: "nowrap",
                      }}
                    >
                      {obj.title}
                    </span>
                    {obj.isConfidential && <Lock size={11.5} style={{ color: "var(--success)" }} />}
                    {obj.pinned && <Pin size={11.5} style={{ color: "var(--text-primary)" }} />}
                  </div>
                  {uiCfg.cardShowExcerpt && (obj.subtitle || obj.excerpt) && (
                    <div style={{ fontSize: 12, color: "var(--text-muted)", overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                      {obj.subtitle || obj.excerpt}
                    </div>
                  )}
                </div>
                <div style={{ display: "flex", alignItems: "center", gap: 6, flexShrink: 0 }}>
                  {isWeblink && urlVal && (
                    <button
                      className="icon-btn"
                      style={{ width: 24, height: 24 }}
                      title={t("common.openInBrowser")}
                      onClick={(e) => handleOpenExternal(e, urlVal)}
                    >
                      <ExternalLink size={12.5} />
                    </button>
                  )}
                  {uiCfg.cardShowTags &&
                    obj.tagIds.slice(0, 3).map((tid) => {
                      const tg = tagMap.get(tid);
                      if (!tg) return null;
                      return (
                        <span
                          key={tid}
                          style={{
                            fontSize: 11,
                            padding: "1px 6px",
                            borderRadius: 4.8,
                            fontWeight: 500,
                            ...getTagBadgeStyle(tg.color),
                          }}
                        >
                          {tg.name}
                        </span>
                      );
                    })}
                  <span style={{ fontSize: 11.5, color: "var(--text-muted)", minWidth: 70, textAlign: "right" }}>
                    {formatShortDate(obj.updatedAt, lang)}
                  </span>
                </div>
              </div>
            );
          })}
        </div>
      );
    }

    if (viewMode === "gallery") {
      return (
        <div
          className="data-gallery"
          style={{ gridTemplateColumns: `repeat(auto-fill, minmax(${galleryMinWidth}px, 1fr))` }}
        >
          {list.map((obj) => renderCard(obj, false))}
        </div>
      );
    }

    if (viewMode === "wall") {
      return <div className="data-wall">{list.map((obj) => renderCard(obj, true))}</div>;
    }

    // Table View
    const visibleSchema = schemaCols.slice(0, 4);
    return (
      <div className="data-table-wrap">
        <table className="data-table">
          <thead>
            <tr>
              <th>{t("db.table.title")}</th>
              {!filterTypeId && <th>{t("db.table.type")}</th>}
              {visibleSchema.map((c) => (
                <th key={c.key}>{propLabel(c.label)}</th>
              ))}
              <th>{t("db.table.tags")}</th>
              <th>{t("db.table.links")}</th>
              <th>{t("db.table.updated")}</th>
            </tr>
          </thead>
          <tbody>
            {list.map((obj) => (
              <tr key={obj.id} onClick={(e) => handleItemClick(e, obj.id)}>
                <td>
                  <div style={{ display: "flex", alignItems: "center", gap: 8, fontWeight: 550 }}>
                    {uiCfg.cardShowCover && obj.coverMediaId ? (
                      <MediaImage
                        mediaId={obj.coverMediaId}
                        alt=""
                        style={{ width: 28, height: 20, borderRadius: 4, objectFit: "cover", flexShrink: 0 }}
                      />
                    ) : (
                      <StudioIcon name={obj.icon || obj.typeIcon} size={14} color={obj.typeColor} />
                    )}
                    <span>{obj.title}</span>
                    {obj.isConfidential && <Lock size={11.5} style={{ color: "var(--success)" }} />}
                  </div>
                </td>
                {!filterTypeId && (
                  <td>
                    <span className="badge-pill" style={getTypeBadgeStyle(obj.typeColor)}>
                      {typeName(obj.typeName, obj.typeSlug)}
                    </span>
                  </td>
                )}
                {visibleSchema.map((c) => {
                  const v = obj.properties?.[c.key];
                  const parsedUrl =
                    c.propType === "url" && typeof v === "string" ? parseLabeledUrl(v) : null;
                  return (
                    <td key={c.key} style={{ color: "var(--text-secondary)" }}>
                      {c.propType === "rating" && Number(v) > 0 ? (
                        <span style={{ color: "#F59E0B", display: "inline-flex", alignItems: "center", gap: 2 }}>
                          <Star size={12} fill="#F59E0B" /> {String(v)}
                        </span>
                      ) : c.propType === "checkbox" ? (
                        v ? `✓ ${t("common.done")}` : "—"
                      ) : parsedUrl && looksLikeUrl(parsedUrl.url) ? (
                        <button
                          className="btn btn-sm btn-ghost"
                          style={{ height: 22, padding: "0 6px", fontSize: 11.5, color: "var(--external-link)" }}
                          title={parsedUrl.url}
                          onClick={(e) => handleOpenExternal(e, parsedUrl.url)}
                        >
                          <ExternalLink size={11} /> {parsedUrl.label || extractHostname(parsedUrl.url)}
                        </button>
                      ) : Array.isArray(v) && v.length > 0 ? (
                        v.map((x) => optLabel(String(x))).join(", ")
                      ) : v !== undefined && v !== null && v !== "" && !Array.isArray(v) ? (
                        optLabel(String(v))
                      ) : (
                        "—"
                      )}
                    </td>
                  );
                })}
                <td>
                  <div style={{ display: "flex", gap: 4, flexWrap: "wrap" }}>
                    {obj.tagIds.map((tid) => {
                      const tg = tagMap.get(tid);
                      if (!tg) return null;
                      return (
                        <span
                          key={tid}
                          style={{
                            fontSize: 11,
                            padding: "1px 6px",
                            borderRadius: 4.8,
                            fontWeight: 500,
                            ...getTagBadgeStyle(tg.color),
                          }}
                        >
                          {tg.name}
                        </span>
                      );
                    })}
                  </div>
                </td>
                <td style={{ color: "var(--text-muted)" }}>{obj.backlinkCount}</td>
                <td style={{ color: "var(--text-muted)", whiteSpace: "nowrap" }}>
                  {formatShortDate(obj.updatedAt, lang)}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    );
  };

  const layoutOptions: { id: DataViewMode; label: string; keywords: string; icon: React.ReactNode }[] = [
    { id: "list", label: t("db.view.list"), keywords: "list リスト", icon: <ListIcon size={13.5} /> },
    { id: "wall", label: t("db.view.wall"), keywords: "wall ウォール", icon: <Columns3 size={13.5} /> },
    { id: "kanban", label: t("db.view.kanban"), keywords: "kanban カンバン", icon: <Kanban size={13.5} /> },
    { id: "gallery", label: t("db.view.gallery"), keywords: "gallery ギャラリー", icon: <LayoutGrid size={13.5} /> },
    { id: "table", label: t("db.view.table"), keywords: "table テーブル", icon: <Table2 size={13.5} /> },
  ];
  const currentLayoutIcon = layoutOptions.find((l) => l.id === viewMode)?.icon || <LayoutGrid size={13.5} />;

  const opLabelMap: Record<FilterRule["op"], string> = {
    is: t("db.filter.op.is"),
    is_not: t("db.filter.op.isNot"),
    contains: t("db.filter.op.contains"),
    is_empty: t("db.filter.op.isEmpty"),
    is_not_empty: t("db.filter.op.isNotEmpty"),
  };

  const filterFieldLabel = (field: string): string => {
    if (field === "tag") return t("db.filter.field.tag");
    if (field === "title") return t("db.filter.field.title");
    if (field === "pinned") return t("db.filter.field.pinned");
    if (field === "has_cover") return t("db.filter.field.hasCover");
    if (field === "confidential") return t("db.filter.field.confidential");
    if (field.startsWith("prop:")) {
      const def = schemaCols.find((p) => p.key === field.slice(5));
      return def ? propLabel(def.label) : field.slice(5);
    }
    return field;
  };

  return (
    <div style={{ display: "flex", flexDirection: "column", height: "100%", overflow: "hidden" }}>
      {/* ==================== ROW 1: CAPACITIES OBJECT TYPE / TAG HEADER ==================== */}
      <div className="db-header-row">
        <div style={{ display: "flex", alignItems: "center", gap: 10, minWidth: 0 }}>
          {tagItem && onBackToAllTags && (
            <button
              type="button"
              className="btn btn-sm btn-ghost"
              style={{ height: 28, padding: "0 8px", flexShrink: 0 }}
              onClick={onBackToAllTags}
              title={t("tags.action.allTags")}
            >
              <ArrowLeft size={13.5} />
              <span>{t("tags.action.allTags")}</span>
            </button>
          )}
          <span
            className="type-icon-pill"
            style={{
              width: 30,
              height: 30,
              borderRadius: 8,
              ...(tagItem ? getTagBadgeStyle(color) : getTypeBadgeStyle(color)),
            }}
          >
            <StudioIcon name={icon} size={16} color={color} />
          </span>
          <div style={{ minWidth: 0 }}>
            <h1
              style={{
                margin: 0,
                fontSize: 20,
                fontWeight: 700,
                fontFamily: "var(--font-display)",
                letterSpacing: "-0.02em",
                overflow: "hidden",
                textOverflow: "ellipsis",
                whiteSpace: "nowrap",
              }}
            >
              {title}
            </h1>
            {tagItem?.description && (
              <div
                style={{
                  fontSize: 12.5,
                  color: "var(--text-muted)",
                  overflow: "hidden",
                  textOverflow: "ellipsis",
                  whiteSpace: "nowrap",
                  marginTop: 1,
                }}
              >
                {tagItem.description}
              </div>
            )}
          </div>
        </div>

        <div style={{ display: "flex", alignItems: "center", gap: 6, position: "relative" }}>
          {/* Tag Quick Pin & Edit Controls */}
          {tagItem && onTogglePinTag && (
            <button
              type="button"
              className={`icon-btn tag-pin-btn ${tagItem.pinned ? "pinned" : ""}`}
              onClick={() => onTogglePinTag(tagItem)}
              title={tagItem.pinned ? t("tags.action.unpin") : t("tags.action.pin")}
            >
              <Pin size={14.5} fill={tagItem.pinned ? "currentColor" : "none"} />
            </button>
          )}
          {tagItem && onEditTag && (
            <button
              type="button"
              className="icon-btn"
              onClick={() => onEditTag(tagItem)}
              title={t("tags.action.edit")}
            >
              <Pencil size={14} />
            </button>
          )}

          {/* Expandable Inline Search */}
          {searchOpen || search ? (
            <div className="search-input-wrap" style={{ height: 30, minWidth: 196 }}>
              <Search size={13} style={{ color: "var(--text-muted)" }} />
              <input
                autoFocus
                type="text"
                value={search}
                onChange={(e) => setSearch(e.target.value)}
                onBlur={() => {
                  if (!search) setSearchOpen(false);
                }}
                placeholder={t("db.searchPlaceholder", { title })}
              />
              <button
                className="icon-btn"
                style={{ width: 18, height: 18 }}
                onClick={() => {
                  setSearch("");
                  setSearchOpen(false);
                }}
              >
                <X size={11} />
              </button>
            </div>
          ) : (
            <button
              className="icon-btn"
              onClick={() => setSearchOpen(true)}
              title={t("db.searchTooltip")}
            >
              <Search size={14.5} />
            </button>
          )}

          {/* Object Type `...` Menu (Exact Capacities step_75_shot_2!) */}
          <button
            className={`icon-btn ${openMenu === "more" ? "active" : ""}`}
            onClick={() => setOpenMenu((cur) => (cur === "more" ? null : "more"))}
            title={t("db.moreMenuTooltip")}
          >
            <MoreHorizontal size={15} />
          </button>

          {openMenu === "more" && (
            <>
              <div className="popover-backdrop" onClick={() => setOpenMenu(null)} />
              <div className="floating-popover" style={{ top: 36, right: onCreateNew ? 92 : 0, minWidth: 215 }}>
                {tagItem && onTogglePinTag && (
                  <button
                    className="popover-item"
                    onClick={() => {
                      setOpenMenu(null);
                      onTogglePinTag(tagItem);
                    }}
                  >
                    {tagItem.pinned ? <PinOff size={13.5} /> : <Pin size={13.5} />}
                    <span>{tagItem.pinned ? t("tags.action.unpin") : t("tags.action.pin")}</span>
                  </button>
                )}
                {tagItem && onEditTag && (
                  <button
                    className="popover-item"
                    onClick={() => {
                      setOpenMenu(null);
                      onEditTag(tagItem);
                    }}
                  >
                    <Pencil size={13.5} />
                    <span>{t("tags.action.edit")}</span>
                  </button>
                )}
                {tagItem && onMergeTag && bootstrap.tags.length >= 2 && (
                  <button
                    className="popover-item"
                    onClick={() => {
                      setOpenMenu(null);
                      onMergeTag(tagItem);
                    }}
                  >
                    <GitMerge size={13.5} />
                    <span>{t("tags.action.merge")}</span>
                  </button>
                )}
                {tagItem && onDeleteTag && (
                  <button
                    className="popover-item"
                    style={{ color: "var(--danger)" }}
                    onClick={() => {
                      setOpenMenu(null);
                      onDeleteTag(tagItem);
                    }}
                  >
                    <Trash2 size={13.5} />
                    <span>{t("tags.action.delete")}</span>
                  </button>
                )}
                {tagItem && <div className="popover-sep" />}
                {onCreateCollection && (
                  <button
                    className="popover-item"
                    onClick={() => {
                      setOpenMenu(null);
                      onCreateCollection();
                    }}
                  >
                    <FolderPlus size={13.5} />
                    <span>{t("sidebar.newCollection")}</span>
                  </button>
                )}
                {onConfigureType && (
                  <button
                    className="popover-item"
                    onClick={() => {
                      setOpenMenu(null);
                      onConfigureType();
                    }}
                  >
                    <Settings2 size={13.5} />
                    <span>{t("sidebar.objectTypeSettings")}</span>
                  </button>
                )}
                {objectType?.slug === "weblink" && (
                  <button
                    className="popover-item"
                    onClick={async () => {
                      setOpenMenu(null);
                      try {
                        const res = await api.enrichSpaceWeblinks(bootstrap.activeSpace.id);
                        if (res.queued === 0) {
                          onToast(t("db.weblink.batchEnrichNone"), "info");
                        } else {
                          onToast(t("db.weblink.batchEnrichStarted", { count: res.queued }), "info");
                        }
                      } catch (err) {
                        onToast(extractErrorMessage(err, lang), "error");
                      }
                    }}
                  >
                    <RefreshCw size={13.5} />
                    <span>{t("db.weblink.batchEnrich")}</span>
                  </button>
                )}
                <div className="popover-sep" />
                <button
                  className="popover-item"
                  onClick={async () => {
                    setOpenMenu(null);
                    try {
                      const cnt = await api.exportMarkdownDialog(bootstrap.activeSpace.id);
                      if (cnt !== null) onToast(t("db.toast.exportedMd", { count: cnt }), "success");
                    } catch (err) {
                      onToast(extractErrorMessage(err), "error");
                    }
                  }}
                >
                  <FileOutput size={13.5} />
                  <span>{t("db.exportMarkdown")}</span>
                </button>
              </div>
            </>
          )}

          {/* Capacities High-Contrast Split Primary Button [+ New | ▾] */}
          {onCreateNew && (
            <div className="db-split-new">
              <button type="button" className="db-split-new-main" onClick={onCreateNew}>
                <Plus size={14} />
                <span>{t("sidebar.new")}</span>
              </button>
              <button
                type="button"
                className="db-split-new-caret"
                onClick={() => setOpenMenu((cur) => (cur === "new_split" ? null : "new_split"))}
                title={t("db.createMenuTooltip")}
              >
                <ChevronDown size={13} />
              </button>
            </div>
          )}

          {openMenu === "new_split" && (
            <>
              <div className="popover-backdrop" onClick={() => setOpenMenu(null)} />
              <div className="floating-popover" style={{ top: 36, right: 0, minWidth: 224 }}>
                <button
                  className="popover-item"
                  onClick={() => {
                    setOpenMenu(null);
                    onCreateNew?.();
                  }}
                >
                  <StudioIcon name={icon} size={13.5} color={color} />
                  <span>
                    {isWeblinkType
                      ? t("sidebar.addWeblink")
                      : t("sidebar.newItem", {
                          name: objectType ? typeName(objectType) : t("app.route.object"),
                        })}
                  </span>
                </button>
                {objectType?.defaultTemplateId && onCreateBlank && !isWeblinkType && (
                  <button
                    className="popover-item"
                    onClick={() => {
                      setOpenMenu(null);
                      onCreateBlank();
                    }}
                  >
                    <Plus size={13.5} style={{ color: "var(--text-muted)" }} />
                    <span>{t("db.blankObject", { name: typeName(objectType) })}</span>
                  </button>
                )}
                {onOpenAddWeblink && !isWeblinkType && (
                  <button
                    className="popover-item"
                    onClick={() => {
                      setOpenMenu(null);
                      onOpenAddWeblink();
                    }}
                  >
                    <Globe size={13.5} style={{ color: "var(--type-text-blue)" }} />
                    <span>{t("db.addWeblinkAuto")}</span>
                  </button>
                )}
                {onCreateCollection && (
                  <button
                    className="popover-item"
                    onClick={() => {
                      setOpenMenu(null);
                      onCreateCollection();
                    }}
                  >
                    <FolderPlus size={13.5} />
                    <span>{t("sidebar.newCollection")}</span>
                  </button>
                )}
                {templates.length > 0 && (
                  <>
                    <div className="popover-sep" />
                    <div className="popover-heading">{t("db.fromTemplate")}</div>
                    {templates.map((tpl) => {
                      const isDef = objectType?.defaultTemplateId === tpl.id;
                      return (
                        <div key={tpl.id} style={{ display: "flex", alignItems: "center", gap: 2 }}>
                          <button
                            className="popover-item"
                            style={{ flex: 1, minWidth: 0 }}
                            onClick={() => handleCreateFromTemplate(tpl)}
                          >
                            <StudioIcon
                              name={tpl.icon || icon}
                              size={13}
                              color={tpl.coverColor || color}
                            />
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
                            {isDef && (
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
                                setOpenMenu(null);
                                onOpenTemplateEditor(tpl.id);
                              }}
                            >
                              <Sparkles size={11.5} />
                            </button>
                          )}
                          <button
                            type="button"
                            className="icon-btn"
                            style={{ width: 22, height: 22 }}
                            title={t("db.deleteTemplateTooltip")}
                            onClick={async (e) => {
                              e.stopPropagation();
                              if (
                                !window.confirm(
                                  t("template.studio.deleteConfirm", { name: tpl.name }),
                                )
                              ) {
                                return;
                              }
                              try {
                                await api.deleteTemplate(tpl.id);
                                onBootstrapRefresh?.();
                                onToast(t("db.toast.deletedTemplate", { name: tpl.name }), "info");
                              } catch (err) {
                                onToast(extractErrorMessage(err), "error");
                              }
                            }}
                          >
                            <Trash2 size={11.5} />
                          </button>
                        </div>
                      );
                    })}
                  </>
                )}
                {objectType && !isWeblinkType && onCreateNewTemplate && (
                  <>
                    <div className="popover-sep" />
                    <button
                      className="popover-item"
                      onClick={() => {
                        setOpenMenu(null);
                        onCreateNewTemplate();
                      }}
                    >
                      <Sparkles size={13} style={{ color: "var(--accent)" }} />
                      <span>{t("db.newTemplate")}</span>
                    </button>
                  </>
                )}
              </div>
            </>
          )}
        </div>
      </div>

      {/* ==================== ROW 2: VIEW PILLS (LEFT) + GROUPED CONTROL PILL BAR (RIGHT) ==================== */}
      <div className="db-views-bar">
        <div className="db-views-left">
          <button
            type="button"
            className={`db-view-pill ${activeSubView === "all" ? "active" : ""}`}
            onClick={() => setActiveSubView("all")}
          >
            <ListIcon size={13} />
            <span>{t("common.all")}</span>
          </button>
          <button
            type="button"
            className={`db-view-pill ${activeSubView === "pinned" ? "active" : ""}`}
            onClick={() => setActiveSubView("pinned")}
          >
            <Pin size={12.5} />
            <span>{t("sidebar.pinned")}</span>
          </button>
          {typeCollections.map((col) => {
            const key = `col:${col.id}` as const;
            return (
              <button
                key={col.id}
                type="button"
                className={`db-view-pill ${activeSubView === key ? "active" : ""}`}
                onClick={() => setActiveSubView(key)}
              >
                <StudioIcon name={col.icon} size={12.5} color={col.color} />
                <span>{col.name}</span>
              </button>
            );
          })}
          {objectType && !isWeblinkType && (templates.length > 0 || onCreateNewTemplate) && (
            <button
              type="button"
              className={`db-view-pill ${activeSubView === "templates" ? "active" : ""}`}
              onClick={() => {
                setConfirmDeleteTplId(null);
                setActiveSubView("templates");
              }}
            >
              <Sparkles size={12.5} />
              <span>{t("db.tab.templates")}</span>
              {templates.length > 0 && (
                <span style={{ fontSize: 11, opacity: 0.72 }}>{templates.length}</span>
              )}
            </button>
          )}
        </div>

        {/* Exact Capacities Top-Right Grouped Control Pill Bar */}
        <div className="db-controls-right">
          <div className="db-control-pill-group">
            {/* Count Badge */}
            <span className="db-ctrl-count" title={t("db.countTooltip")}>
              {visibleItems.length}
            </span>

            {/* 1. Filter Button */}
            <button
              type="button"
              className={`db-ctrl-btn ${openMenu === "filter" || filters.length > 0 ? "active" : ""}`}
              onClick={() => setOpenMenu((cur) => (cur === "filter" ? null : "filter"))}
              title={t("db.filterTooltip")}
            >
              <ListFilter size={13.5} />
              {filters.length > 0 && <span className="db-ctrl-badge">{filters.length}</span>}
            </button>

            {/* 2. Sort Button */}
            <button
              type="button"
              className={`db-ctrl-btn ${openMenu === "sort" || sortBy !== "updated_at" || sortDir === "asc" ? "active" : ""}`}
              onClick={() => setOpenMenu((cur) => (cur === "sort" ? null : "sort"))}
              title={t("db.sortTooltip")}
            >
              <ArrowUpDown size={13.5} />
            </button>

            {/* 3. Group By Button */}
            <button
              type="button"
              className={`db-ctrl-btn ${openMenu === "group" || groupBy !== "none" ? "active" : ""}`}
              onClick={() => setOpenMenu((cur) => (cur === "group" ? null : "group"))}
              title={t("db.groupTooltip")}
            >
              <Rows3 size={13.5} />
              {groupBy !== "none" && <span className="db-ctrl-badge">1</span>}
            </button>

            {/* 4. Layout Switcher Dropdown */}
            <button
              type="button"
              className={`db-ctrl-btn ${openMenu === "layout" ? "active" : ""}`}
              onClick={() => {
                setLayoutSearch("");
                setOpenMenu((cur) => (cur === "layout" ? null : "layout"));
              }}
              title={t("db.layoutTooltip")}
            >
              {currentLayoutIcon}
              <ChevronDown size={11} style={{ opacity: 0.7 }} />
            </button>

            {/* 5. Display / Sliders Button */}
            <button
              type="button"
              className={`db-ctrl-btn ${openMenu === "display" ? "active" : ""}`}
              onClick={() => setOpenMenu((cur) => (cur === "display" ? null : "display"))}
              title={t("db.displayTooltip")}
            >
              <SlidersHorizontal size={13.5} />
            </button>
          </div>

          <button
            type="button"
            className="btn btn-sm btn-ghost"
            style={{ height: 31, borderRadius: 10, padding: "0 9px", fontSize: 12.5 }}
            onClick={handleSaveCurrentAsQuery}
            title={t("db.saveQueryTooltip")}
          >
            <Plus size={13} /> {t("db.saveQueryBtn")}
          </button>

          {/* ===== POPOVER 1: FILTER BUILDER (Capacities "where + Filter") ===== */}
          {openMenu === "filter" && (
            <>
              <div className="popover-backdrop" onClick={() => setOpenMenu(null)} />
              <div className="filter-popover">
                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                  <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                    <span style={{ fontSize: 12.5, fontWeight: 600, color: "var(--text-primary)" }}>{t("db.filter.where")}</span>
                    <button type="button" className="btn btn-sm" style={{ height: 26, fontSize: 12 }} onClick={handleAddFilterRule}>
                      <Plus size={12} /> {t("db.filter.addBtn")}
                    </button>
                  </div>
                  {filters.length > 0 && (
                    <button
                      type="button"
                      className="btn btn-sm btn-ghost"
                      style={{ height: 24, fontSize: 11.5 }}
                      onClick={() => setFilters([])}
                    >
                      {t("common.clearAll")}
                    </button>
                  )}
                </div>

                {filters.length === 0 ? (
                  <div style={{ fontSize: 12, color: "var(--text-muted)", padding: "2px 0" }}>
                    {t("db.filter.emptyHint")}
                  </div>
                ) : (
                  filters.map((rule) => {
                    const propDef = rule.field.startsWith("prop:")
                      ? schemaCols.find((p) => p.key === rule.field.slice(5))
                      : undefined;
                    const isBoolField = ["pinned", "confidential", "has_cover"].includes(rule.field);
                    const needsVal = !isBoolField && rule.op !== "is_empty" && rule.op !== "is_not_empty";

                    return (
                      <div key={rule.id} className="filter-rule-row">
                        <select
                          className="filter-select"
                          value={rule.field}
                          onChange={(e) => {
                            const f = e.target.value;
                            setFilters((prev) =>
                              prev.map((r) =>
                                r.id === rule.id
                                  ? {
                                      ...r,
                                      field: f,
                                      op: f === "tag" || ["pinned", "confidential", "has_cover"].includes(f) ? "is" : "contains",
                                      value: f === "tag" ? bootstrap.tags[0]?.id || "" : "",
                                    }
                                  : r,
                              ),
                            );
                          }}
                        >
                          <option value="tag">{t("db.filter.field.tag")}</option>
                          <option value="title">{t("db.filter.field.title")}</option>
                          <option value="pinned">{t("db.filter.field.pinned")}</option>
                          <option value="has_cover">{t("db.filter.field.hasCover")}</option>
                          <option value="confidential">{t("db.filter.field.confidential")}</option>
                          {schemaCols.map((p) => (
                            <option key={p.key} value={`prop:${p.key}`}>
                              {propLabel(p.label)}
                            </option>
                          ))}
                        </select>

                        <select
                          className="filter-select"
                          value={rule.op}
                          onChange={(e) => {
                            const op = e.target.value as FilterRule["op"];
                            setFilters((prev) => prev.map((r) => (r.id === rule.id ? { ...r, op } : r)));
                          }}
                        >
                          {isBoolField ? (
                            <>
                              <option value="is">{t("db.filter.op.isTrue")}</option>
                              <option value="is_not">{t("db.filter.op.isFalse")}</option>
                            </>
                          ) : (
                            <>
                              <option value="is">{t("db.filter.op.is")}</option>
                              <option value="is_not">{t("db.filter.op.isNot")}</option>
                              {rule.field !== "tag" && <option value="contains">{t("db.filter.op.contains")}</option>}
                              <option value="is_empty">{t("db.filter.op.isEmpty")}</option>
                              <option value="is_not_empty">{t("db.filter.op.isNotEmpty")}</option>
                            </>
                          )}
                        </select>

                        {needsVal &&
                          (rule.field === "tag" ? (
                            <select
                              className="filter-select"
                              style={{ flex: 1 }}
                              value={rule.value}
                              onChange={(e) =>
                                setFilters((prev) =>
                                  prev.map((r) => (r.id === rule.id ? { ...r, value: e.target.value } : r)),
                                )
                              }
                            >
                              <option value="">{t("db.filter.selectTag")}</option>
                              {bootstrap.tags.map((tg) => (
                                <option key={tg.id} value={tg.id}>
                                  {tg.name}
                                </option>
                              ))}
                            </select>
                          ) : propDef?.propType === "select" || propDef?.propType === "multi_select" ? (
                            <select
                              className="filter-select"
                              style={{ flex: 1 }}
                              value={rule.value}
                              onChange={(e) =>
                                setFilters((prev) =>
                                  prev.map((r) => (r.id === rule.id ? { ...r, value: e.target.value } : r)),
                                )
                              }
                            >
                              <option value="">{t("db.filter.selectValue")}</option>
                              {propDef.options.map((opt) => (
                                <option key={opt} value={opt}>
                                  {optLabel(opt)}
                                </option>
                              ))}
                            </select>
                          ) : (
                            <input
                              className="filter-select"
                              style={{ flex: 1, minWidth: 110 }}
                              value={rule.value}
                              placeholder={t("db.filter.keywordPlaceholder")}
                              onChange={(e) =>
                                setFilters((prev) =>
                                  prev.map((r) => (r.id === rule.id ? { ...r, value: e.target.value } : r)),
                                )
                              }
                            />
                          ))}

                        <button
                          type="button"
                          className="icon-btn"
                          style={{ width: 26, height: 26 }}
                          onClick={() => setFilters((prev) => prev.filter((r) => r.id !== rule.id))}
                        >
                          <Trash2 size={13} />
                        </button>
                      </div>
                    );
                  })
                )}
              </div>
            </>
          )}

          {/* ===== POPOVER 2: SORT ===== */}
          {openMenu === "sort" && (
            <>
              <div className="popover-backdrop" onClick={() => setOpenMenu(null)} />
              <div className="floating-popover" style={{ top: 38, right: 64, width: 248 }}>
                <div className="popover-heading">{t("db.sort.heading")}</div>
                {[
                  { id: "updated_at", label: t("db.sort.updatedAt") },
                  { id: "created_at", label: t("db.sort.createdAt") },
                  { id: "title", label: t("db.sort.title") },
                  { id: "word_count", label: t("db.sort.wordCount") },
                  ...schemaCols.map((p) => ({ id: `prop:${p.key}`, label: propLabel(p.label) })),
                ].map((opt) => (
                  <button
                    key={opt.id}
                    className={`popover-item ${sortBy === opt.id ? "active" : ""}`}
                    onClick={() => setSortBy(opt.id)}
                  >
                    <span style={{ flex: 1 }}>{opt.label}</span>
                    {sortBy === opt.id && <Check size={13} />}
                  </button>
                ))}
                <div className="popover-sep" />
                <div style={{ padding: "4px 6px", display: "flex", alignItems: "center", justifyContent: "space-between" }}>
                  <span style={{ fontSize: 12, color: "var(--text-muted)" }}>{t("db.sort.order")}</span>
                  <div className="segmented">
                    <button
                      type="button"
                      className={`seg-btn ${sortDir === "desc" ? "active" : ""}`}
                      style={{ height: 22, fontSize: 11.5 }}
                      onClick={() => setSortDir("desc")}
                    >
                      {t("db.sort.desc")}
                    </button>
                    <button
                      type="button"
                      className={`seg-btn ${sortDir === "asc" ? "active" : ""}`}
                      style={{ height: 22, fontSize: 11.5 }}
                      onClick={() => setSortDir("asc")}
                    >
                      {t("db.sort.asc")}
                    </button>
                  </div>
                </div>
              </div>
            </>
          )}

          {/* ===== POPOVER 3: GROUP BY ===== */}
          {openMenu === "group" && (
            <>
              <div className="popover-backdrop" onClick={() => setOpenMenu(null)} />
              <div className="floating-popover" style={{ top: 38, right: 44, width: 230 }}>
                <div className="popover-heading">{t("db.group.heading")}</div>
                {[
                  { id: "none", label: t("db.group.none") },
                  { id: "tag", label: t("db.group.tag") },
                  { id: "month", label: t("db.group.month") },
                  { id: "pinned", label: t("db.group.pinned") },
                  ...schemaCols
                    .filter((p) => p.propType === "select" || p.propType === "multi_select")
                    .map((p) => ({ id: `prop:${p.key}`, label: propLabel(p.label) })),
                ].map((opt) => (
                  <button
                    key={opt.id}
                    className={`popover-item ${groupBy === opt.id ? "active" : ""}`}
                    onClick={() => {
                      setGroupBy(opt.id);
                      setOpenMenu(null);
                    }}
                  >
                    <span style={{ flex: 1 }}>{opt.label}</span>
                    {groupBy === opt.id && <Check size={13} />}
                  </button>
                ))}
              </div>
            </>
          )}

          {/* ===== POPOVER 4: SEARCHABLE LAYOUT SWITCHER (Exact step_67_shot_3!) ===== */}
          {openMenu === "layout" && (
            <>
              <div className="popover-backdrop" onClick={() => setOpenMenu(null)} />
              <div className="floating-popover" style={{ top: 38, right: 20, width: 214 }}>
                <div className="popover-search-box">
                  <Search size={12} style={{ color: "var(--text-muted)" }} />
                  <input
                    autoFocus
                    value={layoutSearch}
                    onChange={(e) => setLayoutSearch(e.target.value)}
                    placeholder={t("common.search")}
                  />
                </div>
                {layoutOptions
                  .filter(
                    (l) =>
                      l.label.toLowerCase().includes(layoutSearch.trim().toLowerCase()) ||
                      l.keywords.toLowerCase().includes(layoutSearch.trim().toLowerCase()),
                  )
                  .map((l) => (
                    <button
                      key={l.id}
                      className={`popover-item ${viewMode === l.id ? "active" : ""}`}
                      onClick={() => {
                        setViewMode(l.id);
                        if (objectType?.id) {
                          updateDisplayCfg({ defaultView: l.id });
                        }
                        setOpenMenu(null);
                      }}
                    >
                      {l.icon}
                      <span style={{ flex: 1 }}>{l.label}</span>
                      {viewMode === l.id && <Check size={13} />}
                    </button>
                  ))}
              </div>
            </>
          )}

          {/* ===== POPOVER 5: DISPLAY OPTIONS (Sliders) ===== */}
          {openMenu === "display" && (
            <>
              <div className="popover-backdrop" onClick={() => setOpenMenu(null)} />
              <div className="floating-popover" style={{ top: 38, right: 0, width: 264, padding: 10 }}>
                <div className="popover-heading" style={{ paddingLeft: 2 }}>{t("db.display.heading")}</div>
                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", padding: "6px 2px", fontSize: 12.5 }}>
                  <span>{t("db.display.cardSize")}</span>
                  <div className="segmented">
                    {(["sm", "md", "lg"] as const).map((sz) => (
                      <button
                        key={sz}
                        type="button"
                        className={`seg-btn ${uiCfg.cardSize === sz ? "active" : ""}`}
                        style={{ height: 22, padding: "0 7px", fontSize: 11 }}
                        onClick={() => updateDisplayCfg({ cardSize: sz })}
                      >
                        {lang === "ja"
                          ? sz === "sm"
                            ? t("settings.types.sizeSm")
                            : sz === "md"
                              ? t("settings.types.sizeMd")
                              : t("settings.types.sizeLg")
                          : sz.toUpperCase()}
                      </button>
                    ))}
                  </div>
                </div>
                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", padding: "6px 2px", fontSize: 12.5 }}>
                  <span>{t("db.display.coverFit")}</span>
                  <div className="segmented">
                    <button
                      type="button"
                      className={`seg-btn ${uiCfg.coverFit === "contain" ? "active" : ""}`}
                      style={{ height: 22, padding: "0 7px", fontSize: 11 }}
                      onClick={() => updateDisplayCfg({ coverFit: "contain" })}
                    >
                      {t("db.display.full")}
                    </button>
                    <button
                      type="button"
                      className={`seg-btn ${uiCfg.coverFit === "cover" ? "active" : ""}`}
                      style={{ height: 22, padding: "0 7px", fontSize: 11 }}
                      onClick={() => updateDisplayCfg({ coverFit: "cover" })}
                    >
                      {t("db.display.crop")}
                    </button>
                  </div>
                </div>
                <div className="popover-sep" />
                {(
                  [
                    ["cardShowCover", t("db.display.showCover")],
                    ["cardShowTags", t("db.display.showTags")],
                    ["cardShowProperties", t("db.display.showProps")],
                    ["cardShowExcerpt", t("db.display.showExcerpt")],
                  ] as const
                ).map(([k, lbl]) => (
                  <div
                    key={k}
                    style={{ display: "flex", alignItems: "center", justifyContent: "space-between", padding: "6px 2px", fontSize: 12.5 }}
                  >
                    <span>{lbl}</span>
                    <button
                      type="button"
                      className={`toggle-switch ${uiCfg[k] ? "on" : ""}`}
                      onClick={() => updateDisplayCfg({ [k]: !uiCfg[k] })}
                    />
                  </div>
                ))}
                {onConfigureType && (
                  <>
                    <div className="popover-sep" />
                    <button
                      type="button"
                      className="popover-item"
                      onClick={() => {
                        setOpenMenu(null);
                        onConfigureType();
                      }}
                    >
                      <Settings2 size={13} />
                      <span>{t("db.display.typeSettings")}</span>
                    </button>
                  </>
                )}
              </div>
            </>
          )}
        </div>
      </div>

      {/* Active Filter Chips Bar (when filters applied) */}
      {filters.length > 0 && (
        <div style={{ display: "flex", alignItems: "center", flexWrap: "wrap", gap: 6, padding: "0 24px 10px" }}>
          {filters.map((f) => {
            const fieldLabel = filterFieldLabel(f.field);
            const valLabel =
              f.field === "tag"
                ? tagMap.get(f.value)?.name || f.value
                : f.value
                  ? optLabel(f.value)
                  : "";
            return (
              <span
                key={f.id}
                className="tag-chip"
                style={{ background: "var(--bg-el-subtle)", color: "var(--text-primary)", borderColor: "var(--border-el)" }}
              >
                <span>
                  {fieldLabel} {opLabelMap[f.op]} {valLabel}
                </span>
                <X
                  size={11}
                  onClick={() => setFilters((prev) => prev.filter((r) => r.id !== f.id))}
                />
              </span>
            );
          })}
          <button
            type="button"
            className="btn btn-sm btn-ghost"
            style={{ height: 22, fontSize: 11.5 }}
            onClick={() => setFilters([])}
          >
            {t("common.clearAll")}
          </button>
        </div>
      )}

      {/* ==================== MAIN SCROLLABLE DATA BODY ==================== */}
      <div className="view-scroll">
        <div className="database-content" style={{ paddingTop: 6 }}>
          {activeSubView === "templates" && objectType ? (
            templates.length === 0 ? (
              <div className="empty-state">
                <Sparkles size={22} style={{ color: "var(--accent)", marginBottom: 4 }} />
                <div style={{ fontWeight: 650, fontSize: 14 }}>{t("db.templates.emptyTitle")}</div>
                <p style={{ margin: "4px 0 14px", maxWidth: 420, fontSize: 12.5, color: "var(--text-muted)" }}>
                  {t("db.templates.emptyDesc")}
                </p>
                {onCreateNewTemplate && (
                  <button className="btn btn-primary" onClick={onCreateNewTemplate}>
                    <Plus size={14} /> {t("settings.templates.newBtn")}
                  </button>
                )}
              </div>
            ) : (
              <div className="template-cards-grid">
                {templates.map((tpl) => {
                  const isDef = objectType.defaultTemplateId === tpl.id;
                  const badgeCol = tpl.coverColor || color;
                  const resolvedDefTitle = tpl.defaultTitle.trim()
                    ? resolveTemplateVariables(tpl.defaultTitle, lang)
                    : "";
                  const isConfirmingDel = confirmDeleteTplId === tpl.id;

                  return (
                    <div key={tpl.id} className="template-manage-card">
                      <div style={{ display: "flex", alignItems: "flex-start", gap: 9 }}>
                        <button
                          type="button"
                          className="type-icon-pill"
                          style={{
                            ...getTypeBadgeStyle(badgeCol),
                            width: 30,
                            height: 30,
                            borderRadius: 8,
                            cursor: onOpenTemplateEditor ? "pointer" : "default",
                            flexShrink: 0,
                          }}
                          onClick={() => onOpenTemplateEditor?.(tpl.id)}
                        >
                          <StudioIcon name={tpl.icon || icon} size={15} color={badgeCol} />
                        </button>
                        <div style={{ flex: 1, minWidth: 0 }}>
                          <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                            <button
                              type="button"
                              onClick={() => onOpenTemplateEditor?.(tpl.id)}
                              style={{
                                border: "none",
                                background: "none",
                                padding: 0,
                                margin: 0,
                                font: "inherit",
                                fontWeight: 650,
                                fontSize: 13.5,
                                color: "var(--text-primary)",
                                cursor: onOpenTemplateEditor ? "pointer" : "default",
                                overflow: "hidden",
                                textOverflow: "ellipsis",
                                whiteSpace: "nowrap",
                                textAlign: "left",
                              }}
                            >
                              {tpl.name}
                            </button>
                            {isDef && (
                              <span
                                className="badge-pill"
                                style={{
                                  background: "var(--warning-soft)",
                                  color: "var(--warning)",
                                  flexShrink: 0,
                                }}
                              >
                                ★ {t("template.studio.defaultBadge")}
                              </span>
                            )}
                          </div>
                          <div
                            style={{
                              fontSize: 12,
                              color: "var(--text-muted)",
                              marginTop: 2,
                              overflow: "hidden",
                              textOverflow: "ellipsis",
                              whiteSpace: "nowrap",
                            }}
                          >
                            {tpl.description ||
                              t("object.history.blocksCount", { count: tpl.blockCount })}
                          </div>
                        </div>

                        <button
                          type="button"
                          className={`icon-btn ${isDef ? "active" : ""}`}
                          style={{ width: 24, height: 24, flexShrink: 0 }}
                          title={t("settings.templates.defaultStarTip")}
                          onClick={async () => {
                            try {
                              const nextDef = isDef ? null : tpl.id;
                              await api.setDefaultTemplate(
                                bootstrap.activeSpace.id,
                                objectType.id,
                                nextDef,
                              );
                              onBootstrapRefresh?.();
                              onToast(
                                nextDef
                                  ? t("template.studio.toast.defaultSet", {
                                      name: tpl.name,
                                      type: typeName(objectType),
                                    })
                                  : t("template.studio.toast.defaultCleared", {
                                      type: typeName(objectType),
                                    }),
                                "success",
                              );
                            } catch (err) {
                              onToast(extractErrorMessage(err, lang), "error");
                            }
                          }}
                        >
                          <Star
                            size={13.5}
                            fill={isDef ? "var(--warning)" : "none"}
                            style={{ color: isDef ? "var(--warning)" : undefined }}
                          />
                        </button>
                      </div>

                      {resolvedDefTitle && (
                        <div
                          style={{
                            fontSize: 11.5,
                            padding: "4px 8px",
                            borderRadius: 6,
                            background: "var(--bg-canvas-subtle)",
                            color: "var(--text-secondary)",
                            fontFamily: "var(--font-mono)",
                            overflow: "hidden",
                            textOverflow: "ellipsis",
                            whiteSpace: "nowrap",
                          }}
                          title={tpl.defaultTitle}
                        >
                          {resolvedDefTitle}
                        </div>
                      )}

                      {tpl.tagIds.length > 0 && (
                        <div style={{ display: "flex", flexWrap: "wrap", gap: 4 }}>
                          {tpl.tagIds.slice(0, 4).map((tid) => {
                            const tg = tagMap.get(tid);
                            if (!tg) return null;
                            return (
                              <span
                                key={tid}
                                style={{
                                  fontSize: 10.5,
                                  padding: "1px 6px",
                                  borderRadius: 4.5,
                                  fontWeight: 500,
                                  ...getTagBadgeStyle(tg.color),
                                }}
                              >
                                #{tg.name}
                              </span>
                            );
                          })}
                        </div>
                      )}

                      <div
                        style={{
                          display: "flex",
                          alignItems: "center",
                          justifyContent: "space-between",
                          gap: 6,
                          marginTop: "auto",
                          paddingTop: 6,
                          borderTop: "1px solid var(--border-subtle)",
                        }}
                      >
                        <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                          {objectType.slug !== "daily_note" && (
                            <button
                              type="button"
                              className="btn btn-sm btn-primary"
                              style={{ height: 25, padding: "0 9px", fontSize: 12 }}
                              onClick={() => void handleCreateFromTemplate(tpl)}
                            >
                              <Plus size={12.5} />
                              <span>{t("db.templates.useBtn")}</span>
                            </button>
                          )}
                          {onOpenTemplateEditor && (
                            <button
                              type="button"
                              className="btn btn-sm"
                              style={{ height: 25, padding: "0 9px", fontSize: 12 }}
                              onClick={() => onOpenTemplateEditor(tpl.id)}
                            >
                              <Pencil size={11.5} />
                              <span>{t("db.templates.editBtn")}</span>
                            </button>
                          )}
                        </div>

                        <div style={{ display: "flex", alignItems: "center", gap: 3 }}>
                          {!isConfirmingDel ? (
                            <>
                              <button
                                type="button"
                                className="icon-btn"
                                style={{ width: 24, height: 24 }}
                                title={t("template.studio.duplicateBtn")}
                                onClick={async () => {
                                  try {
                                    const copy = await api.duplicateTemplate(tpl.id);
                                    onBootstrapRefresh?.();
                                    onToast(
                                      t("template.studio.toast.duplicated", { name: copy.name }),
                                      "success",
                                    );
                                  } catch (err) {
                                    onToast(extractErrorMessage(err, lang), "error");
                                  }
                                }}
                              >
                                <Copy size={12.5} />
                              </button>
                              <button
                                type="button"
                                className="icon-btn"
                                style={{ width: 24, height: 24, color: "var(--danger)" }}
                                title={t("template.studio.deleteBtn")}
                                onClick={() => setConfirmDeleteTplId(tpl.id)}
                              >
                                <Trash2 size={12.5} />
                              </button>
                            </>
                          ) : (
                            <>
                              <button
                                type="button"
                                className="btn btn-sm btn-danger"
                                style={{ height: 23, padding: "0 7px", fontSize: 11 }}
                                onClick={async () => {
                                  try {
                                    await api.deleteTemplate(tpl.id);
                                    setConfirmDeleteTplId(null);
                                    onBootstrapRefresh?.();
                                    onToast(
                                      t("db.toast.deletedTemplate", { name: tpl.name }),
                                      "info",
                                    );
                                  } catch (err) {
                                    onToast(extractErrorMessage(err, lang), "error");
                                  }
                                }}
                              >
                                {t("template.studio.confirmDeleteInline")}
                              </button>
                              <button
                                type="button"
                                className="icon-btn"
                                style={{ width: 23, height: 23 }}
                                onClick={() => setConfirmDeleteTplId(null)}
                              >
                                <X size={12} />
                              </button>
                            </>
                          )}
                        </div>
                      </div>
                    </div>
                  );
                })}

                {onCreateNewTemplate && (
                  <button
                    type="button"
                    className="template-manage-card create-new"
                    onClick={onCreateNewTemplate}
                  >
                    <Plus size={18} style={{ color: "var(--accent)" }} />
                    <div style={{ fontWeight: 650, fontSize: 13, color: "var(--text-primary)" }}>
                      {t("db.templates.createCardTitle")}
                    </div>
                    <div style={{ fontSize: 11.5, color: "var(--text-muted)" }}>
                      {t("db.templates.createCardDesc", { type: typeName(objectType) })}
                    </div>
                  </button>
                )}
              </div>
            )
          ) : loading ? (
            <div className="empty-state">{t("common.loading")}</div>
          ) : visibleItems.length === 0 ? (
            <div className="empty-state">
              <p style={{ margin: "0 0 12px" }}>{t("db.empty")}</p>
              <div style={{ display: "inline-flex", gap: 8 }}>
                {onCreateNew && (
                  <button className="btn btn-primary" onClick={onCreateNew}>
                    <Plus size={14} /> {isWeblinkType ? t("db.createFirstWeblink") : t("db.createFirstObject")}
                  </button>
                )}
                {(filters.length > 0 || search) && (
                  <button
                    className="btn"
                    onClick={() => {
                      setFilters([]);
                      setSearch("");
                    }}
                  >
                    {t("db.clearFilters")}
                  </button>
                )}
              </div>
            </div>
          ) : viewMode === "kanban" && groupedBuckets ? (
            /* Kanban Board View */
            <div className="db-kanban-grid">
              {groupedBuckets.map((bucket) => (
                <div key={bucket.key} className="db-kanban-col">
                  <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", padding: "2px 4px" }}>
                    <span
                      className="badge-pill"
                      style={
                        bucket.color
                          ? getTagBadgeStyle(bucket.color)
                          : { background: "var(--bg-el)", color: "var(--text-primary)" }
                      }
                    >
                      {bucket.label}
                    </span>
                    <span style={{ fontSize: 11.5, color: "var(--text-muted)", fontWeight: 600 }}>
                      {bucket.items.length}
                    </span>
                  </div>
                  {bucket.items.map((obj) => renderCard(obj, false))}
                </div>
              ))}
            </div>
          ) : groupedBuckets ? (
            /* Grouped Sections (Exact Capacities "Other  3" headers!) */
            <>
              {groupedBuckets.map((bucket) => {
                const isCollapsed = collapsedGroups.has(bucket.key);
                return (
                  <div key={bucket.key} className="db-group-section">
                    <button
                      type="button"
                      className="db-group-header"
                      onClick={() =>
                        setCollapsedGroups((prev) => {
                          const next = new Set(prev);
                          if (next.has(bucket.key)) next.delete(bucket.key);
                          else next.add(bucket.key);
                          return next;
                        })
                      }
                    >
                      {isCollapsed ? <ChevronRight size={13} /> : <ChevronDown size={13} />}
                      <span>{bucket.label}</span>
                      <span style={{ color: "var(--text-muted)", fontWeight: 500 }}>
                        {bucket.items.length}
                      </span>
                    </button>
                    {!isCollapsed && renderCollectionBlock(bucket.items)}
                  </div>
                );
              })}
            </>
          ) : (
            renderCollectionBlock(visibleItems)
          )}

          {/* Pagination + Capacities Subtle "+ New Object" Inline Footer */}
          {activeSubView !== "templates" && (
            <div style={{ display: "flex", alignItems: "center", gap: 10, marginTop: 14 }}>
              {!loading && visibleItems.length > 0 && onCreateNew && (
                <button
                  type="button"
                  className="btn btn-sm btn-ghost"
                  style={{ color: "var(--text-muted)", fontSize: 13 }}
                  onClick={onCreateNew}
                >
                  <Plus size={14} />
                  <span>{isWeblinkType ? t("db.newWeblinkFooter") : t("db.newObjectFooter")}</span>
                </button>
              )}
              {!loading && hasMore && (
                <button
                  type="button"
                  className="btn btn-sm"
                  disabled={loadingMore}
                  onClick={handleLoadMore}
                >
                  {loadingMore ? t("common.loading") : t("db.loadMore", { count: PAGE_SIZE })}
                </button>
              )}
            </div>
          )}
        </div>
      </div>
    </div>
  );
};
