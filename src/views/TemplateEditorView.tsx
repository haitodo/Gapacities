import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  ArrowLeft,
  Calendar,
  Check,
  CheckSquare,
  ChevronDown,
  Copy,
  Eye,
  EyeOff,
  Hash,
  ImagePlus,
  Layers,
  Link2,
  ListFilter,
  Loader2,
  Maximize2,
  Plus,
  Settings2,
  SlidersHorizontal,
  Sparkles,
  Star,
  Tag as TagIcon,
  Trash2,
  Type,
  X,
} from "lucide-react";
import { api, extractErrorMessage } from "../api/client";
import { BlockEditor, type BlockEditorHandle } from "../components/BlockEditor";
import { AVAILABLE_ICONS, CURATED_COLORS, StudioIcon } from "../components/Icon";
import { MediaImage } from "../components/MediaImage";
import { makeBlockId } from "../editor/schema";
import { useI18n } from "../i18n";
import type {
  Block,
  ObjectTemplate,
  PageLayout,
  PropertyDefinition,
  SpaceBootstrap,
} from "../types/models";
import { getLocalTodayYmd } from "../utils/dates";
import { enqueueObjectSave, registerFlushHandler } from "../utils/flushRegistry";
import { CAPACITIES_PALETTE, getTagBadgeStyle, getTypeBadgeStyle } from "../utils/palette";
import { resolveObjectTypeUiConfig, type EditorPreferences } from "../utils/preferences";
import {
  TEMPLATE_VARIABLE_PRESETS,
  hasExpandableTemplateVariables,
  resolveRelativeDateToken,
  resolveTemplateBlocksPreview,
  resolveTemplateVariables,
} from "../utils/templateVars";

interface TemplateEditorViewProps {
  templateId: string;
  bootstrap: SpaceBootstrap;
  editorPrefs?: EditorPreferences;
  onBootstrapRefresh: () => void;
  onOpenObject: (objectId: string, opts?: { newTab?: boolean; sidePanel?: boolean }) => void;
  onCreateFromTemplate?: (templateId: string) => void;
  onOpenType: (typeId: string) => void;
  onOpenTypeSettings: (typeId: string) => void;
  onOpenTemplate: (templateId: string) => void;
  onDeleted: (typeId: string) => void;
  onToast: (msg: string, kind?: "info" | "success" | "error") => void;
}

const PRIMARY_VAR_TOKENS = [
  "{{date}}",
  "{{date:YYYY/MM/DD (ddd)}}",
  "{{date:YYYY年M月D日 (ddd)}}",
  "{{time}}",
  "{{datetime}}",
  "{{tomorrow}}",
  "{{weekday}}",
  "{{week}}",
] as const;

const RELATIVE_DATE_PRESETS = [
  { token: "$today", labelKey: "template.studio.relToday" as const },
  { token: "$tomorrow", labelKey: "template.studio.relTomorrow" as const },
  { token: "$next_week", labelKey: "template.studio.relNextWeek" as const },
  { token: "$next_month", labelKey: "template.studio.relNextMonth" as const },
] as const;

type FocusTarget =
  | { kind: "editor" }
  | { kind: "title" }
  | { kind: "subtitle" }
  | { kind: "prop"; key: string };

function renderPropTypeIcon(propType: PropertyDefinition["propType"]): React.ReactNode {
  switch (propType) {
    case "date":
      return <Calendar size={12.5} style={{ flexShrink: 0, opacity: 0.75 }} />;
    case "number":
      return <Hash size={12.5} style={{ flexShrink: 0, opacity: 0.75 }} />;
    case "url":
      return <Link2 size={12.5} style={{ flexShrink: 0, opacity: 0.75 }} />;
    case "checkbox":
      return <CheckSquare size={12.5} style={{ flexShrink: 0, opacity: 0.75 }} />;
    case "rating":
      return <Star size={12.5} style={{ flexShrink: 0, opacity: 0.75 }} />;
    case "select":
    case "multi_select":
      return <ListFilter size={12.5} style={{ flexShrink: 0, opacity: 0.75 }} />;
    default:
      return <Type size={12.5} style={{ flexShrink: 0, opacity: 0.75 }} />;
  }
}

function spliceAtInputSelection(
  inputEl: HTMLInputElement,
  currentValue: string,
  inserted: string,
): { nextValue: string; nextCaret: number } {
  const start = inputEl.selectionStart ?? currentValue.length;
  const end = inputEl.selectionEnd ?? currentValue.length;
  const clampedStart = Math.max(0, Math.min(currentValue.length, start));
  const clampedEnd = Math.max(clampedStart, Math.min(currentValue.length, end));
  const nextValue =
    currentValue.slice(0, clampedStart) + inserted + currentValue.slice(clampedEnd);
  return { nextValue, nextCaret: clampedStart + inserted.length };
}

export const TemplateEditorView: React.FC<TemplateEditorViewProps> = ({
  templateId,
  bootstrap,
  editorPrefs,
  onBootstrapRefresh,
  onOpenObject,
  onCreateFromTemplate,
  onOpenType,
  onOpenTypeSettings,
  onOpenTemplate,
  onDeleted,
  onToast,
}) => {
  const { lang, t, typeName, typePlural, propLabel, optLabel, colorLabel } = useI18n();
  const [tpl, setTpl] = useState<ObjectTemplate | null>(null);
  const [loading, setLoading] = useState<boolean>(true);
  const [metaSaving, setMetaSaving] = useState<boolean>(false);
  const [blocksSaving, setBlocksSaving] = useState<boolean>(false);
  const [previewMode, setPreviewMode] = useState<boolean>(false);
  const [confirmDelete, setConfirmDelete] = useState<boolean>(false);
  const [showProperties, setShowProperties] = useState<boolean>(true);

  const [name, setName] = useState("");
  const [description, setDescription] = useState("");
  const [defaultTitle, setDefaultTitle] = useState("");
  const [subtitle, setSubtitle] = useState("");
  const [activePopover, setActivePopover] = useState<
    null | "icon" | "appearance" | "tags" | "collections" | "more_vars"
  >(null);
  const [tagSearch, setTagSearch] = useState("");
  const [colSearch, setColSearch] = useState("");

  const tplRef = useRef<ObjectTemplate | null>(null);
  const templateIdRef = useRef<string>(templateId);
  const editorRef = useRef<BlockEditorHandle | null>(null);
  const nameInputRef = useRef<HTMLInputElement | null>(null);
  const titleInputRef = useRef<HTMLInputElement | null>(null);
  const subtitleInputRef = useRef<HTMLInputElement | null>(null);
  const propInputRefs = useRef<Record<string, HTMLInputElement | null>>({});
  const lastFocusTargetRef = useRef<FocusTarget>({ kind: "editor" });

  const metaTimerRef = useRef<number | null>(null);
  const dirtyMetaRef = useRef<boolean>(false);
  const viewKeyRef = useRef<string>(`tpl_view_${Math.random().toString(36).slice(2, 8)}`);

  tplRef.current = tpl;
  templateIdRef.current = templateId;

  const draftTextRef = useRef({ name: "", description: "", defaultTitle: "", subtitle: "" });
  draftTextRef.current = { name, description, defaultTitle, subtitle };

  const objType = useMemo(
    () => (tpl ? bootstrap.objectTypes.find((ot) => ot.id === tpl.typeId) ?? null : null),
    [tpl, bootstrap.objectTypes],
  );
  const typeCfg = useMemo(() => resolveObjectTypeUiConfig(objType), [objType]);
  const isDefault = Boolean(tpl && objType?.defaultTemplateId === tpl.id);
  const saving = metaSaving || blocksSaving;

  // Load template on mount / templateId change
  useEffect(() => {
    let alive = true;
    setLoading(true);
    setPreviewMode(false);
    setConfirmDelete(false);
    setActivePopover(null);
    lastFocusTargetRef.current = { kind: "editor" };

    api
      .getTemplate(templateId)
      .then((loaded) => {
        if (!alive) return;
        tplRef.current = loaded;
        setTpl(loaded);
        setName(loaded.name);
        setDescription(loaded.description);
        setDefaultTitle(loaded.defaultTitle);
        setSubtitle(loaded.subtitle);
        dirtyMetaRef.current = false;

        // Auto-focus & select Template Name when opening a freshly created blank template
        const createdAgeMs = Date.now() - Date.parse(loaded.createdAt);
        const isBlankBody =
          loaded.blocks.length === 0 ||
          (loaded.blocks.length === 1 &&
            loaded.blocks[0].blockType === "paragraph" &&
            loaded.blocks[0].content.trim() === "");
        if (createdAgeMs >= 0 && createdAgeMs < 6000 && !loaded.defaultTitle && isBlankBody) {
          requestAnimationFrame(() => {
            if (!alive) return;
            const el = nameInputRef.current;
            if (el) {
              el.focus();
              el.select();
            }
          });
        }
      })
      .catch((err) => {
        if (alive) {
          setTpl(null);
          onToast(extractErrorMessage(err, lang), "error");
        }
      })
      .finally(() => {
        if (alive) setLoading(false);
      });
    return () => {
      alive = false;
    };
  }, [templateId, lang, onToast]);

  // Close popovers on Escape
  useEffect(() => {
    if (!activePopover && !confirmDelete) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setActivePopover(null);
        setConfirmDelete(false);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [activePopover, confirmDelete]);

  /**
   * Partial metadata patch — NEVER touches `blocks_json`, eliminating any race with `BlockEditor`.
   */
  const persistMetaPatch = useCallback(
    async (
      patch: {
        name?: string;
        description?: string;
        icon?: string;
        defaultTitle?: string;
        subtitle?: string;
        coverColor?: string | null;
        coverMediaId?: string | null;
        wideMode?: boolean;
        properties?: Record<string, unknown>;
        tagIds?: string[];
        collectionIds?: string[];
      },
      refreshBootstrap = false,
    ): Promise<void> => {
      const base = tplRef.current;
      if (!base) return;
      const targetId = base.id;
      setMetaSaving(true);

      try {
        await enqueueObjectSave(`tpl:${targetId}`, async () => {
          const live = tplRef.current?.id === targetId ? tplRef.current : base;
          const rawName = patch.name ?? draftTextRef.current.name;
          const cleanName = rawName.trim() || live.name;

          const saved = await api.updateTemplateMeta({
            id: live.id,
            name: cleanName,
            description: patch.description ?? draftTextRef.current.description,
            defaultTitle: patch.defaultTitle ?? draftTextRef.current.defaultTitle,
            subtitle: patch.subtitle ?? draftTextRef.current.subtitle,
            ...(patch.icon !== undefined ? { icon: patch.icon } : {}),
            ...(patch.coverColor !== undefined ? { coverColor: patch.coverColor } : {}),
            ...(patch.coverMediaId !== undefined ? { coverMediaId: patch.coverMediaId } : {}),
            ...(patch.wideMode !== undefined ? { wideMode: patch.wideMode } : {}),
            ...(patch.properties !== undefined ? { properties: patch.properties } : {}),
            ...(patch.tagIds !== undefined ? { tagIds: patch.tagIds } : {}),
            ...(patch.collectionIds !== undefined ? { collectionIds: patch.collectionIds } : {}),
          });

          if (templateIdRef.current === saved.id) {
            tplRef.current = saved;
            setTpl(saved);
          }
          if (refreshBootstrap) {
            onBootstrapRefresh();
          }
        });
      } finally {
        setMetaSaving(false);
      }
    },
    [onBootstrapRefresh],
  );

  const flushMetaOnly = useCallback(async () => {
    if (metaTimerRef.current !== null) {
      window.clearTimeout(metaTimerRef.current);
      metaTimerRef.current = null;
    }
    if (dirtyMetaRef.current && tplRef.current) {
      dirtyMetaRef.current = false;
      try {
        await persistMetaPatch({}, true);
      } catch (e) {
        onToast(extractErrorMessage(e, lang), "error");
      }
    }
  }, [persistMetaPatch, lang, onToast]);

  const flushAllTemplateEdits = useCallback(async () => {
    await flushMetaOnly();
    await editorRef.current?.flush();
  }, [flushMetaOnly]);

  useEffect(() => {
    const unregister = registerFlushHandler(viewKeyRef.current, flushMetaOnly);
    return () => {
      unregister();
      void flushMetaOnly();
    };
  }, [flushMetaOnly]);

  const scheduleMetaSave = useCallback(
    (refreshSummary = false) => {
      dirtyMetaRef.current = true;
      if (metaTimerRef.current !== null) {
        window.clearTimeout(metaTimerRef.current);
      }
      metaTimerRef.current = window.setTimeout(() => {
        metaTimerRef.current = null;
        dirtyMetaRef.current = false;
        void persistMetaPatch({}, refreshSummary).catch((e) =>
          onToast(extractErrorMessage(e, lang), "error"),
        );
      }, 360);
    },
    [persistMetaPatch, lang, onToast],
  );

  const handleTemplateBlocksSaved = useCallback(
    (saved: ObjectTemplate) => {
      if (templateIdRef.current === saved.id) {
        tplRef.current = saved;
        setTpl(saved);
      }
      onBootstrapRefresh();
    },
    [onBootstrapRefresh],
  );

  const editorInitialBlocks = useMemo<Block[]>(() => {
    if (!tpl) return [];
    const now = tpl.updatedAt || new Date().toISOString();
    return tpl.blocks.map((b, idx) => ({
      id: b.id || makeBlockId(),
      objectId: tpl.id,
      position: idx,
      sortKey: b.sortKey ?? undefined,
      blockType: b.blockType,
      content: b.content,
      props: b.props || {},
      createdAt: tpl.createdAt || now,
      updatedAt: now,
    }));
  }, [tpl?.id]);

  const previewBlocks = useMemo<Block[]>(() => {
    if (!tpl || !previewMode) return [];
    const nowDate = new Date();
    const nowIso = nowDate.toISOString();
    const expanded = resolveTemplateBlocksPreview(tpl.blocks, lang, nowDate);
    return expanded.map((b, idx) => ({
      id: b.id || makeBlockId(),
      objectId: tpl.id,
      position: idx,
      blockType: b.blockType,
      content: b.content,
      props: b.props || {},
      createdAt: nowIso,
      updatedAt: nowIso,
    }));
  }, [tpl, previewMode, lang]);

  const secondaryVars = useMemo(
    () =>
      TEMPLATE_VARIABLE_PRESETS.filter(
        (p) => !(PRIMARY_VAR_TOKENS as readonly string[]).includes(p.token),
      ),
    [],
  );

  if (loading) {
    return (
      <div className="empty-state" style={{ flex: 1 }}>
        <Loader2 size={20} className="spin" />
        <span>{t("template.studio.loading")}</span>
      </div>
    );
  }

  if (!tpl) {
    return (
      <div className="empty-state" style={{ flex: 1 }}>
        <span>{t("template.studio.notFound")}</span>
      </div>
    );
  }

  const accentColor = tpl.coverColor || objType?.color || "#6366F1";
  const displayTypeName = objType ? typeName(objType) : "";
  const displayTypePlural = objType ? typePlural(objType) : "";
  const pageLayout: PageLayout = objType?.layout ?? "standard";
  const effectiveWide = tpl.wideMode || (pageLayout === "standard" && typeCfg.defaultWideLayout);
  const isDailyType = objType?.slug === "daily_note";

  const resolvedTitlePreview = resolveTemplateVariables(defaultTitle, lang);
  const resolvedSubtitlePreview = resolveTemplateVariables(subtitle, lang);
  const showTitleVarPreview = !previewMode && hasExpandableTemplateVariables(defaultTitle, lang);
  const showSubtitleVarPreview = !previewMode && hasExpandableTemplateVariables(subtitle, lang);

  const handleTogglePreview = async () => {
    if (!previewMode) {
      await flushAllTemplateEdits();
      setActivePopover(null);
      setPreviewMode(true);
    } else {
      setPreviewMode(false);
    }
  };

  const handleToggleDefault = async () => {
    if (!objType) return;
    try {
      const nextDefault = isDefault ? null : tpl.id;
      await api.setDefaultTemplate(tpl.spaceId, objType.id, nextDefault);
      onBootstrapRefresh();
      onToast(
        nextDefault
          ? t("template.studio.toast.defaultSet", { name: name || tpl.name, type: displayTypeName })
          : t("template.studio.toast.defaultCleared", { type: displayTypeName }),
        "success",
      );
    } catch (e) {
      onToast(extractErrorMessage(e, lang), "error");
    }
  };

  const handleCreateObjectNow = async () => {
    try {
      await flushAllTemplateEdits();
      if (onCreateFromTemplate) {
        onCreateFromTemplate(tpl.id);
        return;
      }
      const fallbackTitle = defaultTitle.trim() ? null : t("common.untitled");
      const created = await api.createObjectFromTemplate(tpl.id, fallbackTitle, null);
      onBootstrapRefresh();
      onToast(t("db.toast.createdFromTemplate", { name: name || tpl.name }), "success");
      onOpenObject(created.object.id);
    } catch (e) {
      onToast(extractErrorMessage(e, lang), "error");
    }
  };

  const handleApplyToTodayDaily = async () => {
    try {
      await flushAllTemplateEdits();
      const today = getLocalTodayYmd();
      const day = await api.getCalendarDay(tpl.spaceId, today);
      const result = day.dailyNote
        ? await api.applyTemplateToObject({
            objectId: day.dailyNote.object.id,
            templateId: tpl.id,
            mode: "auto",
          })
        : await api.createObjectFromTemplate(tpl.id, null, today);
      onBootstrapRefresh();
      onToast(t("object.toast.templateApplied", { name: name || tpl.name }), "success");
      onOpenObject(result.object.id);
    } catch (e) {
      onToast(extractErrorMessage(e, lang), "error");
    }
  };

  const handleDuplicateTemplate = async () => {
    try {
      await flushAllTemplateEdits();
      const copy = await api.duplicateTemplate(tpl.id);
      onBootstrapRefresh();
      onToast(t("template.studio.toast.duplicated", { name: copy.name }), "success");
      onOpenTemplate(copy.id);
    } catch (e) {
      onToast(extractErrorMessage(e, lang), "error");
    }
  };

  const handleConfirmDeleteTemplate = async () => {
    try {
      const targetTypeId = tpl.typeId;
      const deletedName = name || tpl.name;
      await api.deleteTemplate(tpl.id);
      onBootstrapRefresh();
      onToast(t("db.toast.deletedTemplate", { name: deletedName }), "info");
      onDeleted(targetTypeId);
    } catch (e) {
      onToast(extractErrorMessage(e, lang), "error");
    }
  };

  const handlePropChange = (key: string, val: unknown) => {
    const nextProps = { ...(tplRef.current?.properties || tpl.properties || {}), [key]: val };
    setTpl((prev) => (prev ? { ...prev, properties: nextProps } : prev));
    void persistMetaPatch({ properties: nextProps }, false).catch((e) =>
      onToast(extractErrorMessage(e, lang), "error"),
    );
  };

  const handleInsertVariable = (token: string) => {
    if (previewMode) return;
    navigator.clipboard?.writeText(token).catch(() => {});
    const target = lastFocusTargetRef.current;

    if (target.kind === "title" && titleInputRef.current) {
      const el = titleInputRef.current;
      const { nextValue, nextCaret } = spliceAtInputSelection(el, defaultTitle, token);
      setDefaultTitle(nextValue);
      draftTextRef.current.defaultTitle = nextValue;
      scheduleMetaSave(true);
      requestAnimationFrame(() => {
        el.focus();
        el.setSelectionRange(nextCaret, nextCaret);
      });
      onToast(t("template.studio.varInserted", { token }), "info");
      return;
    }

    if (target.kind === "subtitle" && subtitleInputRef.current) {
      const el = subtitleInputRef.current;
      const { nextValue, nextCaret } = spliceAtInputSelection(el, subtitle, token);
      setSubtitle(nextValue);
      draftTextRef.current.subtitle = nextValue;
      scheduleMetaSave(true);
      requestAnimationFrame(() => {
        el.focus();
        el.setSelectionRange(nextCaret, nextCaret);
      });
      onToast(t("template.studio.varInserted", { token }), "info");
      return;
    }

    if (target.kind === "prop") {
      const el = propInputRefs.current[target.key];
      if (el) {
        const curRaw = tplRef.current?.properties?.[target.key];
        const curStr = curRaw === null || curRaw === undefined ? "" : String(curRaw);
        const { nextValue, nextCaret } = spliceAtInputSelection(el, curStr, token);
        handlePropChange(target.key, nextValue);
        requestAnimationFrame(() => {
          el.focus();
          el.setSelectionRange(nextCaret, nextCaret);
        });
        onToast(t("template.studio.varInserted", { token }), "info");
        return;
      }
    }

    editorRef.current?.insertTextAtCursor(token);
    onToast(t("template.studio.varInserted", { token }), "info");
  };

  const handlePickCoverImage = async () => {
    try {
      const ingested = await api.pickAndIngestFiles(tpl.spaceId, tpl.id, false);
      const first = ingested[0]?.asset;
      if (!first) return;
      if (first.previewKind !== "image") {
        onToast(first.previewReason || t("common.unexpectedError"), "error");
        return;
      }
      await persistMetaPatch({ coverMediaId: first.id }, true);
      onToast(t("object.toast.coverSet"), "success");
    } catch (e) {
      onToast(extractErrorMessage(e, lang), "error");
    }
  };

  const handleToggleTag = (tagId: string) => {
    if (previewMode) return;
    const exists = tpl.tagIds.includes(tagId);
    const next = exists ? tpl.tagIds.filter((id) => id !== tagId) : [...tpl.tagIds, tagId];
    setTpl((prev) => (prev ? { ...prev, tagIds: next } : prev));
    void persistMetaPatch({ tagIds: next }, true);
  };

  const handleInlineCreateTag = async (rawName: string) => {
    const clean = rawName.trim().replace(/^#/, "");
    if (!clean) return;
    const existing = bootstrap.tags.find((tg) => tg.name.toLowerCase() === clean.toLowerCase());
    if (existing) {
      if (!tpl.tagIds.includes(existing.id)) {
        handleToggleTag(existing.id);
      }
      setTagSearch("");
      return;
    }
    try {
      const color = CURATED_COLORS[bootstrap.tags.length % CURATED_COLORS.length];
      const created = await api.createTag({
        spaceId: tpl.spaceId,
        name: clean,
        color,
        description: "",
      });
      const next = [...tpl.tagIds, created.id];
      setTpl((prev) => (prev ? { ...prev, tagIds: next } : prev));
      await persistMetaPatch({ tagIds: next }, true);
      setTagSearch("");
      onToast(t("object.toast.tagCreatedAttached", { name: created.name }), "success");
    } catch (e) {
      onToast(extractErrorMessage(e, lang), "error");
    }
  };

  const handleToggleCollection = (colId: string) => {
    if (previewMode) return;
    const exists = tpl.collectionIds.includes(colId);
    const next = exists
      ? tpl.collectionIds.filter((id) => id !== colId)
      : [...tpl.collectionIds, colId];
    setTpl((prev) => (prev ? { ...prev, collectionIds: next } : prev));
    void persistMetaPatch({ collectionIds: next }, true);
  };

  const attachedTags = bootstrap.tags.filter((tg) => tpl.tagIds.includes(tg.id));
  const attachedCols = bootstrap.collections.filter((c) => tpl.collectionIds.includes(c.id));
  const filteredTags = bootstrap.tags.filter((tg) =>
    tg.name.toLowerCase().includes(tagSearch.trim().toLowerCase()),
  );
  const filteredCols = bootstrap.collections.filter((c) =>
    c.name.toLowerCase().includes(colSearch.trim().toLowerCase()),
  );

  // ---------- Blueprint Sub-Renderers (matching ObjectView layouts) ----------
  const renderCoverBanner = () => {
    if (!tpl.coverMediaId) return null;
    return (
      <div
        className={`object-cover-banner ${typeCfg.coverMode === "small" ? "small" : "wide"}`}
        style={{ marginBottom: 18 }}
      >
        <MediaImage
          mediaId={tpl.coverMediaId}
          scope={{
            spaceId: tpl.spaceId,
            ownerKind: "template",
            ownerId: tpl.id,
            assetId: tpl.coverMediaId,
          }}
          sizeClass="view2048"
          alt={name}
          style={{
            width: "100%",
            height: "100%",
            objectFit: typeCfg.coverFit === "contain" ? "contain" : "cover",
          }}
        />
      </div>
    );
  };

  const renderHeaderBlock = () => (
    <div style={{ marginBottom: 14, position: "relative" }}>
      <div className="template-blueprint-eyebrow">
        <Sparkles size={11.5} />
        <span>{t("template.studio.blueprintHint")}</span>
        {objType && (
          <span
            className="badge-pill"
            style={{ ...getTypeBadgeStyle(objType.color), height: 18, fontSize: 10.5 }}
          >
            {displayTypeName}
          </span>
        )}
      </div>

      <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
        <button
          type="button"
          className="type-icon-pill"
          disabled={previewMode}
          style={{
            ...getTypeBadgeStyle(accentColor),
            width: 34,
            height: 34,
            borderRadius: 9,
            border: "1px solid var(--border-subtle)",
            cursor: previewMode ? "default" : "pointer",
            flexShrink: 0,
          }}
          onClick={() => {
            if (!previewMode) setActivePopover((p) => (p === "icon" ? null : "icon"));
          }}
        >
          <StudioIcon name={tpl.icon || objType?.icon || "sparkles"} size={18} color={accentColor} />
        </button>

        {activePopover === "icon" && !previewMode && (
          <>
            <div className="popover-backdrop" onClick={() => setActivePopover(null)} />
            <div className="floating-popover" style={{ top: 64, left: 0, width: 272 }}>
              <div style={{ display: "flex", flexWrap: "wrap", gap: 4, padding: 4 }}>
                {AVAILABLE_ICONS.map((ic) => (
                  <button
                    key={ic}
                    type="button"
                    className={`icon-btn ${tpl.icon === ic ? "active" : ""}`}
                    onClick={() => {
                      setActivePopover(null);
                      void persistMetaPatch({ icon: ic }, true);
                    }}
                  >
                    <StudioIcon name={ic} size={15} color={accentColor} />
                  </button>
                ))}
              </div>
            </div>
          </>
        )}

        {previewMode ? (
          <div className="object-title-input" style={{ display: "flex", alignItems: "center" }}>
            {resolvedTitlePreview.trim() || (
              <span style={{ color: "var(--text-muted)" }}>{t("common.untitled")}</span>
            )}
          </div>
        ) : (
          <input
            ref={titleInputRef}
            className="object-title-input"
            value={defaultTitle}
            placeholder={t("template.studio.defaultTitlePlaceholder")}
            onFocus={() => {
              lastFocusTargetRef.current = { kind: "title" };
            }}
            onChange={(e) => {
              setDefaultTitle(e.target.value);
              scheduleMetaSave(true);
            }}
          />
        )}
      </div>

      {showTitleVarPreview && (
        <div className="template-live-preview-hint">
          <span>{t("template.studio.resolvedPreviewPrefix")}</span>
          <code>{resolvedTitlePreview}</code>
        </div>
      )}

      {previewMode ? (
        resolvedSubtitlePreview.trim() ? (
          <div className="object-subtitle-input" style={{ marginTop: 6 }}>
            {resolvedSubtitlePreview}
          </div>
        ) : null
      ) : (
        <input
          ref={subtitleInputRef}
          className="object-subtitle-input"
          style={{ marginTop: 6 }}
          value={subtitle}
          placeholder={t("template.studio.subtitlePlaceholder")}
          onFocus={() => {
            lastFocusTargetRef.current = { kind: "subtitle" };
          }}
          onChange={(e) => {
            setSubtitle(e.target.value);
            scheduleMetaSave(true);
          }}
        />
      )}

      {showSubtitleVarPreview && (
        <div className="template-live-preview-hint">
          <span>{t("template.studio.resolvedPreviewPrefix")}</span>
          <code>{resolvedSubtitlePreview}</code>
        </div>
      )}
    </div>
  );

  const renderTagsAndCollectionsRow = () => (
    <div style={{ display: "flex", alignItems: "center", flexWrap: "wrap", gap: 6, marginBottom: 14 }}>
      {attachedTags.map((tg) => (
        <span
          key={tg.id}
          className="tag-chip"
          style={{ ...getTagBadgeStyle(tg.color), cursor: previewMode ? "default" : "pointer" }}
          onClick={() => handleToggleTag(tg.id)}
          title={tg.name}
        >
          #{tg.name} {!previewMode && <X size={11} style={{ marginLeft: 2, opacity: 0.7 }} />}
        </span>
      ))}

      {!previewMode && (
        <div style={{ position: "relative" }}>
          <button
            type="button"
            className="btn btn-sm btn-ghost"
            style={{ height: 24, padding: "0 8px", fontSize: 12 }}
            onClick={() => setActivePopover((p) => (p === "tags" ? null : "tags"))}
          >
            <TagIcon size={12} /> {t("object.tags.btn")}
          </button>
          {activePopover === "tags" && (
            <>
              <div className="popover-backdrop" onClick={() => setActivePopover(null)} />
              <div className="floating-popover" style={{ top: 28, left: 0, width: 240 }}>
                <div style={{ padding: 6 }}>
                  <input
                    autoFocus
                    className="form-input"
                    style={{ height: 28, fontSize: 12 }}
                    value={tagSearch}
                    onChange={(e) => setTagSearch(e.target.value)}
                    placeholder={t("object.tags.searchPlaceholder")}
                    onKeyDown={(e) => {
                      if (e.key === "Enter" && tagSearch.trim()) {
                        e.preventDefault();
                        void handleInlineCreateTag(tagSearch);
                      }
                    }}
                  />
                </div>
                <div style={{ maxHeight: 200, overflowY: "auto" }}>
                  {filteredTags.map((tg) => {
                    const checked = tpl.tagIds.includes(tg.id);
                    return (
                      <button
                        key={tg.id}
                        type="button"
                        className={`popover-item ${checked ? "active" : ""}`}
                        onClick={() => handleToggleTag(tg.id)}
                      >
                        <span style={{ width: 8, height: 8, borderRadius: "50%", background: tg.color }} />
                        <span style={{ flex: 1 }}>#{tg.name}</span>
                        {checked && <Check size={12.5} />}
                      </button>
                    );
                  })}
                  {tagSearch.trim() &&
                    !bootstrap.tags.some(
                      (x) => x.name.toLowerCase() === tagSearch.trim().replace(/^#/, "").toLowerCase(),
                    ) && (
                      <button
                        type="button"
                        className="popover-item"
                        onClick={() => void handleInlineCreateTag(tagSearch)}
                      >
                        <Plus size={12.5} />
                        <span>
                          {t("object.tags.createAttachPrefix")}#{tagSearch.trim().replace(/^#/, "")}
                          {t("object.tags.createAttachSuffix")}
                        </span>
                      </button>
                    )}
                </div>
              </div>
            </>
          )}
        </div>
      )}

      {attachedCols.map((col) => (
        <span
          key={col.id}
          className="badge-pill"
          style={{
            background: "var(--bg-el-subtle)",
            color: "var(--text-secondary)",
            cursor: previewMode ? "default" : "pointer",
            display: "inline-flex",
            alignItems: "center",
            gap: 4,
          }}
          onClick={() => handleToggleCollection(col.id)}
        >
          <StudioIcon name={col.icon} size={11} color={col.color} />
          {col.name}
          {!previewMode && <X size={10} />}
        </span>
      ))}

      {!previewMode && (
        <div style={{ position: "relative" }}>
          <button
            type="button"
            className="btn btn-sm btn-ghost"
            style={{ height: 24, padding: "0 8px", fontSize: 12 }}
            onClick={() => setActivePopover((p) => (p === "collections" ? null : "collections"))}
          >
            <Layers size={12} /> {t("object.eyebrow.collections")}
          </button>
          {activePopover === "collections" && (
            <>
              <div className="popover-backdrop" onClick={() => setActivePopover(null)} />
              <div className="floating-popover" style={{ top: 28, left: 0, width: 236 }}>
                <div style={{ padding: 6 }}>
                  <input
                    autoFocus
                    className="form-input"
                    style={{ height: 28, fontSize: 12 }}
                    value={colSearch}
                    onChange={(e) => setColSearch(e.target.value)}
                    placeholder={t("object.eyebrow.searchColPlaceholder")}
                  />
                </div>
                <div style={{ maxHeight: 200, overflowY: "auto" }}>
                  {filteredCols.map((col) => {
                    const checked = tpl.collectionIds.includes(col.id);
                    return (
                      <button
                        key={col.id}
                        type="button"
                        className={`popover-item ${checked ? "active" : ""}`}
                        onClick={() => handleToggleCollection(col.id)}
                      >
                        <StudioIcon name={col.icon} size={12} color={col.color} />
                        <span style={{ flex: 1 }}>{col.name}</span>
                        {checked && <Check size={12.5} />}
                      </button>
                    );
                  })}
                </div>
              </div>
            </>
          )}
        </div>
      )}
    </div>
  );

  const renderProperties = (compact = false) => {
    if (!showProperties || !objType || objType.propertiesSchema.length === 0) return null;
    return (
      <div className="props-sheet" style={{ marginBottom: compact ? 8 : 18 }}>
        {objType.propertiesSchema.map((prop) => {
          const rawVal = tpl.properties?.[prop.key];
          const strVal = rawVal === null || rawVal === undefined ? "" : String(rawVal);
          const multiArr: string[] = Array.isArray(rawVal) ? rawVal.map(String) : [];
          const resolvedRelDate =
            prop.propType === "date" && strVal ? resolveRelativeDateToken(strVal) : null;
          const isDateToken = Boolean(resolvedRelDate);
          const resolvedTextProp =
            (prop.propType === "text" || prop.propType === "url") && strVal
              ? resolveTemplateVariables(strVal, lang)
              : strVal;

          return (
            <div key={prop.key} className="prop-row">
              <div className="prop-label">
                {renderPropTypeIcon(prop.propType)}
                <span>{propLabel(prop.label)}</span>
              </div>
              <div className="prop-value" style={{ position: "relative" }}>
                {prop.propType === "checkbox" ? (
                  <input
                    type="checkbox"
                    disabled={previewMode}
                    checked={Boolean(rawVal)}
                    onChange={(e) => handlePropChange(prop.key, e.target.checked)}
                    style={{ accentColor, cursor: previewMode ? "default" : "pointer" }}
                  />
                ) : prop.propType === "date" ? (
                  previewMode ? (
                    <span style={{ fontSize: 13, fontFamily: "var(--font-mono)" }}>
                      {resolvedRelDate || resolveTemplateVariables(strVal, lang) || "—"}
                    </span>
                  ) : (
                    <div className="template-rel-date-pills">
                      {RELATIVE_DATE_PRESETS.map((preset) => {
                        const active = strVal.toLowerCase() === preset.token;
                        return (
                          <button
                            key={preset.token}
                            type="button"
                            className={`template-var-chip ${active ? "active" : ""}`}
                            title={`${t("template.studio.relDateHint")}: ${preset.token}`}
                            onClick={() => handlePropChange(prop.key, active ? "" : preset.token)}
                          >
                            {t(preset.labelKey)}
                          </button>
                        );
                      })}
                      <input
                        type="date"
                        className="prop-inline-input"
                        style={{ width: 136 }}
                        value={isDateToken ? "" : strVal}
                        onChange={(e) => handlePropChange(prop.key, e.target.value)}
                      />
                      {resolvedRelDate && (
                        <span
                          style={{
                            fontSize: 11,
                            color: "var(--accent)",
                            fontFamily: "var(--font-mono)",
                          }}
                        >
                          → {resolvedRelDate}
                        </span>
                      )}
                      {strVal && (
                        <button
                          type="button"
                          className="btn btn-sm btn-ghost"
                          style={{ height: 22, padding: "0 6px", fontSize: 11 }}
                          onClick={() => handlePropChange(prop.key, "")}
                        >
                          {t("template.studio.clearDate")}
                        </button>
                      )}
                    </div>
                  )
                ) : prop.propType === "select" ? (
                  <select
                    className="prop-inline-input"
                    disabled={previewMode}
                    value={strVal}
                    onChange={(e) => handlePropChange(prop.key, e.target.value)}
                  >
                    <option value="">—</option>
                    {prop.options.map((opt) => (
                      <option key={opt} value={opt}>
                        {optLabel(opt)}
                      </option>
                    ))}
                  </select>
                ) : prop.propType === "multi_select" ? (
                  <div style={{ display: "flex", flexWrap: "wrap", gap: 4 }}>
                    {prop.options.map((opt) => {
                      const selected = multiArr.includes(opt);
                      return (
                        <button
                          key={opt}
                          type="button"
                          disabled={previewMode}
                          className={`template-var-chip ${selected ? "active" : ""}`}
                          onClick={() => {
                            const next = selected
                              ? multiArr.filter((x) => x !== opt)
                              : [...multiArr, opt];
                            handlePropChange(prop.key, next);
                          }}
                        >
                          {optLabel(opt)}
                        </button>
                      );
                    })}
                  </div>
                ) : prop.propType === "rating" ? (
                  <div style={{ display: "inline-flex", gap: 3 }}>
                    {[1, 2, 3, 4, 5].map((n) => (
                      <button
                        key={n}
                        type="button"
                        disabled={previewMode}
                        className="icon-btn"
                        style={{ width: 22, height: 22 }}
                        onClick={() => handlePropChange(prop.key, Number(rawVal) === n ? 0 : n)}
                      >
                        <Star
                          size={13}
                          fill={Number(rawVal) >= n ? "var(--warning)" : "none"}
                          style={{ color: Number(rawVal) >= n ? "var(--warning)" : "var(--text-muted)" }}
                        />
                      </button>
                    ))}
                  </div>
                ) : prop.propType === "number" ? (
                  <input
                    type="number"
                    disabled={previewMode}
                    className="prop-inline-input"
                    value={strVal}
                    placeholder="—"
                    onChange={(e) =>
                      handlePropChange(
                        prop.key,
                        e.target.value === "" ? null : Number(e.target.value),
                      )
                    }
                  />
                ) : previewMode ? (
                  <span style={{ fontSize: 13 }}>{resolvedTextProp || "—"}</span>
                ) : (
                  <div style={{ display: "flex", flexDirection: "column", width: "100%" }}>
                    <input
                      ref={(el) => {
                        propInputRefs.current[prop.key] = el;
                      }}
                      type="text"
                      className="prop-inline-input"
                      value={strVal}
                      placeholder="—"
                      onFocus={() => {
                        lastFocusTargetRef.current = { kind: "prop", key: prop.key };
                      }}
                      onChange={(e) => handlePropChange(prop.key, e.target.value)}
                    />
                    {resolvedTextProp !== strVal && (
                      <span
                        style={{
                          fontSize: 11,
                          color: "var(--accent)",
                          fontFamily: "var(--font-mono)",
                          marginTop: 2,
                        }}
                      >
                        → {resolvedTextProp}
                      </span>
                    )}
                  </div>
                )}
              </div>
            </div>
          );
        })}
      </div>
    );
  };

  const editorElement = previewMode ? (
    <BlockEditor
      key={`${tpl.id}:preview`}
      objectId={tpl.id}
      spaceId={tpl.spaceId}
      ownerKind="template"
      readOnly
      enableNativeDrop={false}
      initialBlocks={previewBlocks}
      assetRefs={tpl.assetRefs}
      objectTypes={bootstrap.objectTypes}
      tags={bootstrap.tags}
      knownObjects={bootstrap.recentObjects}
      editorPrefs={editorPrefs}
      onOpenObject={onOpenObject}
      onToast={onToast}
    />
  ) : (
    <BlockEditor
      ref={editorRef}
      key={tpl.id}
      objectId={tpl.id}
      spaceId={tpl.spaceId}
      ownerKind="template"
      initialBlocks={editorInitialBlocks}
      assetRefs={tpl.assetRefs}
      enableNativeDrop
      objectTypes={bootstrap.objectTypes}
      tags={bootstrap.tags}
      knownObjects={bootstrap.recentObjects}
      editorPrefs={editorPrefs}
      onEditorFocus={() => {
        lastFocusTargetRef.current = { kind: "editor" };
      }}
      onFocusTitle={() => {
        titleInputRef.current?.focus();
      }}
      onSavingChange={setBlocksSaving}
      onTemplateSaved={handleTemplateBlocksSaved}
      onAttachTag={(tagId) => {
        if (!tplRef.current?.tagIds.includes(tagId)) {
          handleToggleTag(tagId);
        }
      }}
      onBootstrapRefresh={onBootstrapRefresh}
      onOpenObject={onOpenObject}
      onToast={onToast}
    />
  );

  return (
    <div style={{ display: "flex", flexDirection: "column", flex: 1, minHeight: 0 }}>
      {/* ==================== ROW 1: STUDIO TOPBAR ==================== */}
      <div className="view-topbar">
        <div style={{ display: "flex", alignItems: "center", gap: 8, minWidth: 0 }}>
          {objType && (
            <button
              type="button"
              className="btn btn-sm btn-ghost"
              onClick={() => onOpenType(objType.id)}
              title={t("template.studio.backToType", { name: displayTypePlural })}
            >
              <ArrowLeft size={13.5} />
              <span
                className="type-icon-pill"
                style={{ ...getTypeBadgeStyle(objType.color), width: 18, height: 18 }}
              >
                <StudioIcon name={objType.icon} size={11} color={objType.color} />
              </span>
              <span>{displayTypePlural}</span>
            </button>
          )}
          <span className="template-studio-pill">
            <Sparkles size={12} /> {t("template.studio.badge")}
          </span>
          {isDefault && (
            <span
              className="badge-pill"
              style={{ background: "var(--warning-soft)", color: "var(--warning)" }}
            >
              ★ {t("template.studio.defaultBadge")}
            </span>
          )}
          <span
            style={{
              fontSize: 11.5,
              color: saving ? "var(--accent)" : "var(--text-muted)",
              display: "inline-flex",
              alignItems: "center",
              gap: 4,
            }}
          >
            {saving ? (
              <>
                <Loader2 size={11} className="spin" />
                {t("template.studio.savingStatus")}
              </>
            ) : (
              <>
                <Check size={11.5} />
                {t("template.studio.savedStatus")}
              </>
            )}
          </span>
        </div>

        <div style={{ display: "flex", alignItems: "center", gap: 6, flexShrink: 0, position: "relative" }}>
          <button
            type="button"
            className={`btn btn-sm ${previewMode ? "active" : ""}`}
            onClick={() => void handleTogglePreview()}
          >
            {previewMode ? <EyeOff size={13} /> : <Eye size={13} />}
            <span>
              {previewMode ? t("template.studio.previewActiveBtn") : t("template.studio.previewBtn")}
            </span>
          </button>

          <button
            type="button"
            className={`btn btn-sm ${isDefault ? "active" : ""}`}
            onClick={() => void handleToggleDefault()}
            title={t("settings.templates.defaultStarTip")}
          >
            <Star size={13} fill={isDefault ? "currentColor" : "none"} />
            <span>
              {isDefault ? t("template.studio.unsetDefaultBtn") : t("template.studio.setDefaultBtn")}
            </span>
          </button>

          {/* Appearance / Cover / Accent / Wide Popover */}
          <button
            type="button"
            className={`btn btn-sm ${activePopover === "appearance" ? "active" : ""}`}
            onClick={() =>
              setActivePopover((p) => (p === "appearance" ? null : "appearance"))
            }
            title={t("template.studio.appearanceBtn")}
          >
            <SlidersHorizontal size={13} />
            <span>{t("template.studio.appearanceBtn")}</span>
          </button>

          {activePopover === "appearance" && (
            <>
              <div className="popover-backdrop" onClick={() => setActivePopover(null)} />
              <div
                className="floating-popover topbar-popover"
                style={{ top: 34, right: 160, width: 252, padding: 8 }}
              >
                <div className="popover-heading">{t("object.settings.coverImage")}</div>
                <button
                  type="button"
                  className="popover-item"
                  onClick={() => {
                    setActivePopover(null);
                    void handlePickCoverImage();
                  }}
                >
                  <ImagePlus size={13} />
                  <span>
                    {tpl.coverMediaId
                      ? t("object.settings.changeCover")
                      : t("object.settings.setCover")}
                  </span>
                </button>
                {tpl.coverMediaId && (
                  <button
                    type="button"
                    className="popover-item"
                    style={{ color: "var(--danger)" }}
                    onClick={() => {
                      setActivePopover(null);
                      void persistMetaPatch({ coverMediaId: null }, true);
                    }}
                  >
                    <Trash2 size={13} />
                    <span>{t("object.settings.removeCover")}</span>
                  </button>
                )}

                <div className="popover-sep" />
                <div className="popover-heading">{t("object.settings.accentColor")}</div>
                <div
                  style={{
                    display: "grid",
                    gridTemplateColumns: "repeat(6, 1fr)",
                    gap: 6,
                    padding: "4px 6px 8px",
                  }}
                >
                  {CAPACITIES_PALETTE.map((c) => (
                    <button
                      key={c.key}
                      type="button"
                      title={colorLabel(c.key, c.label)}
                      onClick={() => {
                        void persistMetaPatch({ coverColor: c.hex }, true);
                      }}
                      style={{
                        width: 24,
                        height: 24,
                        borderRadius: 6,
                        background: c.hex,
                        border:
                          accentColor.toLowerCase() === c.hex.toLowerCase()
                            ? "2px solid var(--text-primary)"
                            : "none",
                        cursor: "pointer",
                      }}
                    />
                  ))}
                </div>

                {pageLayout === "standard" && (
                  <>
                    <div className="popover-sep" />
                    <div
                      style={{
                        display: "flex",
                        alignItems: "center",
                        justifyContent: "space-between",
                        padding: "6px 8px",
                        fontSize: 12.5,
                      }}
                    >
                      <span style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                        <Maximize2 size={12.5} />
                        {t("object.settings.wideLayout")}
                      </span>
                      <button
                        type="button"
                        className={`toggle-switch ${tpl.wideMode ? "on" : ""}`}
                        onClick={() => void persistMetaPatch({ wideMode: !tpl.wideMode }, true)}
                      />
                    </div>
                  </>
                )}
              </div>
            </>
          )}

          {isDailyType ? (
            <button
              type="button"
              className="btn btn-sm btn-primary"
              onClick={() => void handleApplyToTodayDaily()}
            >
              <Calendar size={13.5} />
              <span>{t("template.studio.applyDailyBtn")}</span>
            </button>
          ) : (
            <button
              type="button"
              className="btn btn-sm btn-primary"
              onClick={() => void handleCreateObjectNow()}
            >
              <Plus size={13.5} />
              <span>{t("template.studio.createObjectBtn", { name: displayTypeName })}</span>
            </button>
          )}

          {objType && (
            <button
              type="button"
              className="btn btn-sm"
              onClick={() => onOpenTypeSettings(objType.id)}
              title={t("template.studio.typeSettingsBtn")}
            >
              <Settings2 size={13} />
            </button>
          )}

          <button
            type="button"
            className="btn btn-sm"
            onClick={() => void handleDuplicateTemplate()}
            title={t("template.studio.duplicateBtn")}
          >
            <Copy size={13} />
          </button>

          {!confirmDelete ? (
            <button
              type="button"
              className="btn btn-sm"
              style={{ color: "var(--danger)" }}
              onClick={() => setConfirmDelete(true)}
              title={t("template.studio.deleteBtn")}
            >
              <Trash2 size={13} />
            </button>
          ) : (
            <div style={{ display: "inline-flex", alignItems: "center", gap: 4 }}>
              <button
                type="button"
                className="btn btn-sm btn-danger"
                onClick={() => void handleConfirmDeleteTemplate()}
              >
                {t("template.studio.confirmDeleteInline")}
              </button>
              <button
                type="button"
                className="btn btn-sm"
                onClick={() => setConfirmDelete(false)}
              >
                {t("common.cancel")}
              </button>
            </div>
          )}
        </div>
      </div>

      {/* ==================== ROW 2: STICKY STUDIO DOCK (IDENTITY + DIRECT VARIABLE INSERT) ==================== */}
      <div className="template-studio-dock">
        <div className="template-studio-identity-row">
          <div className="template-identity-field name-field">
            <span className="template-identity-label">{t("template.studio.nameLabel")}</span>
            <input
              ref={nameInputRef}
              className="template-identity-input strong"
              value={name}
              disabled={previewMode}
              placeholder={t("template.studio.namePlaceholder")}
              onChange={(e) => {
                setName(e.target.value);
                scheduleMetaSave(true);
              }}
            />
          </div>
          <div className="template-identity-field desc-field">
            <span className="template-identity-label">{t("settings.space.description")}</span>
            <input
              className="template-identity-input"
              value={description}
              disabled={previewMode}
              placeholder={t("template.studio.descPlaceholder")}
              onChange={(e) => {
                setDescription(e.target.value);
                scheduleMetaSave(true);
              }}
            />
          </div>
        </div>

        {previewMode ? (
          <div className="template-preview-banner">
            <Eye size={13.5} style={{ flexShrink: 0 }} />
            <span>{t("template.studio.previewBanner")}</span>
          </div>
        ) : (
          <div className="template-var-bar">
            <span style={{ fontSize: 11.5, color: "var(--text-muted)", fontWeight: 550 }}>
              {t("template.studio.varsInsertLabel")}
            </span>
            {PRIMARY_VAR_TOKENS.map((tok) => {
              const preset = TEMPLATE_VARIABLE_PRESETS.find((x) => x.token === tok);
              const liveVal = resolveTemplateVariables(tok, lang);
              const tipLabel = preset
                ? `${lang === "ja" ? preset.labelJa : preset.labelEn} → ${liveVal}`
                : liveVal;
              return (
                <button
                  key={tok}
                  type="button"
                  className="template-var-chip"
                  title={tipLabel}
                  onMouseDown={(e) => {
                    // Prevent stealing focus from Title / Subtitle / Property / BlockEditor!
                    e.preventDefault();
                  }}
                  onClick={() => handleInsertVariable(tok)}
                >
                  <span>{tok}</span>
                </button>
              );
            })}

            <div style={{ position: "relative" }}>
              <button
                type="button"
                className={`template-var-chip ${activePopover === "more_vars" ? "active" : ""}`}
                style={{ fontFamily: "var(--font-sans)" }}
                onMouseDown={(e) => e.preventDefault()}
                onClick={() =>
                  setActivePopover((p) => (p === "more_vars" ? null : "more_vars"))
                }
              >
                <span>{t("template.studio.moreVarsBtn")}</span>
                <ChevronDown size={11} />
              </button>

              {activePopover === "more_vars" && (
                <>
                  <div className="popover-backdrop" onClick={() => setActivePopover(null)} />
                  <div
                    className="floating-popover"
                    style={{ top: 26, right: 0, width: 288, zIndex: 120 }}
                  >
                    <div className="popover-heading">{t("editor.popover.insertVariable")}</div>
                    {secondaryVars.map((vPreset) => {
                      const liveVal = resolveTemplateVariables(vPreset.token, lang);
                      return (
                        <button
                          key={vPreset.token}
                          type="button"
                          className="popover-item"
                          onMouseDown={(e) => {
                            e.preventDefault();
                            setActivePopover(null);
                            handleInsertVariable(vPreset.token);
                          }}
                        >
                          <div style={{ flex: 1, minWidth: 0 }}>
                            <div
                              style={{
                                display: "flex",
                                alignItems: "center",
                                justifyContent: "space-between",
                                gap: 8,
                              }}
                            >
                              <code
                                style={{
                                  fontFamily: "var(--font-mono)",
                                  fontSize: 11.5,
                                  color: "var(--accent)",
                                  fontWeight: 600,
                                }}
                              >
                                {vPreset.token}
                              </code>
                              <span
                                style={{
                                  fontSize: 11,
                                  color: "var(--text-muted)",
                                  fontFamily: "var(--font-mono)",
                                }}
                              >
                                {liveVal}
                              </span>
                            </div>
                            <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                              {lang === "ja" ? vPreset.labelJa : vPreset.labelEn}
                            </div>
                          </div>
                        </button>
                      );
                    })}
                  </div>
                </>
              )}
            </div>
          </div>
        )}
      </div>

      {/* ==================== SCROLLABLE BLUEPRINT BODY (LAYOUT-FAITHFUL) ==================== */}
      <div className="view-scroll">
        {pageLayout === "index_card" ? (
          <div className="layout-index-card-bg">
            <div className="layout-index-card">
              <div className="layout-index-card-inner">
                {renderCoverBanner()}
                {renderHeaderBlock()}
                {renderTagsAndCollectionsRow()}
                {(objType?.propertiesSchema.length || 0) > 0 && (
                  <div style={{ marginBottom: 4 }}>
                    <button
                      type="button"
                      className="btn btn-sm btn-ghost"
                      style={{ fontSize: 11.5, color: "var(--text-muted)", padding: "0 4px" }}
                      onClick={() => setShowProperties((v) => !v)}
                    >
                      {showProperties ? t("object.props.collapse") : t("object.props.expand")}
                    </button>
                  </div>
                )}
                {renderProperties()}
                {editorElement}
              </div>
            </div>
          </div>
        ) : pageLayout === "profile" ? (
          <div className="layout-profile-grid">
            <aside className="profile-sidebar-card">
              <div
                className="profile-avatar-circle"
                style={{ background: accentColor, cursor: previewMode ? "default" : "pointer" }}
                onClick={() => {
                  if (!previewMode) void handlePickCoverImage();
                }}
                title={t("object.profile.avatarTooltip")}
              >
                {tpl.coverMediaId ? (
                  <MediaImage
                    mediaId={tpl.coverMediaId}
                    scope={{
                      spaceId: tpl.spaceId,
                      ownerKind: "template",
                      ownerId: tpl.id,
                      assetId: tpl.coverMediaId,
                    }}
                    alt={name}
                  />
                ) : (
                  (defaultTitle || name).trim().slice(0, 1).toUpperCase() || "?"
                )}
              </div>
              <div style={{ textAlign: "center", marginBottom: 12 }}>
                <div style={{ fontWeight: 700, fontSize: 16 }}>
                  {(previewMode ? resolvedTitlePreview : defaultTitle).trim() || name}
                </div>
                {(previewMode ? resolvedSubtitlePreview : subtitle) && (
                  <div style={{ fontSize: 12.5, color: "var(--text-secondary)", marginTop: 4 }}>
                    {previewMode ? resolvedSubtitlePreview : subtitle}
                  </div>
                )}
              </div>
              {renderTagsAndCollectionsRow()}
              {renderProperties(true)}
            </aside>
            <div>
              {renderHeaderBlock()}
              {editorElement}
            </div>
          </div>
        ) : pageLayout === "encyclopedia" ? (
          <div className="object-page-container wide">
            {renderCoverBanner()}
            <div className="layout-encyclopedia-banner">
              {renderHeaderBlock()}
              {renderTagsAndCollectionsRow()}
              {renderProperties()}
            </div>
            {editorElement}
          </div>
        ) : (
          <div className={`object-page-container ${effectiveWide ? "wide" : ""}`}>
            {renderCoverBanner()}
            {renderHeaderBlock()}
            {renderTagsAndCollectionsRow()}
            {renderProperties()}
            {editorElement}
          </div>
        )}
      </div>
    </div>
  );
};
