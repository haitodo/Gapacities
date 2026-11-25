import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  ArrowLeft,
  Calendar,
  Check,
  CheckSquare,
  Copy,
  Hash,
  ImagePlus,
  Layers,
  Link2,
  ListFilter,
  Loader2,
  Maximize2,
  Plus,
  Settings2,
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
  BlockInput,
  FileAssetSummary,
  ObjectTemplate,
  PropertyDefinition,
  SpaceBootstrap,
} from "../types/models";
import { enqueueObjectSave, registerFlushHandler } from "../utils/flushRegistry";
import { CAPACITIES_PALETTE, getTagBadgeStyle, getTypeBadgeStyle } from "../utils/palette";
import type { EditorPreferences } from "../utils/preferences";

interface TemplateEditorViewProps {
  templateId: string;
  bootstrap: SpaceBootstrap;
  editorPrefs?: EditorPreferences;
  onBootstrapRefresh: () => void;
  onOpenObject: (objectId: string, opts?: { newTab?: boolean; sidePanel?: boolean }) => void;
  onOpenType: (typeId: string) => void;
  onOpenTypeSettings: (typeId: string) => void;
  onOpenTemplate: (templateId: string) => void;
  onDeleted: (typeId: string) => void;
  onToast: (msg: string, kind?: "info" | "success" | "error") => void;
}

const VARIABLE_TOKENS = [
  "{{date}}",
  "{{date:YYYY/MM/DD (ddd)}}",
  "{{time}}",
  "{{datetime}}",
  "{{yesterday}}",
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

export const TemplateEditorView: React.FC<TemplateEditorViewProps> = ({
  templateId,
  bootstrap,
  editorPrefs,
  onBootstrapRefresh,
  onOpenObject,
  onOpenType,
  onOpenTypeSettings,
  onOpenTemplate,
  onDeleted,
  onToast,
}) => {
  const { lang, t, typeName, typePlural, propLabel, optLabel, colorLabel } = useI18n();
  const [tpl, setTpl] = useState<ObjectTemplate | null>(null);
  const [loading, setLoading] = useState<boolean>(true);
  const [saving, setSaving] = useState<boolean>(false);

  const [name, setName] = useState("");
  const [description, setDescription] = useState("");
  const [defaultTitle, setDefaultTitle] = useState("");
  const [subtitle, setSubtitle] = useState("");
  const [activePopover, setActivePopover] = useState<
    null | "icon" | "color" | "tags" | "collections" | `prop:${string}`
  >(null);
  const [tagSearch, setTagSearch] = useState("");
  const [colSearch, setColSearch] = useState("");

  const tplRef = useRef<ObjectTemplate | null>(null);
  const templateIdRef = useRef<string>(templateId);
  const editorRef = useRef<BlockEditorHandle | null>(null);
  const metaTimerRef = useRef<number | null>(null);
  const dirtyMetaRef = useRef<boolean>(false);
  const viewKeyRef = useRef<string>(`tpl_view_${Math.random().toString(36).slice(2, 8)}`);

  tplRef.current = tpl;
  templateIdRef.current = templateId;

  // Draft refs so debounced saves always read latest controlled text values
  const draftTextRef = useRef({ name: "", description: "", defaultTitle: "", subtitle: "" });
  draftTextRef.current = { name, description, defaultTitle, subtitle };

  const objType = useMemo(
    () => (tpl ? bootstrap.objectTypes.find((ot) => ot.id === tpl.typeId) ?? null : null),
    [tpl, bootstrap.objectTypes],
  );
  const isDefault = Boolean(tpl && objType?.defaultTemplateId === tpl.id);

  // Load template on mount / templateId change
  useEffect(() => {
    let alive = true;
    setLoading(true);
    setActivePopover(null);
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

  const persistPatch = useCallback(
    async (
      patch: Partial<{
        name: string;
        description: string;
        icon: string;
        defaultTitle: string;
        subtitle: string;
        coverColor: string | null;
        coverMediaId: string | null;
        wideMode: boolean;
        properties: Record<string, unknown>;
        tagIds: string[];
        collectionIds: string[];
        blocks: BlockInput[];
      }>,
      refreshBootstrap = false,
    ): Promise<Record<string, FileAssetSummary> | undefined> => {
      const base = tplRef.current;
      if (!base) return undefined;
      const targetId = base.id;
      setSaving(true);
      let nextAssetRefs: Record<string, FileAssetSummary> | undefined;

      await enqueueObjectSave(`tpl:${targetId}`, async () => {
        const live = tplRef.current?.id === targetId ? tplRef.current : base;
        const cleanName = (patch.name ?? draftTextRef.current.name).trim() || live.name;
        const saved = await api.upsertTemplate({
          id: live.id,
          spaceId: live.spaceId,
          typeId: live.typeId,
          name: cleanName,
          description: patch.description ?? draftTextRef.current.description,
          icon: patch.icon ?? live.icon,
          defaultTitle: patch.defaultTitle ?? draftTextRef.current.defaultTitle,
          subtitle: patch.subtitle ?? draftTextRef.current.subtitle,
          coverColor: patch.coverColor !== undefined ? patch.coverColor : live.coverColor,
          coverMediaId: patch.coverMediaId !== undefined ? patch.coverMediaId : live.coverMediaId,
          wideMode: patch.wideMode !== undefined ? patch.wideMode : live.wideMode,
          properties: patch.properties ?? live.properties,
          tagIds: patch.tagIds ?? live.tagIds,
          collectionIds: patch.collectionIds ?? live.collectionIds,
          blocks: patch.blocks ?? live.blocks,
          sortOrder: live.sortOrder,
        });
        nextAssetRefs = saved.assetRefs;
        if (templateIdRef.current === saved.id) {
          tplRef.current = saved;
          setTpl(saved);
        }
        if (refreshBootstrap) {
          onBootstrapRefresh();
        }
      });

      setSaving(false);
      return nextAssetRefs;
    },
    [onBootstrapRefresh],
  );

  const flushPendingMeta = useCallback(async () => {
    if (metaTimerRef.current !== null) {
      window.clearTimeout(metaTimerRef.current);
      metaTimerRef.current = null;
    }
    if (dirtyMetaRef.current && tplRef.current) {
      dirtyMetaRef.current = false;
      try {
        await persistPatch({}, true);
      } catch (e) {
        onToast(extractErrorMessage(e, lang), "error");
      }
    }
    await editorRef.current?.flush();
  }, [persistPatch, lang, onToast]);

  useEffect(() => {
    const unregister = registerFlushHandler(viewKeyRef.current, flushPendingMeta);
    return () => {
      unregister();
      void flushPendingMeta();
    };
  }, [flushPendingMeta]);

  const scheduleMetaSave = useCallback(
    (refreshSummary = false) => {
      dirtyMetaRef.current = true;
      if (metaTimerRef.current !== null) {
        window.clearTimeout(metaTimerRef.current);
      }
      metaTimerRef.current = window.setTimeout(() => {
        metaTimerRef.current = null;
        dirtyMetaRef.current = false;
        void persistPatch({}, refreshSummary).catch((e) =>
          onToast(extractErrorMessage(e, lang), "error"),
        );
      }, 400);
    },
    [persistPatch, lang, onToast],
  );

  const handleSaveTemplateBlocks = useCallback(
    async (blocks: BlockInput[]) => {
      return await persistPatch({ blocks }, true);
    },
    [persistPatch],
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
      await flushPendingMeta();
      const created = await api.createObjectFromTemplate(tpl.id, null, null);
      onBootstrapRefresh();
      onToast(t("db.toast.createdFromTemplate", { name: name || tpl.name }), "success");
      onOpenObject(created.object.id);
    } catch (e) {
      onToast(extractErrorMessage(e, lang), "error");
    }
  };

  const handleDuplicateTemplate = async () => {
    try {
      await flushPendingMeta();
      const copy = await api.duplicateTemplate(tpl.id);
      onBootstrapRefresh();
      onToast(t("template.studio.toast.duplicated", { name: copy.name }), "success");
      onOpenTemplate(copy.id);
    } catch (e) {
      onToast(extractErrorMessage(e, lang), "error");
    }
  };

  const handleDeleteTemplate = async () => {
    if (!window.confirm(t("template.studio.deleteConfirm", { name: name || tpl.name }))) {
      return;
    }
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

  const handleCopyVariable = async (token: string) => {
    try {
      await navigator.clipboard.writeText(token);
      onToast(t("template.studio.varCopied", { token }), "info");
    } catch {
      // ignore clipboard errors
    }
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
      await persistPatch({ coverMediaId: first.id }, true);
      onToast(t("object.toast.coverSet"), "success");
    } catch (e) {
      onToast(extractErrorMessage(e, lang), "error");
    }
  };

  const handlePropChange = (key: string, val: unknown) => {
    const nextProps = { ...(tpl.properties || {}), [key]: val };
    setTpl((prev) => (prev ? { ...prev, properties: nextProps } : prev));
    void persistPatch({ properties: nextProps }, false).catch((e) =>
      onToast(extractErrorMessage(e, lang), "error"),
    );
  };

  const handleToggleTag = (tagId: string) => {
    const exists = tpl.tagIds.includes(tagId);
    const next = exists ? tpl.tagIds.filter((id) => id !== tagId) : [...tpl.tagIds, tagId];
    setTpl((prev) => (prev ? { ...prev, tagIds: next } : prev));
    void persistPatch({ tagIds: next }, true);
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
      await persistPatch({ tagIds: next }, true);
      setTagSearch("");
      onToast(t("object.toast.tagCreatedAttached", { name: created.name }), "success");
    } catch (e) {
      onToast(extractErrorMessage(e, lang), "error");
    }
  };

  const handleToggleCollection = (colId: string) => {
    const exists = tpl.collectionIds.includes(colId);
    const next = exists
      ? tpl.collectionIds.filter((id) => id !== colId)
      : [...tpl.collectionIds, colId];
    setTpl((prev) => (prev ? { ...prev, collectionIds: next } : prev));
    void persistPatch({ collectionIds: next }, true);
  };

  const attachedTags = bootstrap.tags.filter((tg) => tpl.tagIds.includes(tg.id));
  const attachedCols = bootstrap.collections.filter((c) => tpl.collectionIds.includes(c.id));
  const filteredTags = bootstrap.tags.filter((tg) =>
    tg.name.toLowerCase().includes(tagSearch.trim().toLowerCase()),
  );
  const filteredCols = bootstrap.collections.filter((c) =>
    c.name.toLowerCase().includes(colSearch.trim().toLowerCase()),
  );

  return (
    <div style={{ display: "flex", flexDirection: "column", flex: 1, minHeight: 0 }}>
      {/* Topbar */}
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
              <span className="type-icon-pill" style={{ ...getTypeBadgeStyle(objType.color), width: 18, height: 18 }}>
                <StudioIcon name={objType.icon} size={11} color={objType.color} />
              </span>
              <span>{displayTypePlural}</span>
            </button>
          )}
          <span className="template-studio-pill">
            <Sparkles size={12} /> {t("template.studio.badge")}
          </span>
          {isDefault && (
            <span className="badge-pill" style={{ background: "var(--warning-soft)", color: "var(--warning)" }}>
              ★ {t("template.studio.defaultBadge")}
            </span>
          )}
          <span style={{ fontSize: 11.5, color: "var(--text-muted)" }}>
            {saving ? t("template.studio.savingStatus") : t("template.studio.savedStatus")}
          </span>
        </div>

        <div style={{ display: "flex", alignItems: "center", gap: 6, flexShrink: 0 }}>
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

          {objType?.slug !== "daily_note" && (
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
            >
              <Settings2 size={13} />
              <span>{t("template.studio.typeSettingsBtn")}</span>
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

          <button
            type="button"
            className="btn btn-sm"
            style={{ color: "var(--danger)" }}
            onClick={() => void handleDeleteTemplate()}
            title={t("template.studio.deleteBtn")}
          >
            <Trash2 size={13} />
          </button>
        </div>
      </div>

      {/* Scrollable Studio Body */}
      <div className="view-scroll">
        <div className={`object-page-container ${tpl.wideMode ? "wide" : ""}`}>
          {/* Studio Blueprint Control Card */}
          <div className="template-studio-banner">
            <div style={{ display: "grid", gridTemplateColumns: "1fr 1.2fr", gap: 10 }}>
              <div className="form-field" style={{ marginBottom: 0 }}>
                <label>{t("template.studio.nameLabel")}</label>
                <input
                  className="form-input"
                  value={name}
                  placeholder={t("template.studio.namePlaceholder")}
                  onChange={(e) => {
                    setName(e.target.value);
                    scheduleMetaSave(true);
                  }}
                />
              </div>
              <div className="form-field" style={{ marginBottom: 0 }}>
                <label>{t("settings.space.description")}</label>
                <input
                  className="form-input"
                  value={description}
                  placeholder={t("template.studio.descPlaceholder")}
                  onChange={(e) => {
                    setDescription(e.target.value);
                    scheduleMetaSave(true);
                  }}
                />
              </div>
            </div>

            {/* Dynamic Variable Helper Bar */}
            <div className="template-var-bar">
              <span style={{ fontSize: 11.5, color: "var(--text-muted)", fontWeight: 550 }}>
                {t("template.studio.varsLabel")}
              </span>
              {VARIABLE_TOKENS.map((tok) => (
                <button
                  key={tok}
                  type="button"
                  className="template-var-chip"
                  onClick={() => void handleCopyVariable(tok)}
                >
                  {tok}
                </button>
              ))}
            </div>

            {/* Cover / Accent / Wide controls */}
            <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", flexWrap: "wrap", gap: 8 }}>
              <div style={{ display: "flex", alignItems: "center", gap: 6, position: "relative" }}>
                <button
                  type="button"
                  className="btn btn-sm"
                  onClick={() => void handlePickCoverImage()}
                >
                  <ImagePlus size={13} />
                  <span>
                    {tpl.coverMediaId ? t("object.settings.changeCover") : t("object.settings.setCover")}
                  </span>
                </button>
                {tpl.coverMediaId && (
                  <button
                    type="button"
                    className="btn btn-sm btn-ghost"
                    onClick={() => void persistPatch({ coverMediaId: null }, true)}
                  >
                    <X size={13} /> {t("object.settings.removeCover")}
                  </button>
                )}

                <button
                  type="button"
                  className="btn btn-sm"
                  onClick={() => setActivePopover((p) => (p === "color" ? null : "color"))}
                >
                  <span
                    style={{
                      width: 11,
                      height: 11,
                      borderRadius: "50%",
                      background: accentColor,
                      display: "inline-block",
                    }}
                  />
                  <span>{t("object.settings.accentColor")}</span>
                </button>

                {activePopover === "color" && (
                  <>
                    <div className="popover-backdrop" onClick={() => setActivePopover(null)} />
                    <div className="floating-popover" style={{ top: 34, left: 0, width: 224 }}>
                      <div style={{ display: "grid", gridTemplateColumns: "repeat(6, 1fr)", gap: 6, padding: 6 }}>
                        {CAPACITIES_PALETTE.map((c) => (
                          <button
                            key={c.key}
                            type="button"
                            title={colorLabel(c.key, c.label)}
                            onClick={() => {
                              setActivePopover(null);
                              void persistPatch({ coverColor: c.hex }, true);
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
                    </div>
                  </>
                )}
              </div>

              <button
                type="button"
                className={`btn btn-sm ${tpl.wideMode ? "active" : ""}`}
                onClick={() => void persistPatch({ wideMode: !tpl.wideMode }, true)}
              >
                <Maximize2 size={12.5} />
                <span>{t("object.settings.wideLayout")}</span>
              </button>
            </div>
          </div>

          {/* Cover Image Preview */}
          {tpl.coverMediaId && (
            <div className="object-cover-banner wide" style={{ marginBottom: 18 }}>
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
                style={{ width: "100%", height: "100%", objectFit: "cover" }}
              />
            </div>
          )}

          {/* Header Block: Icon + Default Title + Default Subtitle */}
          <div style={{ marginBottom: 14, position: "relative" }}>
            <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
              <button
                type="button"
                className="type-icon-pill"
                style={{
                  ...getTypeBadgeStyle(accentColor),
                  width: 34,
                  height: 34,
                  borderRadius: 9,
                  border: "1px solid var(--border-subtle)",
                  cursor: "pointer",
                  flexShrink: 0,
                }}
                onClick={() => setActivePopover((p) => (p === "icon" ? null : "icon"))}
              >
                <StudioIcon name={tpl.icon || objType?.icon || "sparkles"} size={18} color={accentColor} />
              </button>

              {activePopover === "icon" && (
                <>
                  <div className="popover-backdrop" onClick={() => setActivePopover(null)} />
                  <div className="floating-popover" style={{ top: 42, left: 0, width: 272 }}>
                    <div style={{ display: "flex", flexWrap: "wrap", gap: 4, padding: 4 }}>
                      {AVAILABLE_ICONS.map((ic) => (
                        <button
                          key={ic}
                          type="button"
                          className={`icon-btn ${tpl.icon === ic ? "active" : ""}`}
                          onClick={() => {
                            setActivePopover(null);
                            void persistPatch({ icon: ic }, true);
                          }}
                        >
                          <StudioIcon name={ic} size={15} color={accentColor} />
                        </button>
                      ))}
                    </div>
                  </div>
                </>
              )}

              <input
                className="object-title-input"
                value={defaultTitle}
                placeholder={t("template.studio.defaultTitlePlaceholder")}
                onChange={(e) => {
                  setDefaultTitle(e.target.value);
                  scheduleMetaSave(true);
                }}
              />
            </div>

            <input
              className="object-subtitle-input"
              style={{ marginTop: 6 }}
              value={subtitle}
              placeholder={t("template.studio.subtitlePlaceholder")}
              onChange={(e) => {
                setSubtitle(e.target.value);
                scheduleMetaSave(true);
              }}
            />
          </div>

          {/* Default Tags & Collections Row */}
          <div style={{ display: "flex", alignItems: "center", flexWrap: "wrap", gap: 6, marginBottom: 14 }}>
            {attachedTags.map((tg) => (
              <span
                key={tg.id}
                className="tag-chip"
                style={getTagBadgeStyle(tg.color)}
                onClick={() => handleToggleTag(tg.id)}
                title={tg.name}
              >
                #{tg.name} <X size={11} style={{ marginLeft: 2, opacity: 0.7 }} />
              </span>
            ))}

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

            {attachedCols.map((col) => (
              <span
                key={col.id}
                className="badge-pill"
                style={{
                  background: "var(--bg-el-subtle)",
                  color: "var(--text-secondary)",
                  cursor: "pointer",
                  display: "inline-flex",
                  alignItems: "center",
                  gap: 4,
                }}
                onClick={() => handleToggleCollection(col.id)}
              >
                <StudioIcon name={col.icon} size={11} color={col.color} />
                {col.name}
                <X size={10} />
              </span>
            ))}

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
          </div>

          {/* Properties Editor (with Relative Date Tokens for `date` properties!) */}
          {(objType?.propertiesSchema.length || 0) > 0 && (
            <div className="props-sheet" style={{ marginBottom: 18 }}>
              {objType!.propertiesSchema.map((prop) => {
                const rawVal = tpl.properties?.[prop.key];
                const strVal = rawVal === null || rawVal === undefined ? "" : String(rawVal);
                const multiArr: string[] = Array.isArray(rawVal) ? rawVal.map(String) : [];
                const isDateToken = strVal.startsWith("$") || strVal.startsWith("@");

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
                          checked={Boolean(rawVal)}
                          onChange={(e) => handlePropChange(prop.key, e.target.checked)}
                          style={{ accentColor: accentColor, cursor: "pointer" }}
                        />
                      ) : prop.propType === "date" ? (
                        <div className="template-rel-date-pills">
                          {RELATIVE_DATE_PRESETS.map((preset) => {
                            const active = strVal.toLowerCase() === preset.token;
                            return (
                              <button
                                key={preset.token}
                                type="button"
                                className={`template-var-chip ${active ? "active" : ""}`}
                                title={`${t("template.studio.relDateHint")}: ${preset.token}`}
                                onClick={() =>
                                  handlePropChange(prop.key, active ? "" : preset.token)
                                }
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
                      ) : prop.propType === "select" ? (
                        <select
                          className="prop-inline-input"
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
                      ) : (
                        <input
                          type={prop.propType === "url" ? "url" : "text"}
                          className="prop-inline-input"
                          value={strVal}
                          placeholder="—"
                          onChange={(e) => handlePropChange(prop.key, e.target.value)}
                        />
                      )}
                    </div>
                  </div>
                );
              })}
            </div>
          )}

          {/* WYSIWYG Block Editor */}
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
            onAttachTag={(tagId) => {
              if (!tpl.tagIds.includes(tagId)) {
                handleToggleTag(tagId);
              }
            }}
            onBootstrapRefresh={onBootstrapRefresh}
            onCustomSaveBlocks={handleSaveTemplateBlocks}
            onOpenObject={onOpenObject}
            onToast={onToast}
          />
        </div>
      </div>
    </div>
  );
};
