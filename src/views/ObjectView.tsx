import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  ArrowLeftRight,
  BookmarkPlus,
  BookOpen,
  Calendar,
  Check,
  CheckSquare,
  ChevronDown,
  ChevronRight,
  Copy,
  CreditCard,
  ExternalLink,
  FileCode2,
  FileText,
  Globe,
  Hash,
  History,
  ImagePlus,
  Layers,
  Link2,
  ListFilter,
  Loader2,
  Lock,
  LockOpen,
  MoreHorizontal,
  Network,
  PanelRight,
  Paperclip,
  Pencil,
  Pin,
  Plus,
  RefreshCw,
  RotateCcw,
  Search,
  Settings2,
  SlidersHorizontal,
  Sparkles,
  Star,
  Tag as TagIcon,
  Trash2,
  Type,
  Upload,
  UserCircle2,
  X,
} from "lucide-react";
import { api, extractErrorCode, extractErrorMessage } from "../api/client";
import type {
  Block,
  BlockInput,
  FileAssetSummary,
  ObjectDetail,
  ObjectRevision,
  ObjectTemplateSummary,
  PageLayout,
  PropertyDefinition,
  SpaceBootstrap,
} from "../types/models";
import { BlockEditor, type BlockEditorHandle } from "../components/BlockEditor";
import { FileAttachmentCard, formatFileBytes } from "../components/FileAttachmentCard";
import { stripInlineFormattingToPlainText } from "../editor/serializer";
import { CURATED_COLORS, StudioIcon } from "../components/Icon";
import { MediaImage } from "../components/MediaImage";
import { isUntitledTitle, useI18n } from "../i18n";
import { getLocalTodayYmd } from "../utils/dates";
import {
  enqueueObjectSave,
  notifyObjectUpdated,
  registerFlushHandler,
  subscribeObjectUpdated,
} from "../utils/flushRegistry";
import { getTagBadgeStyle, getTypeBadgeStyle } from "../utils/palette";
import {
  resolveObjectTypeUiConfig,
  saveObjectTypeUiConfig,
  type EditorPreferences,
  type ObjectTypeUiConfig,
} from "../utils/preferences";
import {
  extractHostname,
  looksLikeUrl,
  normalizeDisplayUrl,
  parseLabeledUrl,
} from "../utils/url";

export interface ObjectDraftSpec {
  draftId: string;
  spaceId: string;
  typeId: string;
  templateId?: string;
  skipDefaultTemplate?: boolean;
  titleOverride?: string;
}

interface MaterializeOverrides {
  typeId?: string;
  title?: string;
  subtitle?: string;
  icon?: string | null;
  coverColor?: string | null;
  coverMediaId?: string | null;
  wideMode?: boolean;
  pinned?: boolean;
  properties?: Record<string, unknown>;
  tagIds?: string[];
  collectionIds?: string[];
  blocks?: BlockInput[];
}

interface ObjectViewProps {
  objectId: string | null;
  draftSpec?: ObjectDraftSpec | null;
  initialDetail?: ObjectDetail | null;
  bootstrap: SpaceBootstrap;
  passphraseEnabled: boolean;
  editorPrefs?: EditorPreferences;
  typeUiConfigVersion?: number;
  onTypeUiConfigChanged?: () => void;
  onChangeTypeLayout: (typeId: string, layout: PageLayout) => void;
  onDetailLoaded: (detail: ObjectDetail) => void;
  onMaterialized?: (draftId: string, detail: ObjectDetail) => void;
  onDiscardDraft?: (draftId: string) => void;
  onBootstrapRefresh: () => void;
  onOpenObject: (objectId: string, opts?: { newTab?: boolean; sidePanel?: boolean }) => void;
  onOpenType: (typeId: string) => void;
  onOpenTypeSettings?: (typeId: string) => void;
  onOpenTemplateEditor?: (templateId: string) => void;
  onOpenTag: (tagId: string) => void;
  onOpenLocalGraph: (objectId: string) => void;
  onOpenInSidePanel: (objectId: string) => void;
  onOpenAddWeblink?: (initialUrl?: string) => void;
  onDuplicated?: (newObjectId: string) => void;
  onDeleted: (objectId: string) => void;
  onToast: (msg: string, kind?: "info" | "success" | "error") => void;
}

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

function getHighlightAccentColor(colorName?: string | null): string {
  switch ((colorName || "").toLowerCase()) {
    case "green":
      return "#10B981";
    case "blue":
      return "#3B82F6";
    case "pink":
      return "#EC4899";
    case "gray":
      return "#64748B";
    default:
      return "#EAB308";
  }
}

function getOptionBadgeStyle(value: string): { bg: string; color: string } {
  const v = value.toLowerCase();
  if (["done", "completed", "read", "evergreen", "active"].includes(v)) {
    return { bg: "var(--success-soft)", color: "var(--success)" };
  }
  if (["high", "urgent", "blocked"].includes(v)) {
    return { bg: "var(--danger-soft)", color: "var(--danger)" };
  }
  if (["in progress", "reading", "focused", "budding", "scheduled"].includes(v)) {
    return { bg: "var(--accent-soft)", color: "var(--accent)" };
  }
  if (["medium", "unread", "planning", "review", "seedling", "energized"].includes(v)) {
    return { bg: "var(--warning-soft)", color: "var(--warning)" };
  }
  return { bg: "var(--bg-input)", color: "var(--text-secondary)" };
}

function serializeBlocksToMarkdown(
  title: string,
  subtitle: string,
  blocks: Block[],
  assetRefs?: Record<string, FileAssetSummary>,
): string {
  const lines: string[] = [`# ${title}`];
  if (subtitle.trim()) {
    lines.push("", `> ${subtitle.trim()}`);
  }
  lines.push("");
  for (const b of blocks) {
    const clean = b.content.replace(/@\[\[[^|\]]+\|([^\]]+)\]\]/g, "[[$1]]");
    const indent = "  ".repeat(Math.max(0, Number(b.props?.indent || 0)));
    switch (b.blockType) {
      case "heading1":
        lines.push(`# ${clean}`);
        break;
      case "heading2":
        lines.push(`## ${clean}`);
        break;
      case "heading3":
        lines.push(`${indent}### ${clean}`);
        break;
      case "heading4":
        lines.push(`${indent}#### ${clean}`);
        break;
      case "bullet":
        lines.push(`${indent}- ${clean}`);
        break;
      case "numbered":
        lines.push(`${indent}1. ${clean}`);
        break;
      case "todo":
        lines.push(`${indent}- [${b.props?.checked ? "x" : " "}] ${clean}`);
        break;
      case "quote":
        lines.push(`> ${clean}`);
        break;
      case "callout":
        lines.push(`> [!NOTE] ${clean}`);
        break;
      case "code":
        lines.push(`\`\`\`${String(b.props?.language || "")}`, b.content, "```");
        break;
      case "table":
        if (b.content.trim()) lines.push(b.content);
        break;
      case "divider":
        lines.push("---");
        break;
      case "attachment": {
        const aid = typeof b.props?.assetId === "string" ? b.props.assetId : "";
        const fname = (aid && assetRefs?.[aid]?.displayName) || aid || "attachment";
        lines.push(`- 📎 ${fname}`);
        break;
      }
      case "toggle":
        lines.push(`- **${clean}**`);
        if (b.props?.details) lines.push(`  ${String(b.props.details)}`);
        break;
      default:
        if (clean.trim()) lines.push(clean);
        break;
    }
  }
  return lines.join("\n").trim() + "\n";
}

export const ObjectView: React.FC<ObjectViewProps> = ({
  objectId,
  draftSpec = null,
  initialDetail,
  bootstrap,
  passphraseEnabled,
  editorPrefs,
  typeUiConfigVersion = 0,
  onTypeUiConfigChanged,
  onChangeTypeLayout,
  onDetailLoaded,
  onMaterialized,
  onDiscardDraft,
  onBootstrapRefresh,
  onOpenObject,
  onOpenType,
  onOpenTypeSettings,
  onOpenTemplateEditor,
  onOpenTag,
  onOpenLocalGraph,
  onOpenInSidePanel,
  onOpenAddWeblink,
  onDuplicated,
  onDeleted,
  onToast,
}) => {
  const { lang, locale, t, typeName, typePlural, propLabel, optLabel } = useI18n();
  const [persistedId, setPersistedId] = useState<string | null>(() => objectId);
  const [sourceTemplateId, setSourceTemplateId] = useState<string | null>(null);
  const activeObjectId = objectId ?? persistedId;
  const isDraft = activeObjectId === null && Boolean(draftSpec);
  const effectiveObjectId = activeObjectId ?? draftSpec?.draftId ?? "";

  const matchedInitial =
    activeObjectId && initialDetail && initialDetail.object.id === activeObjectId
      ? initialDetail
      : null;
  const [detail, setDetail] = useState<ObjectDetail | null>(() => matchedInitial);
  const [loading, setLoading] = useState<boolean>(() => !matchedInitial);
  const [title, setTitle] = useState(() => matchedInitial?.object.title ?? "");
  const [subtitle, setSubtitle] = useState(() => matchedInitial?.object.subtitle ?? "");

  // Popovers (mutually exclusive)
  const [activePopover, setActivePopover] = useState<
    null | "tags" | "collections" | "settings" | "more" | `prop:${string}`
  >(null);
  const [changeTypeOpen, setChangeTypeOpen] = useState(false);
  const [applyTplOpen, setApplyTplOpen] = useState(false);
  const [editorRemountKey, setEditorRemountKey] = useState(0);
  const [tagSearch, setTagSearch] = useState("");
  const [colSearch, setColSearch] = useState("");
  const [showProperties, setShowProperties] = useState(true);

  const findObjType = useCallback(
    (typeId?: string | null) =>
      typeId ? bootstrap.objectTypes.find((ot) => ot.id === typeId) ?? null : null,
    [bootstrap.objectTypes],
  );

  // Per-ObjectType UI config (DB-backed uiConfig -> local fallback)
  const [typeCfg, setTypeCfg] = useState<ObjectTypeUiConfig>(() =>
    resolveObjectTypeUiConfig(
      matchedInitial ? findObjType(matchedInitial.object.typeId) : null,
    ),
  );
  const skippedInitialFetchRef = useRef<string | null>(
    matchedInitial ? matchedInitial.object.id : null,
  );

  // Weblink hero actions
  const [refreshingMeta, setRefreshingMeta] = useState(false);
  const [copiedUrl, setCopiedUrl] = useState(false);

  // Revision History & Template Save Modals
  const [historyOpen, setHistoryOpen] = useState(false);
  const [revisions, setRevisions] = useState<ObjectRevision[]>([]);
  const [loadingRevisions, setLoadingRevisions] = useState(false);
  const [saveTplOpen, setSaveTplOpen] = useState(false);
  const [tplName, setTplName] = useState("");
  const [tplDesc, setTplDesc] = useState("");
  const [tplDefaultTitle, setTplDefaultTitle] = useState("");
  const [tplIncludeProps, setTplIncludeProps] = useState(true);
  const [tplIncludeTags, setTplIncludeTags] = useState(true);
  const [tplIncludeCover, setTplIncludeCover] = useState(true);
  const [tplSetAsDefault, setTplSetAsDefault] = useState(false);
  const [tplConfirmDeclassify, setTplConfirmDeclassify] = useState(false);

  const titleInputRef = useRef<HTMLInputElement | null>(null);
  const subtitleInputRef = useRef<HTMLInputElement | null>(null);
  const editorRef = useRef<BlockEditorHandle | null>(null);
  const titleSaveTimer = useRef<number | null>(null);
  const subtitleSaveTimer = useRef<number | null>(null);
  const propSaveTimersRef = useRef<Record<string, number>>({});
  const pendingMetaRef = useRef<{ id: string; title?: string; subtitle?: string } | null>(null);
  const pendingPropsRef = useRef<{ id: string; values: Record<string, unknown> } | null>(null);
  const [propDrafts, setPropDrafts] = useState<Record<string, string>>({});
  const detailRef = useRef<ObjectDetail | null>(detail);
  const objectIdRef = useRef<string>(effectiveObjectId);
  const persistedIdRef = useRef<string | null>(activeObjectId);
  const isDraftRef = useRef<boolean>(isDraft);
  const draftSpecRef = useRef<ObjectDraftSpec | null>(draftSpec);
  const titleRef = useRef<string>(title);
  const subtitleRef = useRef<string>(subtitle);
  const draftInitialTitleRef = useRef<string>("");
  const draftInitialSubtitleRef = useRef<string>("");
  const materializeRef = useRef<{
    draftId: string;
    promise: Promise<ObjectDetail | null>;
  } | null>(null);
  const onMaterializedRef = useRef(onMaterialized);
  const onDiscardDraftRef = useRef(onDiscardDraft);
  const loadSeqRef = useRef<number>(0);
  const editorSessionKeyRef = useRef<string>(draftSpec?.draftId ?? objectId ?? "session");
  const viewKeyRef = useRef<string>(`obj_view_${Math.random().toString(36).slice(2, 8)}`);
  detailRef.current = detail;
  objectIdRef.current = effectiveObjectId;
  persistedIdRef.current = activeObjectId;
  isDraftRef.current = isDraft;
  draftSpecRef.current = draftSpec;
  titleRef.current = title;
  subtitleRef.current = subtitle;
  onMaterializedRef.current = onMaterialized;
  onDiscardDraftRef.current = onDiscardDraft;

  const clearPendingMetaTimers = useCallback(() => {
    if (titleSaveTimer.current) {
      window.clearTimeout(titleSaveTimer.current);
      titleSaveTimer.current = null;
    }
    if (subtitleSaveTimer.current) {
      window.clearTimeout(subtitleSaveTimer.current);
      subtitleSaveTimer.current = null;
    }
    for (const timerId of Object.values(propSaveTimersRef.current)) {
      window.clearTimeout(timerId);
    }
    propSaveTimersRef.current = {};
  }, []);

  const ensureMaterialized = useCallback(
    async (overrides?: MaterializeOverrides, silentSync = false): Promise<ObjectDetail | null> => {
      if (persistedIdRef.current && detailRef.current?.object.id === persistedIdRef.current) {
        return detailRef.current;
      }
      const spec = draftSpecRef.current;
      const curDetail = detailRef.current;
      if (!spec || !curDetail) return null;
      const draftId = spec.draftId;

      if (materializeRef.current?.draftId === draftId) {
        return materializeRef.current.promise;
      }

      const curObj = curDetail.object;
      const pendingMeta = pendingMetaRef.current?.id === draftId ? pendingMetaRef.current : null;
      const pendingProps =
        pendingPropsRef.current?.id === draftId ? pendingPropsRef.current.values : null;

      const rawTitle =
        overrides?.title !== undefined
          ? overrides.title
          : pendingMeta?.title !== undefined
            ? pendingMeta.title
            : titleRef.current;
      const finalTitle = rawTitle.trim() ? rawTitle.trim() : t("common.untitled");
      const finalSubtitle =
        overrides?.subtitle !== undefined
          ? overrides.subtitle
          : pendingMeta?.subtitle !== undefined
            ? pendingMeta.subtitle
            : subtitleRef.current;
      const finalProperties =
        overrides?.properties !== undefined
          ? overrides.properties
          : pendingProps && Object.keys(pendingProps).length > 0
            ? { ...(curObj.properties || {}), ...pendingProps }
            : curObj.properties || {};
      const finalBlocks: BlockInput[] =
        overrides?.blocks ??
        editorRef.current?.getCurrentBlocks() ??
        curDetail.blocks.map((b) => ({
          id: b.id,
          sortKey: b.sortKey ?? null,
          blockType: b.blockType,
          content: b.content,
          props: b.props || {},
        }));

      const finalTypeId = overrides?.typeId ?? curObj.typeId;
      const finalIcon = overrides?.icon !== undefined ? overrides.icon : curObj.icon;
      const finalCoverColor =
        overrides?.coverColor !== undefined ? overrides.coverColor : curObj.coverColor;
      const finalCoverMediaId =
        overrides?.coverMediaId !== undefined ? overrides.coverMediaId : curObj.coverMediaId;
      const finalWideMode = overrides?.wideMode ?? curObj.wideMode;
      const finalPinned = overrides?.pinned ?? curObj.pinned;
      const finalTagIds = overrides?.tagIds ?? curObj.tagIds;
      const finalCollectionIds = overrides?.collectionIds ?? curObj.collectionIds;

      const work = (async (): Promise<ObjectDetail | null> => {
        try {
          const created = await api.createObject(
            {
              spaceId: curObj.spaceId,
              typeId: finalTypeId,
              title: finalTitle,
              subtitle: finalSubtitle,
              icon: finalIcon ?? undefined,
              coverColor: finalCoverColor ?? undefined,
              coverMediaId: finalCoverMediaId ?? undefined,
              dailyDate: curObj.dailyDate ?? undefined,
              properties: finalProperties,
              tagIds: finalTagIds,
              collectionIds: finalCollectionIds,
              initialBlocks: finalBlocks,
            },
            {
              skipDefaultTemplate: true,
              wideMode: finalWideMode,
              pinned: finalPinned,
            },
          );

          persistedIdRef.current = created.object.id;
          isDraftRef.current = false;
          objectIdRef.current = created.object.id;
          detailRef.current = created;
          setPersistedId(created.object.id);
          setSourceTemplateId(null);
          setDetail(created);
          if (!silentSync) {
            setTitle(created.object.title);
            setSubtitle(created.object.subtitle);
          }
          setTypeCfg(resolveObjectTypeUiConfig(findObjType(created.object.typeId)));

          // Preserve any newer keystrokes typed while createObject was in flight, rebinding their target ID
          if (pendingMetaRef.current?.id === draftId) {
            const nextPending: { id: string; title?: string; subtitle?: string } = {
              id: created.object.id,
            };
            if (
              pendingMetaRef.current.title !== undefined &&
              pendingMetaRef.current.title !== rawTitle
            ) {
              nextPending.title = pendingMetaRef.current.title;
            }
            if (
              pendingMetaRef.current.subtitle !== undefined &&
              pendingMetaRef.current.subtitle !== finalSubtitle
            ) {
              nextPending.subtitle = pendingMetaRef.current.subtitle;
            }
            pendingMetaRef.current =
              nextPending.title !== undefined || nextPending.subtitle !== undefined
                ? nextPending
                : null;
          }
          if (pendingPropsRef.current?.id === draftId) {
            pendingPropsRef.current = null;
          }

          onMaterializedRef.current?.(draftId, created);
          onDetailLoaded(created);
          notifyObjectUpdated(created);
          onBootstrapRefresh();
          return created;
        } catch (e) {
          onToast(extractErrorMessage(e, lang), "error");
          return null;
        } finally {
          if (materializeRef.current?.draftId === draftId) {
            materializeRef.current = null;
          }
        }
      })();

      materializeRef.current = { draftId, promise: work };
      return work;
    },
    [findObjType, lang, onBootstrapRefresh, onDetailLoaded, onToast, t],
  );

  const flushPendingMeta = useCallback(async () => {
    clearPendingMetaTimers();

    const pending = pendingMetaRef.current;
    const pendingProps = pendingPropsRef.current;
    pendingMetaRef.current = null;
    pendingPropsRef.current = null;
    if (!pending && !pendingProps) return;

    const targetId = pending?.id ?? pendingProps!.id;
    const isTargetDraft =
      isDraftRef.current && draftSpecRef.current?.draftId === targetId;

    if (isTargetDraft) {
      const titleChanged =
        pending?.title !== undefined &&
        pending.title.trim() !== draftInitialTitleRef.current.trim();
      const subtitleChanged =
        pending?.subtitle !== undefined &&
        pending.subtitle !== draftInitialSubtitleRef.current;
      const propsChanged = Boolean(
        pendingProps && Object.keys(pendingProps.values).length > 0,
      );
      if (!titleChanged && !subtitleChanged && !propsChanged) {
        return;
      }
      await ensureMaterialized(
        {
          ...(titleChanged ? { title: pending!.title } : {}),
          ...(subtitleChanged ? { subtitle: pending!.subtitle } : {}),
          ...(propsChanged
            ? {
                properties: {
                  ...(detailRef.current?.object.properties || {}),
                  ...pendingProps!.values,
                },
              }
            : {}),
        },
        true,
      );
      return;
    }

    await enqueueObjectSave(targetId, async () => {
      try {
        const liveDetail = detailRef.current?.object.id === targetId ? detailRef.current : null;
        const expectedRevision = liveDetail?.object.revision;
        const mergedProps =
          pendingProps && pendingProps.id === targetId && Object.keys(pendingProps.values).length > 0
            ? { ...(liveDetail?.object.properties || {}), ...pendingProps.values }
            : undefined;
        const updated = await api.updateObjectMeta({
          id: targetId,
          expectedRevision,
          ...(pending?.title !== undefined ? { title: pending.title || t("common.untitled") } : {}),
          ...(pending?.subtitle !== undefined ? { subtitle: pending.subtitle } : {}),
          ...(mergedProps ? { properties: mergedProps } : {}),
        });
        if (detailRef.current?.object.id === updated.object.id && objectIdRef.current === updated.object.id) {
          detailRef.current = updated;
          setDetail(updated);
          onDetailLoaded(updated);
        }
        notifyObjectUpdated(updated);
        onBootstrapRefresh();
      } catch {
        // ignore on teardown
      }
    });
  }, [clearPendingMetaTimers, ensureMaterialized, onDetailLoaded, onBootstrapRefresh, t]);

  useEffect(() => {
    return registerFlushHandler(viewKeyRef.current, flushPendingMeta);
  }, [flushPendingMeta]);

  // Close popovers on Escape
  useEffect(() => {
    if (!activePopover) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setActivePopover(null);
        setChangeTypeOpen(false);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [activePopover]);

  const load = useCallback(async (overrideId?: string) => {
    const targetId = overrideId ?? persistedIdRef.current;
    if (!targetId) return;
    const seq = ++loadSeqRef.current;
    setLoading(true);
    setActivePopover(null);
    setChangeTypeOpen(false);
    setHistoryOpen(false);
    setSaveTplOpen(false);
    setPropDrafts({});
    try {
      const d = await api.getObjectDetail(targetId);
      if (loadSeqRef.current !== seq || objectIdRef.current !== targetId) return;
      detailRef.current = d;
      setSourceTemplateId(null);
      setDetail(d);
      setTitle(d.object.title);
      setSubtitle(d.object.subtitle);
      setTypeCfg(resolveObjectTypeUiConfig(findObjType(d.object.typeId)));
      onDetailLoaded(d);

      // Capacities behavior: Newly created Untitled objects (including freshly instantiated template pages)
      // auto-focus & select Title so you can type right away!
      const createdAgeMs = Date.now() - Date.parse(d.object.createdAt);
      const isFreshlyCreated =
        d.object.wordCount === 0 ||
        (d.object.revision === 1 && createdAgeMs >= 0 && createdAgeMs < 10_000);
      if (isUntitledTitle(d.object.title) && isFreshlyCreated) {
        requestAnimationFrame(() => {
          if (objectIdRef.current !== targetId) return;
          const el = titleInputRef.current;
          if (el) {
            el.focus();
            el.select();
          }
        });
      }
    } catch (e) {
      if (loadSeqRef.current === seq && objectIdRef.current === targetId) {
        onToast(extractErrorMessage(e, lang), "error");
      }
    } finally {
      if (loadSeqRef.current === seq && objectIdRef.current === targetId) {
        setLoading(false);
      }
    }
  }, [findObjType, onDetailLoaded, onToast, lang]);

  const loadDraft = useCallback(
    async (spec: ObjectDraftSpec) => {
      const seq = ++loadSeqRef.current;
      const targetId = spec.draftId;
      setLoading(true);
      setActivePopover(null);
      setChangeTypeOpen(false);
      setHistoryOpen(false);
      setSaveTplOpen(false);
      setPropDrafts({});
      try {
        const preview = await api.previewObjectDraft({
          spaceId: spec.spaceId,
          typeId: spec.typeId,
          templateId: spec.templateId ?? null,
          skipDefaultTemplate: Boolean(spec.skipDefaultTemplate),
          titleOverride: spec.titleOverride ?? null,
        });
        if (loadSeqRef.current !== seq || objectIdRef.current !== targetId) return;
        const draftDetail: ObjectDetail = {
          ...preview.detail,
          object: {
            ...preview.detail.object,
            id: targetId,
          },
          blocks: preview.detail.blocks.map((b) => ({
            ...b,
            objectId: targetId,
          })),
        };
        detailRef.current = draftDetail;
        draftInitialTitleRef.current = draftDetail.object.title;
        draftInitialSubtitleRef.current = draftDetail.object.subtitle;
        setSourceTemplateId(preview.sourceTemplateId);
        setDetail(draftDetail);
        setTitle(draftDetail.object.title);
        setSubtitle(draftDetail.object.subtitle);
        setTypeCfg(resolveObjectTypeUiConfig(findObjType(draftDetail.object.typeId)));

        requestAnimationFrame(() => {
          if (objectIdRef.current !== targetId) return;
          const el = titleInputRef.current;
          if (el) {
            el.focus();
            if (draftDetail.object.title) {
              el.select();
            }
          }
        });
      } catch (e) {
        if (loadSeqRef.current === seq && objectIdRef.current === targetId) {
          onToast(extractErrorMessage(e, lang), "error");
        }
      } finally {
        if (loadSeqRef.current === seq && objectIdRef.current === targetId) {
          setLoading(false);
        }
      }
    },
    [findObjType, lang, onToast],
  );

  useEffect(() => {
    if (objectId) {
      // Seamless promotion from draft -> persisted object within the same mounted ObjectView:
      // already hydrated in memory, so skip refetching to preserve live caret/IME/state!
      if (persistedIdRef.current === objectId && detailRef.current?.object.id === objectId) {
        setPersistedId(objectId);
        return () => {
          void flushPendingMeta();
        };
      }
      setPersistedId(objectId);
      persistedIdRef.current = objectId;
      isDraftRef.current = false;
      objectIdRef.current = objectId;
      if (skippedInitialFetchRef.current === objectId && detailRef.current?.object.id === objectId) {
        skippedInitialFetchRef.current = null;
        onDetailLoaded(detailRef.current);
        return () => {
          void flushPendingMeta();
        };
      }
      void load(objectId);
      return () => {
        void flushPendingMeta();
      };
    }

    if (draftSpec) {
      setPersistedId(null);
      persistedIdRef.current = null;
      isDraftRef.current = true;
      objectIdRef.current = draftSpec.draftId;
      void loadDraft(draftSpec);
      return () => {
        void flushPendingMeta();
      };
    }
  }, [objectId, draftSpec?.draftId]);

  // Live cross-pane & remote-sync update: refresh revision, metadata, and idle editor blocks
  useEffect(() => {
    if (!activeObjectId) return;
    return subscribeObjectUpdated((updated) => {
      if (updated.object.id !== activeObjectId) return;
      const prev = detailRef.current;
      if (prev && updated.object.revision <= prev.object.revision) {
        return;
      }
      const blocksChanged =
        !prev ||
        prev.blocks.length !== updated.blocks.length ||
        updated.blocks.some((b, idx) => {
          const pb = prev.blocks[idx];
          return (
            !pb ||
            pb.id !== b.id ||
            pb.blockType !== b.blockType ||
            pb.content !== b.content ||
            JSON.stringify(pb.props) !== JSON.stringify(b.props)
          );
        });
      detailRef.current = updated;
      setDetail(updated);
      if (!pendingMetaRef.current?.title) {
        setTitle(updated.object.title);
      }
      if (!pendingMetaRef.current?.subtitle) {
        setSubtitle(updated.object.subtitle);
      }
      if (blocksChanged && !document.activeElement?.closest(".block-editor")) {
        setEditorRemountKey((k) => k + 1);
      }
      onDetailLoaded(updated);
    });
  }, [activeObjectId, onDetailLoaded]);

  useEffect(() => {
    if (detail) {
      setTypeCfg(resolveObjectTypeUiConfig(findObjType(detail.object.typeId)));
    }
  }, [detail?.object.typeId, detail?.object.typeSlug, findObjType, typeUiConfigVersion]);

  const updateMeta = useCallback(
    async (patch: Parameters<typeof api.updateObjectMeta>[0], silentSync = false) => {
      if (isDraftRef.current && draftSpecRef.current) {
        const currentDraftId = draftSpecRef.current.draftId;
        const alreadyInFlight = materializeRef.current?.draftId === currentDraftId;
        if (!alreadyInFlight) {
          return ensureMaterialized(
            {
              typeId: patch.typeId,
              title: patch.title,
              subtitle: patch.subtitle,
              icon: patch.icon,
              coverColor: patch.coverColor,
              coverMediaId: patch.coverMediaId,
              wideMode: patch.wideMode,
              pinned: patch.pinned,
              properties: patch.properties,
              tagIds: patch.tagIds,
              collectionIds: patch.collectionIds,
            },
            silentSync,
          );
        }
        // Another operation (e.g. editor block save) is already materializing this draft;
        // await its real ID and then apply this metadata patch on top!
        const created = await ensureMaterialized(undefined, true);
        if (!created) return null;
        patch = { ...patch, id: created.object.id };
      }

      const targetId = persistedIdRef.current ?? patch.id;
      return enqueueObjectSave(targetId, async () => {
        try {
          const liveRev =
            detailRef.current?.object.id === targetId
              ? detailRef.current.object.revision
              : undefined;
          const updated = await api.updateObjectMeta({
            expectedRevision: liveRev,
            ...patch,
            id: targetId,
          });
          if (objectIdRef.current === updated.object.id) {
            detailRef.current = updated;
            setDetail(updated);
            if (!silentSync) {
              setTitle(updated.object.title);
              setSubtitle(updated.object.subtitle);
            }
            setTypeCfg(resolveObjectTypeUiConfig(findObjType(updated.object.typeId)));
            onDetailLoaded(updated);
          }
          notifyObjectUpdated(updated);
          onBootstrapRefresh();
          return updated;
        } catch (e) {
          if (extractErrorCode(e) === "CONFLICT") {
            onToast(extractErrorMessage(e, lang), "error");
            if (objectIdRef.current === targetId) void load(targetId);
          } else {
            onToast(extractErrorMessage(e, lang), "error");
          }
          return null;
        }
      });
    },
    [ensureMaterialized, findObjType, onDetailLoaded, onBootstrapRefresh, onToast, lang, load],
  );

  // Stable callbacks & memoized lists for BlockEditor
  const handleEditorEnsurePersisted = useCallback(
    (blocks: BlockInput[]) => ensureMaterialized({ blocks }, true),
    [ensureMaterialized],
  );

  const handleEditorSaved = useCallback(
    (d: ObjectDetail) => {
      if (objectIdRef.current !== d.object.id) return;
      detailRef.current = d;
      setDetail(d);
      onDetailLoaded(d);
    },
    [onDetailLoaded],
  );

  const handleEditorConflict = useCallback(() => {
    void load();
  }, [load]);

  const handleFocusTitleFromEditor = useCallback(() => {
    titleInputRef.current?.focus();
  }, []);

  const handleAttachTagFromEditor = useCallback(
    (tagId: string) => {
      const cur = detailRef.current?.object;
      if (!cur || cur.tagIds.includes(tagId)) return;
      void updateMeta({ id: cur.id, tagIds: [...cur.tagIds, tagId] });
    },
    [updateMeta],
  );

  const handleAttachTagsFromEditor = useCallback(
    (tagIds: string[]) => {
      const cur = detailRef.current?.object;
      if (!cur || tagIds.length === 0) return;
      const merged = Array.from(new Set([...cur.tagIds, ...tagIds]));
      if (merged.length === cur.tagIds.length) return;
      void updateMeta({ id: cur.id, tagIds: merged });
    },
    [updateMeta],
  );

  const knownObjectsForEditor = useMemo(
    () => [
      ...(detail?.outgoingLinks ?? []),
      ...bootstrap.pinnedObjects,
      ...bootstrap.recentObjects,
    ],
    [detail?.outgoingLinks, bootstrap.pinnedObjects, bootstrap.recentObjects],
  );

  if (loading && !detail) {
    return (
      <div className="empty-state">
        <p>{t("object.loading")}</p>
      </div>
    );
  }
  if (!detail) {
    return (
      <div className="empty-state">
        <p>{t("object.notFound")}</p>
      </div>
    );
  }

  const obj = detail.object;
  const objType = bootstrap.objectTypes.find((ot) => ot.id === obj.typeId);
  const displayTypeName = objType ? typeName(objType) : typeName(obj.typeName, obj.typeSlug);
  const displayTypePlural = objType ? typePlural(objType) : displayTypeName;
  const accentColor = obj.coverColor || obj.typeColor;
  const isWeblink = obj.typeSlug === "weblink";
  const isHighlight = obj.typeSlug === "highlight";
  const sourceObjectId =
    typeof obj.properties?.sourceObjectId === "string" && obj.properties.sourceObjectId.trim()
      ? obj.properties.sourceObjectId.trim()
      : null;
  const sourceUrl =
    typeof obj.properties?.sourceUrl === "string" && obj.properties.sourceUrl.trim()
      ? obj.properties.sourceUrl.trim()
      : "";
  const sourceTitle =
    typeof obj.properties?.sourceTitle === "string" && obj.properties.sourceTitle.trim()
      ? obj.properties.sourceTitle.trim()
      : sourceUrl
        ? extractHostname(sourceUrl)
        : "";
  const highlightColorName =
    typeof obj.properties?.highlightColor === "string" ? obj.properties.highlightColor : null;
  const highlightAccent = getHighlightAccentColor(highlightColorName);
  const primaryFileAsset: FileAssetSummary | null = (() => {
    const refs = detail.assetRefs || {};
    if (refs["primary_file"]) return refs["primary_file"];
    const propAssetId =
      typeof obj.properties?.primaryAssetId === "string"
        ? obj.properties.primaryAssetId
        : typeof obj.properties?.fileAssetId === "string"
          ? obj.properties.fileAssetId
          : "";
    if (propAssetId && refs[propAssetId]) return refs[propAssetId];
    return null;
  })();
  const isFileObject =
    obj.typeSlug === "file" ||
    obj.typeSlug === "image" ||
    obj.typeSlug === "pdf" ||
    obj.typeSlug === "audio" ||
    Boolean(primaryFileAsset);
  const pageLayout: PageLayout = objType?.layout ?? "standard";
  const effectiveWide = obj.wideMode || (pageLayout === "standard" && typeCfg.defaultWideLayout);
  const weblinkUrl = typeof obj.properties?.url === "string" ? obj.properties.url.trim() : "";
  const weblinkSource =
    typeof obj.properties?.source === "string" && obj.properties.source.trim()
      ? obj.properties.source.trim()
      : weblinkUrl
        ? extractHostname(weblinkUrl)
        : "";
  const faviconDataUrl =
    typeof obj.properties?.faviconDataUrl === "string" ? obj.properties.faviconDataUrl : null;
  const charCount = detail.blocks.reduce((sum, b) => sum + b.content.length, 0);

  const patchTypeUiConfig = (patch: Partial<ObjectTypeUiConfig>) => {
    const next = { ...typeCfg, ...patch };
    setTypeCfg(next);
    saveObjectTypeUiConfig(obj.typeId, next, obj.typeSlug);
    api
      .updateObjectTypeUiConfig(obj.typeId, next as unknown as Record<string, unknown>)
      .then(() => {
        onBootstrapRefresh();
      })
      .catch(() => {});
    onTypeUiConfigChanged?.();
  };

  const clearPendingMetaField = (field: "title" | "subtitle") => {
    if (pendingMetaRef.current?.id === obj.id) {
      delete pendingMetaRef.current[field];
      if (
        pendingMetaRef.current.title === undefined &&
        pendingMetaRef.current.subtitle === undefined
      ) {
        pendingMetaRef.current = null;
      }
    }
  };

  const handleTitleChange = (val: string) => {
    setTitle(val);
    if (isDraftRef.current && val.trim() === draftInitialTitleRef.current.trim()) {
      if (titleSaveTimer.current) {
        window.clearTimeout(titleSaveTimer.current);
        titleSaveTimer.current = null;
      }
      clearPendingMetaField("title");
      return;
    }
    pendingMetaRef.current = {
      ...(pendingMetaRef.current || { id: obj.id }),
      id: obj.id,
      title: val,
    };
    if (titleSaveTimer.current) window.clearTimeout(titleSaveTimer.current);
    titleSaveTimer.current = window.setTimeout(() => {
      titleSaveTimer.current = null;
      clearPendingMetaField("title");
      void updateMeta({ id: obj.id, title: val || t("common.untitled") }, true);
    }, 450);
  };

  const commitTitleNow = (silentSync: boolean) => {
    if (titleSaveTimer.current) {
      window.clearTimeout(titleSaveTimer.current);
      titleSaveTimer.current = null;
    }
    const hadPending = pendingMetaRef.current?.id === obj.id && pendingMetaRef.current.title !== undefined;
    const targetVal = hadPending ? pendingMetaRef.current!.title! : title;
    clearPendingMetaField("title");
    if (isDraftRef.current) {
      if (hadPending && targetVal.trim() !== draftInitialTitleRef.current.trim()) {
        void updateMeta({ id: obj.id, title: targetVal.trim() || t("common.untitled") }, silentSync);
      }
      return;
    }
    const finalTitle = targetVal || t("common.untitled");
    if (hadPending || finalTitle !== obj.title) {
      void updateMeta({ id: obj.id, title: finalTitle }, silentSync);
    }
  };

  const handleSubtitleChange = (val: string) => {
    setSubtitle(val);
    if (isDraftRef.current && val === draftInitialSubtitleRef.current) {
      if (subtitleSaveTimer.current) {
        window.clearTimeout(subtitleSaveTimer.current);
        subtitleSaveTimer.current = null;
      }
      clearPendingMetaField("subtitle");
      return;
    }
    pendingMetaRef.current = {
      ...(pendingMetaRef.current || { id: obj.id }),
      id: obj.id,
      subtitle: val,
    };
    if (subtitleSaveTimer.current) window.clearTimeout(subtitleSaveTimer.current);
    subtitleSaveTimer.current = window.setTimeout(() => {
      subtitleSaveTimer.current = null;
      clearPendingMetaField("subtitle");
      void updateMeta({ id: obj.id, subtitle: val }, true);
    }, 450);
  };

  const commitSubtitleNow = (silentSync: boolean) => {
    if (subtitleSaveTimer.current) {
      window.clearTimeout(subtitleSaveTimer.current);
      subtitleSaveTimer.current = null;
    }
    const hadPending =
      pendingMetaRef.current?.id === obj.id && pendingMetaRef.current.subtitle !== undefined;
    const targetVal = hadPending ? pendingMetaRef.current!.subtitle! : subtitle;
    clearPendingMetaField("subtitle");
    if (isDraftRef.current) {
      if (hadPending && targetVal !== draftInitialSubtitleRef.current) {
        void updateMeta({ id: obj.id, subtitle: targetVal }, silentSync);
      }
      return;
    }
    if (hadPending || targetVal !== obj.subtitle) {
      void updateMeta({ id: obj.id, subtitle: targetVal }, silentSync);
    }
  };

  const handleOpenHistory = async () => {
    const targetId = obj.id;
    setActivePopover(null);
    setHistoryOpen(true);
    setLoadingRevisions(true);
    try {
      const list = await api.listObjectRevisions(targetId);
      if (objectIdRef.current === targetId) setRevisions(list);
    } catch (e) {
      if (objectIdRef.current === targetId) onToast(extractErrorMessage(e, lang), "error");
    } finally {
      if (objectIdRef.current === targetId) setLoadingRevisions(false);
    }
  };

  const handleRestoreRevision = async (revId: string) => {
    const targetId = obj.id;
    await enqueueObjectSave(targetId, async () => {
      try {
        const restored = await api.restoreObjectRevision(targetId, revId);
        if (objectIdRef.current === targetId) {
          detailRef.current = restored;
          setDetail(restored);
          setTitle(restored.object.title);
          setSubtitle(restored.object.subtitle);
          setPropDrafts({});
          onDetailLoaded(restored);
          setHistoryOpen(false);
        }
        notifyObjectUpdated(restored);
        onBootstrapRefresh();
        onToast(t("object.toast.revisionRestored"), "success");
      } catch (e) {
        onToast(extractErrorMessage(e, lang), "error");
      }
    });
  };

  const submitSaveTemplate = async (openInStudio: boolean) => {
    const cleanName = tplName.trim();
    if (!cleanName) return;
    if (obj.isConfidential && !tplConfirmDeclassify) return;
    try {
      await flushPendingMeta();
      await editorRef.current?.flush();
      const saved = await api.saveObjectAsTemplate({
        objectId: obj.id,
        name: cleanName,
        description: tplDesc.trim(),
        defaultTitle: tplDefaultTitle.trim() || null,
        includeProperties: tplIncludeProps,
        includeTags: tplIncludeTags,
        includeCollections: tplIncludeTags,
        includeCover: tplIncludeCover,
        setAsDefault: tplSetAsDefault,
        allowDeclassifyConfidential: tplConfirmDeclassify,
      });
      setSaveTplOpen(false);
      setTplName("");
      setTplDesc("");
      setTplDefaultTitle("");
      setTplConfirmDeclassify(false);
      onBootstrapRefresh();
      onToast(t("object.toast.templateSaved", { name: cleanName }), "success");
      if (openInStudio && onOpenTemplateEditor) {
        onOpenTemplateEditor(saved.id);
      }
    } catch (err) {
      onToast(extractErrorMessage(err, lang), "error");
    }
  };

  const handleSaveAsTemplate = async (e: React.FormEvent) => {
    e.preventDefault();
    await submitSaveTemplate(false);
  };

  const typeTemplates = (bootstrap.templates || []).filter((tpl) => tpl.typeId === obj.typeId);
  const isObjectEmpty =
    detail.blocks.length === 0 ||
    (detail.blocks.length === 1 &&
      detail.blocks[0].blockType === "paragraph" &&
      detail.blocks[0].content.trim() === "");

  const handleApplyTemplate = async (
    tpl: ObjectTemplateSummary,
    mode: "auto" | "replace" | "append" = "auto",
  ) => {
    const targetId = obj.id;
    const hadContentBefore = !isObjectEmpty;
    try {
      if (isDraftRef.current && draftSpecRef.current) {
        const draftId = draftSpecRef.current.draftId;
        clearPendingMetaTimers();
        pendingMetaRef.current = null;
        pendingPropsRef.current = null;
        const titleOverride = titleRef.current.trim() || null;
        const created = await api.createObjectFromTemplate(
          tpl.id,
          titleOverride,
          detailRef.current?.object.dailyDate ?? null,
        );
        persistedIdRef.current = created.object.id;
        isDraftRef.current = false;
        objectIdRef.current = created.object.id;
        detailRef.current = created;
        setPersistedId(created.object.id);
        setSourceTemplateId(null);
        setDetail(created);
        setTitle(created.object.title);
        setSubtitle(created.object.subtitle);
        setPropDrafts({});
        setEditorRemountKey((k) => k + 1);
        setActivePopover(null);
        setApplyTplOpen(false);
        onMaterializedRef.current?.(draftId, created);
        onDetailLoaded(created);
        notifyObjectUpdated(created);
        onBootstrapRefresh();
        onToast(t("object.toast.templateApplied", { name: tpl.name }), "success");
        return;
      }

      await flushPendingMeta();
      await editorRef.current?.flush();
      const updated = await api.applyTemplateToObject({
        objectId: targetId,
        templateId: tpl.id,
        mode,
      });
      if (objectIdRef.current === targetId) {
        detailRef.current = updated;
        setDetail(updated);
        setTitle(updated.object.title);
        setSubtitle(updated.object.subtitle);
        setPropDrafts({});
        setEditorRemountKey((k) => k + 1);
        setActivePopover(null);
        setApplyTplOpen(false);
        onDetailLoaded(updated);
      }
      notifyObjectUpdated(updated);
      onBootstrapRefresh();
      onToast(
        t(
          hadContentBefore
            ? "object.toast.templateAppliedWithBackup"
            : "object.toast.templateApplied",
          { name: tpl.name },
        ),
        "success",
      );
    } catch (e) {
      onToast(extractErrorMessage(e, lang), "error");
    }
  };

  const handlePropChange = (key: string, value: unknown) => {
    if (propSaveTimersRef.current[key]) {
      window.clearTimeout(propSaveTimersRef.current[key]);
      delete propSaveTimersRef.current[key];
    }
    if (pendingPropsRef.current?.id === obj.id) {
      delete pendingPropsRef.current.values[key];
      if (Object.keys(pendingPropsRef.current.values).length === 0) {
        pendingPropsRef.current = null;
      }
    }
    const baseProps = detailRef.current?.object.id === obj.id
      ? detailRef.current.object.properties || {}
      : obj.properties || {};
    const nextProps = { ...baseProps, [key]: value };
    updateMeta({ id: obj.id, properties: nextProps });
  };

  const clearPropDraft = (key: string) => {
    setPropDrafts((prev) => {
      if (!(key in prev)) return prev;
      const next = { ...prev };
      delete next[key];
      return next;
    });
  };

  const setPendingPropValue = (key: string, parsedVal: unknown) => {
    if (!pendingPropsRef.current || pendingPropsRef.current.id !== obj.id) {
      pendingPropsRef.current = { id: obj.id, values: {} };
    }
    pendingPropsRef.current.values[key] = parsedVal;
  };

  const handleNumberPropDraft = (key: string, raw: string) => {
    setPropDrafts((prev) => ({ ...prev, [key]: raw }));
    const parsed = raw === "" ? null : Number(raw);
    if (raw !== "" && Number.isNaN(parsed)) return;
    setPendingPropValue(key, parsed);
    if (propSaveTimersRef.current[key]) window.clearTimeout(propSaveTimersRef.current[key]);
    propSaveTimersRef.current[key] = window.setTimeout(() => {
      delete propSaveTimersRef.current[key];
      handlePropChange(key, parsed);
      clearPropDraft(key);
    }, 300);
  };

  const commitTextPropDraft = (key: string, raw: string, trim: boolean, currentStr: string) => {
    const finalVal = trim ? raw.trim() : raw;
    if (pendingPropsRef.current?.id === obj.id) {
      delete pendingPropsRef.current.values[key];
      if (Object.keys(pendingPropsRef.current.values).length === 0) {
        pendingPropsRef.current = null;
      }
    }
    clearPropDraft(key);
    if (finalVal !== currentStr) {
      handlePropChange(key, finalVal);
    }
  };

  const handleToggleTag = (tagId: string) => {
    const exists = obj.tagIds.includes(tagId);
    const next = exists ? obj.tagIds.filter((id) => id !== tagId) : [...obj.tagIds, tagId];
    updateMeta({ id: obj.id, tagIds: next });
  };

  const handleInlineCreateTag = async (rawName: string) => {
    const clean = rawName.trim().replace(/^#/, "");
    if (!clean) return;
    const existing = bootstrap.tags.find((tg) => tg.name.toLowerCase() === clean.toLowerCase());
    if (existing) {
      if (!obj.tagIds.includes(existing.id)) {
        await updateMeta({ id: obj.id, tagIds: [...obj.tagIds, existing.id] });
      }
      setTagSearch("");
      return;
    }
    try {
      const color = CURATED_COLORS[bootstrap.tags.length % CURATED_COLORS.length];
      const created = await api.createTag({
        spaceId: obj.spaceId,
        name: clean,
        color,
        description: "",
      });
      await updateMeta({ id: obj.id, tagIds: [...obj.tagIds, created.id] });
      setTagSearch("");
      onToast(t("object.toast.tagCreatedAttached", { name: created.name }), "success");
    } catch (e) {
      onToast(extractErrorMessage(e, lang), "error");
    }
  };

  const handleToggleCollection = (colId: string) => {
    const exists = obj.collectionIds.includes(colId);
    const next = exists
      ? obj.collectionIds.filter((id) => id !== colId)
      : [...obj.collectionIds, colId];
    updateMeta({ id: obj.id, collectionIds: next });
  };

  const handleInlineCreateCollection = async (rawName: string) => {
    const clean = rawName.trim();
    if (!clean) return;
    const existing = bootstrap.collections.find((c) => c.name.toLowerCase() === clean.toLowerCase());
    if (existing) {
      if (!obj.collectionIds.includes(existing.id)) {
        await updateMeta({ id: obj.id, collectionIds: [...obj.collectionIds, existing.id] });
      }
      setColSearch("");
      return;
    }
    try {
      const color = CURATED_COLORS[(bootstrap.collections.length + 2) % CURATED_COLORS.length];
      const created = await api.createCollection({
        spaceId: obj.spaceId,
        name: clean,
        description: "",
        icon: "layers",
        color,
      });
      await updateMeta({ id: obj.id, collectionIds: [...obj.collectionIds, created.id] });
      setColSearch("");
      onToast(t("object.toast.collectionCreatedAdded", { name: created.name }), "success");
    } catch (e) {
      onToast(extractErrorMessage(e, lang), "error");
    }
  };

  const handlePickCoverImage = async () => {
    const targetId = obj.id;
    try {
      if (obj.isConfidential) {
        const ingested = await api.pickAndIngestFiles(obj.spaceId, targetId, false);
        const first = ingested[0]?.asset;
        if (!first || objectIdRef.current !== targetId) return;
        if (first.previewKind !== "image") {
          onToast(first.previewReason || t("common.unexpectedError"), "error");
          return;
        }
        await updateMeta({ id: targetId, coverMediaId: first.id });
      } else {
        const asset = await api.pickAndStoreImage(obj.spaceId);
        if (!asset || objectIdRef.current !== targetId) return;
        await updateMeta({ id: targetId, coverMediaId: asset.id });
      }
      onToast(t("object.toast.coverSet"), "success");
    } catch (e) {
      onToast(extractErrorMessage(e, lang), "error");
    }
  };

  const handleAttachOrReplacePrimaryFile = async () => {
    const targetId = obj.id;
    const wasDraft = isDraftRef.current;
    try {
      const ingested = await api.pickAndIngestFiles(
        obj.spaceId,
        wasDraft ? null : targetId,
        false,
      );
      const first = ingested[0]?.asset;
      if (!first || objectIdRef.current !== targetId) return;
      const liveObj = detailRef.current?.object.id === targetId ? detailRef.current.object : obj;
      const shouldAdoptTitle = !liveObj.title.trim() || isUntitledTitle(liveObj.title);
      const nextProps: Record<string, unknown> = {
        ...(liveObj.properties || {}),
        primaryAssetId: first.id,
        fileExt: first.originalExt ? first.originalExt.toUpperCase() : "BIN",
        fileSize: formatFileBytes(first.sizeBytes),
      };
      const syncCoverForImageType =
        liveObj.typeSlug === "image" && first.previewKind === "image"
          ? { coverMediaId: first.id }
          : {};
      await updateMeta({
        id: targetId,
        ...(shouldAdoptTitle ? { title: first.displayName } : {}),
        ...syncCoverForImageType,
        properties: nextProps,
      });
      onToast(t("editor.toast.filesAttached", { count: 1 }), "success");
    } catch (e) {
      onToast(extractErrorMessage(e, lang), "error");
    }
  };

  const handleDismissConflictBackups = async () => {
    const targetId = obj.id;
    try {
      await api.dismissConflictRevisions(targetId);
      if (objectIdRef.current === targetId && detailRef.current) {
        const nextDetail = { ...detailRef.current, hasConflictBackups: false };
        detailRef.current = nextDetail;
        setDetail(nextDetail);
      }
      onToast(t("object.conflictBanner.dismissedToast"), "info");
    } catch (e) {
      onToast(extractErrorMessage(e, lang), "error");
    }
  };

  const handleRemoveCoverImage = async () => {
    await updateMeta({ id: obj.id, coverMediaId: null });
    onToast(t("object.toast.coverRemoved"), "info");
  };

  const handleRefreshWeblinkMeta = async () => {
    if (!weblinkUrl || !looksLikeUrl(weblinkUrl)) {
      onToast(t("object.toast.validUrlRequired"), "info");
      return;
    }
    const targetId = obj.id;
    const spaceId = obj.spaceId;
    setRefreshingMeta(true);
    try {
      const meta = await api.fetchUrlMetadata(weblinkUrl);
      if (objectIdRef.current !== targetId) return;
      let nextCoverId = detailRef.current?.object.coverMediaId ?? obj.coverMediaId;
      if (meta.thumbnailBase64) {
        try {
          const stored = await api.storeImageBytes(
            spaceId,
            meta.thumbnailFilename || "weblink_cover.png",
            meta.thumbnailBase64,
          );
          if (objectIdRef.current !== targetId) return;
          nextCoverId = stored.id;
        } catch {
          // ignore thumbnail error
        }
      }
      const liveObj = detailRef.current?.object.id === targetId ? detailRef.current.object : obj;
      const nextProps: Record<string, unknown> = {
        ...(liveObj.properties || {}),
        url: meta.url,
        source: meta.siteName || weblinkSource,
        ...(meta.faviconDataUrl ? { faviconDataUrl: meta.faviconDataUrl } : {}),
        ...(meta.author ? { author: meta.author } : {}),
      };
      await updateMeta({
        id: targetId,
        title: meta.title || liveObj.title,
        subtitle: meta.description || liveObj.subtitle,
        coverMediaId: nextCoverId,
        properties: nextProps,
      });
      if (objectIdRef.current === targetId) {
        onToast(
          meta.fetched
            ? t("object.toast.weblinkRefreshed")
            : meta.errorHint || t("object.toast.weblinkFetchFailed"),
          meta.fetched ? "success" : "info",
        );
      }
    } catch (e) {
      if (objectIdRef.current === targetId) {
        onToast(extractErrorMessage(e, lang), "error");
      }
    } finally {
      if (objectIdRef.current === targetId) {
        setRefreshingMeta(false);
      }
    }
  };

  const handleOpenExternal = async (urlStr: string) => {
    const { url } = parseLabeledUrl(urlStr);
    if (!looksLikeUrl(url)) return;
    try {
      await api.openExternalUrl(normalizeDisplayUrl(url));
    } catch (e) {
      onToast(extractErrorMessage(e, lang), "error");
    }
  };

  const handleChangeObjectType = async (targetTypeId: string, targetTypeName: string) => {
    setActivePopover(null);
    setChangeTypeOpen(false);
    if (targetTypeId === obj.typeId) return;
    const updated = await updateMeta({ id: obj.id, typeId: targetTypeId });
    if (updated) {
      onToast(t("object.toast.typeChanged", { name: targetTypeName }), "success");
    }
  };

  const handleDuplicate = async () => {
    setActivePopover(null);
    try {
      const dup = await api.duplicateObject(obj.id);
      onBootstrapRefresh();
      onToast(t("object.toast.duplicated", { title: dup.object.title }), "success");
      if (onDuplicated) {
        onDuplicated(dup.object.id);
      } else {
        onOpenObject(dup.object.id);
      }
    } catch (e) {
      onToast(extractErrorMessage(e, lang), "error");
    }
  };

  const handleCopyMarkdown = async () => {
    setActivePopover(null);
    try {
      const md = serializeBlocksToMarkdown(
        title || obj.title,
        subtitle,
        detail.blocks,
        detail.assetRefs,
      );
      await navigator.clipboard.writeText(md);
      onToast(t("object.toast.markdownCopied"), "success");
    } catch {
      onToast(t("object.toast.clipboardCopyFailed"), "error");
    }
  };

  const handleToggleConfidential = async () => {
    setActivePopover(null);
    if (!passphraseEnabled) {
      onToast(t("object.toast.passphraseRequiredForConfidential"), "info");
      return;
    }
    try {
      let targetId = obj.id;
      if (isDraftRef.current) {
        const created = await ensureMaterialized();
        if (!created) return;
        targetId = created.object.id;
      }
      const updated = await api.setObjectConfidential(targetId, !obj.isConfidential);
      if (objectIdRef.current === targetId) {
        detailRef.current = updated;
        setDetail(updated);
        onDetailLoaded(updated);
      }
      notifyObjectUpdated(updated);
      onToast(
        updated.object.isConfidential
          ? t("object.toast.confidentialOn")
          : t("object.toast.confidentialOff"),
        "success",
      );
    } catch (e) {
      onToast(extractErrorMessage(e, lang), "error");
    }
  };

  const handleSoftDelete = async () => {
    setActivePopover(null);
    if (isDraftRef.current && draftSpecRef.current) {
      clearPendingMetaTimers();
      pendingMetaRef.current = null;
      pendingPropsRef.current = null;
      onDiscardDraftRef.current?.(draftSpecRef.current.draftId);
      return;
    }
    try {
      await api.softDeleteObject(obj.id);
      clearPendingMetaTimers();
      pendingMetaRef.current = null;
      pendingPropsRef.current = null;
      onToast(t("object.toast.movedToTrash", { title: obj.title }), "info");
      onBootstrapRefresh();
      onDeleted(obj.id);
    } catch (e) {
      onToast(extractErrorMessage(e, lang), "error");
    }
  };

  const scrollToBlock = (blockId: string) => {
    const el = document.querySelector(`[data-block-id="${blockId}"]`);
    if (el) {
      el.scrollIntoView({ behavior: "smooth", block: "center" });
      el.classList.add("block-flash");
      window.setTimeout(() => el.classList.remove("block-flash"), 1100);
    }
  };

  // Authentic Capacities Full-Width Weblink Hero Banner (directly under [Weblink] Collections eyebrow)
  const renderWeblinkHero = () => {
    if (!isWeblink || (!weblinkUrl && !obj.coverMediaId)) return null;
    return (
      <div className="weblink-banner-shell">
        {obj.coverMediaId && (
          <div
            className={`weblink-banner-media ${typeCfg.coverFit === "cover" ? "crop" : ""}`}
            style={typeCfg.coverMode === "small" ? { height: 146 } : undefined}
            onClick={() => weblinkUrl && handleOpenExternal(weblinkUrl)}
            title={weblinkUrl ? t("common.openInBrowser") : undefined}
          >
            <MediaImage
              mediaId={obj.coverMediaId}
              scope={{
                spaceId: obj.spaceId,
                ownerKind: "object",
                ownerId: obj.id,
                assetId: obj.coverMediaId,
              }}
              sizeClass="view2048"
              alt={obj.title}
            />
          </div>
        )}
        <div className="weblink-banner-footer">
          <button
            type="button"
            className="btn btn-sm btn-ghost"
            style={{
              height: 26,
              padding: "0 6px",
              minWidth: 0,
              maxWidth: "65%",
              justifyContent: "flex-start",
              color: "var(--text-secondary)",
            }}
            onClick={() => weblinkUrl && handleOpenExternal(weblinkUrl)}
            title={weblinkUrl}
          >
            {faviconDataUrl ? (
              <img src={faviconDataUrl} alt="" className="weblink-favicon" />
            ) : (
              <Globe size={13.5} style={{ color: "var(--text-muted)", flexShrink: 0 }} />
            )}
            <span
              style={{
                overflow: "hidden",
                textOverflow: "ellipsis",
                whiteSpace: "nowrap",
                fontSize: 12.5,
              }}
            >
              {weblinkUrl || weblinkSource}
            </span>
          </button>

          <div style={{ display: "flex", alignItems: "center", gap: 4, flexShrink: 0 }}>
            {weblinkUrl && (
              <>
                <button
                  type="button"
                  className="btn btn-sm btn-ghost"
                  style={{ height: 26, fontSize: 12 }}
                  onClick={() => {
                    navigator.clipboard?.writeText(weblinkUrl);
                    setCopiedUrl(true);
                    setTimeout(() => setCopiedUrl(false), 1600);
                  }}
                  title={t("object.weblink.copyUrl")}
                >
                  {copiedUrl ? <Check size={12.5} style={{ color: "var(--success)" }} /> : <Copy size={12.5} />}
                  <span>{copiedUrl ? t("common.copied") : t("common.copy")}</span>
                </button>
                <button
                  type="button"
                  className="btn btn-sm btn-ghost"
                  style={{ height: 26, fontSize: 12 }}
                  disabled={refreshingMeta}
                  onClick={handleRefreshWeblinkMeta}
                  title={t("object.weblink.refetchMeta")}
                >
                  {refreshingMeta ? <Loader2 size={12.5} className="spin" /> : <RefreshCw size={12.5} />}
                </button>
                <button
                  type="button"
                  className="btn btn-sm"
                  style={{ height: 26, fontSize: 12 }}
                  onClick={() => handleOpenExternal(weblinkUrl)}
                >
                  <ExternalLink size={12} /> {t("common.open")}
                </button>
              </>
            )}
          </div>
        </div>
      </div>
    );
  };

  const coverScopeOwnerKind: "object" | "template" =
    isDraft && sourceTemplateId ? "template" : "object";
  const coverScopeOwnerId = isDraft && sourceTemplateId ? sourceTemplateId : obj.id;

  const renderCoverBanner = () => {
    if (isWeblink || pageLayout === "profile") return null;
    if (isFileObject && primaryFileAsset && obj.coverMediaId === primaryFileAsset.id) {
      return null;
    }
    if (obj.coverMediaId) {
      return (
        <div
          className={`object-cover-banner ${typeCfg.coverMode === "small" ? "small" : ""} ${
            typeCfg.coverFit === "contain" ? "contain" : ""
          }`}
        >
          <MediaImage
            mediaId={obj.coverMediaId}
            scope={{
              spaceId: obj.spaceId,
              ownerKind: coverScopeOwnerKind,
              ownerId: coverScopeOwnerId,
              assetId: obj.coverMediaId,
            }}
            sizeClass="view2048"
            alt={obj.title || t("common.untitled")}
          />
          <div className="object-cover-actions">
            <button className="cover-overlay-btn" onClick={handlePickCoverImage}>
              <ImagePlus size={12} /> {t("object.cover.change")}
            </button>
            <button className="cover-overlay-btn" onClick={handleRemoveCoverImage}>
              <Trash2 size={12} /> {t("common.remove")}
            </button>
          </div>
        </div>
      );
    }
    return null;
  };

  const renderProperties = (vertical = false) => {
    if (!showProperties) return null;
    const schema = objType?.propertiesSchema || [];
    if (schema.length === 0) return null;
    return (
      <div
        className="cap-props-table"
        style={vertical ? { marginTop: 10, marginBottom: 8 } : undefined}
      >
        {schema.map((prop) => {
          const val = obj.properties?.[prop.key];
          const strVal = val !== undefined && val !== null ? String(val) : "";
          const propMenuKey = `prop:${prop.key}` as const;

          const displayPropLabel = propLabel(prop.label);
          return (
            <div key={prop.key} className="cap-prop-row">
              <span
                className="cap-prop-key"
                style={vertical ? { width: 92 } : undefined}
                title={displayPropLabel}
              >
                {renderPropTypeIcon(prop.propType)}
                <span style={{ overflow: "hidden", textOverflow: "ellipsis" }}>{displayPropLabel}</span>
              </span>

              <div className="cap-prop-val">
                {prop.propType === "select" ? (
                  <div style={{ position: "relative", flex: 1 }}>
                    <button
                      type="button"
                      className={`prop-select-pill ${strVal ? "" : "empty"}`}
                      style={
                        strVal
                          ? {
                              background: getOptionBadgeStyle(strVal).bg,
                              color: getOptionBadgeStyle(strVal).color,
                              borderColor: "transparent",
                            }
                          : undefined
                      }
                      onClick={() =>
                        setActivePopover((cur) => (cur === propMenuKey ? null : propMenuKey))
                      }
                    >
                      <span>{strVal ? optLabel(strVal) : t("common.notSet")}</span>
                      <ChevronDown size={11} style={{ opacity: 0.65 }} />
                    </button>
                    {activePopover === propMenuKey && (
                      <>
                        <div className="popover-backdrop" onClick={() => setActivePopover(null)} />
                        <div className="floating-popover" style={{ top: 28, left: 0, minWidth: 168 }}>
                          {prop.options.map((opt) => {
                            const st = getOptionBadgeStyle(opt);
                            const selected = strVal === opt;
                            return (
                              <button
                                key={opt}
                                className={`popover-item ${selected ? "active" : ""}`}
                                onClick={() => {
                                  setActivePopover(null);
                                  handlePropChange(prop.key, opt);
                                }}
                              >
                                <span
                                  className="badge-pill"
                                  style={{ background: st.bg, color: st.color }}
                                >
                                  {optLabel(opt)}
                                </span>
                                <span style={{ flex: 1 }} />
                                {selected && <Check size={13} />}
                              </button>
                            );
                          })}
                          {strVal && (
                            <>
                              <div className="popover-sep" />
                              <button
                                className="popover-item"
                                style={{ color: "var(--text-muted)", fontSize: 12 }}
                                onClick={() => {
                                  setActivePopover(null);
                                  handlePropChange(prop.key, "");
                                }}
                              >
                                {t("common.clear")}
                              </button>
                            </>
                          )}
                        </div>
                      </>
                    )}
                  </div>
                ) : prop.propType === "multi_select" ? (
                  <div style={{ position: "relative", flex: 1 }}>
                    {(() => {
                      const selectedList: string[] = Array.isArray(val)
                        ? val.map((v) => String(v)).filter(Boolean)
                        : typeof val === "string" && val.trim()
                          ? val.split(",").map((s) => s.trim()).filter(Boolean)
                          : [];
                      const toggleOpt = (opt: string) => {
                        const next = selectedList.includes(opt)
                          ? selectedList.filter((x) => x !== opt)
                          : [...selectedList, opt];
                        handlePropChange(prop.key, next);
                      };
                      return (
                        <>
                          <div
                            style={{
                              display: "flex",
                              flexWrap: "wrap",
                              alignItems: "center",
                              gap: 4,
                              cursor: "pointer",
                              minHeight: 24,
                            }}
                            onClick={() =>
                              setActivePopover((cur) => (cur === propMenuKey ? null : propMenuKey))
                            }
                          >
                            {selectedList.length === 0 ? (
                              <span className="prop-select-pill empty">
                                <span>{t("common.notSet")}</span>
                                <ChevronDown size={11} style={{ opacity: 0.65 }} />
                              </span>
                            ) : (
                              <>
                                {selectedList.map((opt) => {
                                  const st = getOptionBadgeStyle(opt);
                                  return (
                                    <span
                                      key={opt}
                                      className="badge-pill"
                                      style={{
                                        background: st.bg,
                                        color: st.color,
                                        display: "inline-flex",
                                        alignItems: "center",
                                        gap: 4,
                                      }}
                                    >
                                      <span>{optLabel(opt)}</span>
                                      <X
                                        size={10}
                                        style={{ cursor: "pointer", opacity: 0.75 }}
                                        onClick={(e) => {
                                          e.stopPropagation();
                                          toggleOpt(opt);
                                        }}
                                      />
                                    </span>
                                  );
                                })}
                                <ChevronDown size={11} style={{ opacity: 0.55 }} />
                              </>
                            )}
                          </div>
                          {activePopover === propMenuKey && (
                            <>
                              <div className="popover-backdrop" onClick={() => setActivePopover(null)} />
                              <div className="floating-popover" style={{ top: 28, left: 0, minWidth: 180 }}>
                                {prop.options.length === 0 ? (
                                  <div style={{ padding: 8, fontSize: 12, color: "var(--text-muted)" }}>
                                    {t("object.props.addOptionsHint")}
                                  </div>
                                ) : (
                                  prop.options.map((opt) => {
                                    const st = getOptionBadgeStyle(opt);
                                    const selected = selectedList.includes(opt);
                                    return (
                                      <button
                                        key={opt}
                                        type="button"
                                        className={`popover-item ${selected ? "active" : ""}`}
                                        onClick={() => toggleOpt(opt)}
                                      >
                                        <span
                                          className="badge-pill"
                                          style={{ background: st.bg, color: st.color }}
                                        >
                                          {optLabel(opt)}
                                        </span>
                                        <span style={{ flex: 1 }} />
                                        {selected && <Check size={13} />}
                                      </button>
                                    );
                                  })
                                )}
                                {selectedList.length > 0 && (
                                  <>
                                    <div className="popover-sep" />
                                    <button
                                      type="button"
                                      className="popover-item"
                                      style={{ color: "var(--text-muted)", fontSize: 12 }}
                                      onClick={() => {
                                        setActivePopover(null);
                                        handlePropChange(prop.key, []);
                                      }}
                                    >
                                      {t("object.props.clearAll")}
                                    </button>
                                  </>
                                )}
                              </div>
                            </>
                          )}
                        </>
                      );
                    })()}
                  </div>
                ) : prop.propType === "checkbox" ? (
                  <label
                    style={{
                      display: "inline-flex",
                      alignItems: "center",
                      gap: 7,
                      cursor: "pointer",
                      fontSize: 13,
                      paddingLeft: 4,
                    }}
                  >
                    <input
                      type="checkbox"
                      checked={Boolean(val)}
                      onChange={(e) => handlePropChange(prop.key, e.target.checked)}
                      style={{
                        accentColor: "var(--text-primary)",
                        width: 15,
                        height: 15,
                        cursor: "pointer",
                      }}
                    />
                    <span
                      style={{ color: val ? "var(--success)" : "var(--text-muted)", fontSize: 12.5 }}
                    >
                      {val ? t("common.done") : t("common.incomplete")}
                    </span>
                  </label>
                ) : prop.propType === "date" ? (
                  <div style={{ display: "flex", alignItems: "center", gap: 4, flex: 1 }}>
                    <input
                      type="date"
                      className="prop-input"
                      value={strVal}
                      onChange={(e) => handlePropChange(prop.key, e.target.value)}
                    />
                    {!strVal && (
                      <button
                        type="button"
                        className="btn btn-sm btn-ghost"
                        style={{ height: 24, fontSize: 11, padding: "0 6px" }}
                        onClick={() => handlePropChange(prop.key, getLocalTodayYmd())}
                      >
                        {t("common.today")}
                      </button>
                    )}
                  </div>
                ) : prop.propType === "number" ? (
                  <input
                    type="number"
                    className="prop-input"
                    value={prop.key in propDrafts ? propDrafts[prop.key] : strVal}
                    placeholder={t("common.empty")}
                    onChange={(e) => handleNumberPropDraft(prop.key, e.target.value)}
                    onBlur={(e) => {
                      if (propSaveTimersRef.current[prop.key]) {
                        window.clearTimeout(propSaveTimersRef.current[prop.key]);
                        delete propSaveTimersRef.current[prop.key];
                      }
                      const raw = e.target.value;
                      clearPropDraft(prop.key);
                      const parsed = raw === "" ? null : Number(raw);
                      if ((raw === "" || !Number.isNaN(parsed)) && raw !== strVal) {
                        handlePropChange(prop.key, parsed);
                      }
                    }}
                  />
                ) : prop.propType === "rating" ? (
                  (() => {
                    const numVal = Number(val || 0);
                    return (
                      <div style={{ display: "flex", alignItems: "center", gap: 2, paddingLeft: 2 }}>
                        {[1, 2, 3, 4, 5].map((n) => {
                          const isFull = numVal >= n;
                          const isHalf = !isFull && numVal >= n - 0.5;
                          return (
                            <button
                              key={n}
                              type="button"
                              className="icon-btn"
                              style={{ width: 22, height: 22, position: "relative" }}
                              onClick={(e) => {
                                const rect = e.currentTarget.getBoundingClientRect();
                                const clickedLeftHalf = e.clientX - rect.left < rect.width / 2;
                                const targetRating = clickedLeftHalf ? n - 0.5 : n;
                                handlePropChange(prop.key, numVal === targetRating ? 0 : targetRating);
                              }}
                            >
                              <Star
                                size={13.5}
                                style={{
                                  color: isFull || isHalf ? "#F59E0B" : "var(--text-muted)",
                                  fill: isFull ? "#F59E0B" : "none",
                                }}
                              />
                              {isHalf && (
                                <span
                                  aria-hidden="true"
                                  style={{
                                    position: "absolute",
                                    inset: 0,
                                    display: "inline-flex",
                                    alignItems: "center",
                                    justifyContent: "center",
                                    clipPath: "inset(0 50% 0 0)",
                                    pointerEvents: "none",
                                  }}
                                >
                                  <Star size={13.5} style={{ color: "#F59E0B", fill: "#F59E0B" }} />
                                </span>
                              )}
                            </button>
                          );
                        })}
                        {numVal > 0 && !Number.isInteger(numVal) && (
                          <span style={{ fontSize: 11.5, color: "var(--text-muted)", marginLeft: 4 }}>
                            {numVal}
                          </span>
                        )}
                      </div>
                    );
                  })()
                ) : prop.propType === "url" ? (
                  (() => {
                    const parsedUrl = parseLabeledUrl(strVal);
                    const isEditingUrl = prop.key in propDrafts;
                    if (!isEditingUrl && parsedUrl.label && looksLikeUrl(parsedUrl.url)) {
                      return (
                        <div style={{ display: "flex", alignItems: "center", gap: 4, flex: 1, minWidth: 0 }}>
                          <button
                            type="button"
                            className="btn btn-sm btn-ghost"
                            style={{
                              height: 24,
                              padding: "0 7px",
                              fontSize: 12.5,
                              color: "var(--external-link)",
                              maxWidth: "100%",
                            }}
                            title={parsedUrl.url}
                            onClick={() => handleOpenExternal(parsedUrl.url)}
                          >
                            <ExternalLink size={11.5} />
                            <span style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                              {parsedUrl.label}
                            </span>
                          </button>
                          <button
                            type="button"
                            className="icon-btn"
                            style={{ width: 22, height: 22 }}
                            title={t("common.change")}
                            onClick={() => setPropDrafts((prev) => ({ ...prev, [prop.key]: strVal }))}
                          >
                            <Pencil size={11.5} />
                          </button>
                        </div>
                      );
                    }
                    return (
                      <div style={{ display: "flex", alignItems: "center", gap: 3, flex: 1, minWidth: 0 }}>
                        <input
                          type="text"
                          className="prop-input"
                          value={isEditingUrl ? propDrafts[prop.key] : strVal}
                          placeholder="https://..."
                          onChange={(e) => {
                            const nextRaw = e.target.value;
                            setPropDrafts((prev) => ({ ...prev, [prop.key]: nextRaw }));
                            setPendingPropValue(prop.key, nextRaw.trim());
                          }}
                          onKeyDown={(e) => {
                            if (e.nativeEvent.isComposing) return;
                            if (e.key === "Enter") {
                              e.currentTarget.blur();
                            }
                          }}
                          onBlur={(e) => commitTextPropDraft(prop.key, e.target.value, true, strVal)}
                        />
                        {parsedUrl.url && looksLikeUrl(parsedUrl.url) && (
                          <button
                            type="button"
                            className="icon-btn"
                            style={{ width: 24, height: 24 }}
                            title={t("common.openInBrowser")}
                            onClick={() => handleOpenExternal(parsedUrl.url)}
                          >
                            <ExternalLink size={12.5} />
                          </button>
                        )}
                      </div>
                    );
                  })()
                ) : (
                  <input
                    type="text"
                    className="prop-input"
                    value={prop.key in propDrafts ? propDrafts[prop.key] : strVal}
                    placeholder={t("common.empty")}
                    onChange={(e) => {
                      const nextRaw = e.target.value;
                      setPropDrafts((prev) => ({ ...prev, [prop.key]: nextRaw }));
                      setPendingPropValue(prop.key, nextRaw);
                    }}
                    onKeyDown={(e) => {
                      if (e.nativeEvent.isComposing) return;
                      if (e.key === "Enter") {
                        e.currentTarget.blur();
                      }
                    }}
                    onBlur={(e) => commitTextPropDraft(prop.key, e.target.value, false, strVal)}
                  />
                )}
              </div>
            </div>
          );
        })}
      </div>
    );
  };

  const filteredTags = bootstrap.tags.filter((tg) =>
    tg.name.toLowerCase().includes(tagSearch.trim().replace(/^#/, "").toLowerCase()),
  );
  const exactTagMatch = bootstrap.tags.some(
    (tg) => tg.name.toLowerCase() === tagSearch.trim().replace(/^#/, "").toLowerCase(),
  );

  const filteredCols = bootstrap.collections.filter((c) =>
    c.name.toLowerCase().includes(colSearch.trim().toLowerCase()),
  );
  const exactColMatch = bootstrap.collections.some(
    (c) => c.name.toLowerCase() === colSearch.trim().toLowerCase(),
  );

  const renderTagsRow = () => (
    <div className="tags-row" style={{ position: "relative" }}>
      {obj.tagIds.map((tid) => {
        const tg = bootstrap.tags.find((x) => x.id === tid);
        if (!tg) return null;
        return (
          <span
            key={tid}
            className="tag-chip"
            style={getTagBadgeStyle(tg.color)}
            onClick={() => onOpenTag(tid)}
          >
            <span>{tg.name}</span>
            <X
              size={11}
              style={{ opacity: 0.78 }}
              onClick={(e) => {
                e.stopPropagation();
                handleToggleTag(tid);
              }}
            />
          </span>
        );
      })}
      <button
        type="button"
        className="btn btn-sm btn-ghost"
        style={{ height: 23, fontSize: 12, padding: "0 6px", color: "var(--text-muted)" }}
        onClick={() => {
          setTagSearch("");
          setActivePopover((cur) => (cur === "tags" ? null : "tags"));
        }}
      >
        <TagIcon size={11.5} />
        <span>{obj.tagIds.length === 0 ? t("object.tags.btn") : "+"}</span>
      </button>

      {/* Searchable Tag Picker with Inline Creation */}
      {activePopover === "tags" && (
        <>
          <div className="popover-backdrop" onClick={() => setActivePopover(null)} />
          <div className="floating-popover" style={{ top: 28, left: 0 }}>
            <div className="popover-search-box">
              <Search size={12} style={{ color: "var(--text-muted)" }} />
              <input
                autoFocus
                value={tagSearch}
                onChange={(e) => setTagSearch(e.target.value)}
                onKeyDown={(e) => {
                  if (e.nativeEvent.isComposing) return;
                  if (e.key === "Enter" && tagSearch.trim()) {
                    e.preventDefault();
                    handleInlineCreateTag(tagSearch);
                  }
                }}
                placeholder={t("object.tags.searchPlaceholder")}
              />
            </div>
            {filteredTags.map((tg) => {
              const active = obj.tagIds.includes(tg.id);
              return (
                <button
                  key={tg.id}
                  className={`popover-item ${active ? "active" : ""}`}
                  onClick={() => handleToggleTag(tg.id)}
                >
                  <span className="tag-pill-dot" style={{ background: tg.color }} />
                  <span style={{ flex: 1 }}>{tg.name}</span>
                  {active && <Check size={13} />}
                </button>
              );
            })}
            {tagSearch.trim().replace(/^#/, "") && !exactTagMatch && (
              <>
                <div className="popover-sep" />
                <button
                  className="popover-item active"
                  onClick={() => handleInlineCreateTag(tagSearch)}
                >
                  <Plus size={13} />
                  <span>
                    {t("object.tags.createAttachPrefix")}
                    <strong>{tagSearch.trim().replace(/^#/, "")}</strong>
                    {t("object.tags.createAttachSuffix")}
                  </span>
                </button>
              </>
            )}
            <div className="popover-footer">
              <span>{t("common.popoverCreateToggle")}</span>
              <span>{t("common.popoverEscClose")}</span>
            </div>
          </div>
        </>
      )}
    </div>
  );

  const sourceBacklinks = isWeblink
    ? detail.backlinks.filter((bl) => bl.linkKind === "source")
    : [];
  const regularBacklinks = isWeblink
    ? detail.backlinks.filter((bl) => bl.linkKind !== "source")
    : detail.backlinks;

  const renderWeblinkHighlights = () => {
    if (!isWeblink) return null;
    return (
      <section className="weblink-highlights-section">
        <div className="backlinks-header">
          <div style={{ display: "flex", alignItems: "center", gap: 7, fontWeight: 600, fontSize: 13.5 }}>
            <StudioIcon name="quote" size={14} color="#EAB308" />
            <span>{t("object.weblink.highlightsTitle")}</span>
            <span
              className="badge-pill"
              style={{ background: "var(--bg-el-subtle)", color: "var(--text-secondary)" }}
            >
              {sourceBacklinks.length}
            </span>
          </div>
        </div>

        {sourceBacklinks.length === 0 ? (
          <div style={{ fontSize: 12.5, color: "var(--text-muted)", padding: "4px 0" }}>
            {t("object.weblink.highlightsEmpty")}
          </div>
        ) : (
          <div className="weblink-highlights-list">
            {sourceBacklinks.map((hl, idx) => {
              const barColor =
                hl.sourceTypeSlug === "highlight"
                  ? getHighlightAccentColor(hl.sourceHighlightColor)
                  : hl.sourceTypeColor;
              return (
                <div
                  key={`${hl.sourceObjectId}-${idx}`}
                  className="weblink-highlight-card"
                  style={{ borderLeftColor: barColor }}
                  onClick={(e) =>
                    onOpenObject(hl.sourceObjectId, {
                      newTab: e.ctrlKey || e.metaKey,
                      sidePanel: e.shiftKey,
                    })
                  }
                >
                  <div className="weblink-highlight-card-head">
                    <StudioIcon name={hl.sourceTypeIcon} size={13} color={hl.sourceTypeColor} />
                    <span className="weblink-highlight-card-title">{hl.sourceTitle}</span>
                    <span className="badge-pill" style={getTypeBadgeStyle(hl.sourceTypeColor)}>
                      {typeName(hl.sourceTypeName, hl.sourceTypeSlug)}
                    </span>
                  </div>
                  {hl.contextSnippet && hl.contextSnippet !== hl.sourceTitle && (
                    <div className="weblink-highlight-card-snippet">{hl.contextSnippet}</div>
                  )}
                </div>
              );
            })}
          </div>
        )}
      </section>
    );
  };

  const renderBacklinks = () => (
    <>
      {renderWeblinkHighlights()}
      <section className="backlinks-section">
        <div className="backlinks-header">
          <div style={{ display: "flex", alignItems: "center", gap: 7, fontWeight: 600, fontSize: 13.5 }}>
            <Link2 size={14} style={{ color: "var(--text-muted)" }} />
            <span>{t("object.backlinks.title")}</span>
            <span
              className="badge-pill"
              style={{ background: "var(--bg-el-subtle)", color: "var(--text-secondary)" }}
            >
              {regularBacklinks.length}
            </span>
          </div>
          {!isDraft && (
            <button className="btn btn-sm btn-ghost" onClick={() => onOpenLocalGraph(obj.id)}>
              <Network size={13} /> {t("object.backlinks.localGraph")}
            </button>
          )}
        </div>

        {regularBacklinks.length === 0 ? (
          <div style={{ fontSize: 12.5, color: "var(--text-muted)", padding: "6px 0" }}>
            {t("object.backlinks.emptyBefore")}
            <code>@</code>
            {t("object.backlinks.emptyOr")}
            <code>[[</code>
            {t("object.backlinks.emptyAfter")}
          </div>
        ) : (
          regularBacklinks.map((bl, idx) => (
            <div
              key={`${bl.sourceObjectId}-${idx}`}
              className={`backlink-card ${editorPrefs?.compactBacklinks ? "compact" : ""}`}
              onClick={(e) =>
                onOpenObject(bl.sourceObjectId, {
                  newTab: e.ctrlKey || e.metaKey,
                  sidePanel: e.shiftKey,
                })
              }
            >
              <div
                style={{
                  display: "flex",
                  alignItems: "center",
                  gap: 7,
                  marginBottom: editorPrefs?.compactBacklinks ? 0 : 4,
                }}
              >
                <StudioIcon name={bl.sourceTypeIcon} size={13} color={bl.sourceTypeColor} />
                <span style={{ fontWeight: 600, fontSize: 13.5 }}>{bl.sourceTitle}</span>
                <span className="badge-pill" style={getTypeBadgeStyle(bl.sourceTypeColor)}>
                  {typeName(bl.sourceTypeName, bl.sourceTypeSlug)}
                </span>
              </div>
              {!editorPrefs?.compactBacklinks && (
                <div style={{ fontSize: 12.5, color: "var(--text-secondary)", lineHeight: 1.55 }}>
                  {bl.contextSnippet}
                </div>
              )}
            </div>
          ))
        )}
      </section>
    </>
  );

  const renderEyebrowRow = () => (
    <div className="object-eyebrow-row">
      <button
        className="object-type-chip"
        style={{
          ...getTypeBadgeStyle(accentColor),
          cursor: "pointer",
        }}
        onClick={() => onOpenType(obj.typeId)}
        title={t("object.eyebrow.openTypeList", { name: displayTypePlural })}
      >
        <StudioIcon name={obj.icon || obj.typeIcon} size={12} color={accentColor} />
        <span>{displayTypeName}</span>
        <ChevronDown size={11} style={{ opacity: 0.7 }} />
      </button>

      {/* Collections directly in Eyebrow Row (Capacities authentic placement) */}
      {obj.collectionIds.map((cid) => {
        const c = bootstrap.collections.find((x) => x.id === cid);
        if (!c) return null;
        return (
          <span
            key={cid}
            className="tag-chip"
            style={{
              background: "var(--bg-el-subtle)",
              color: "var(--text-secondary)",
            }}
          >
            <StudioIcon name={c.icon} size={11} color={c.color} />
            <span>{c.name}</span>
            <X
              size={11}
              style={{ opacity: 0.65 }}
              onClick={(e) => {
                e.stopPropagation();
                handleToggleCollection(cid);
              }}
            />
          </span>
        );
      })}

      <button
        type="button"
        className="btn btn-sm btn-ghost"
        style={{ height: 23, fontSize: 12, padding: "0 6px", color: "var(--text-muted)" }}
        onClick={() => {
          setColSearch("");
          setActivePopover((cur) => (cur === "collections" ? null : "collections"));
        }}
      >
        <Layers size={11.5} />
        <span>{obj.collectionIds.length === 0 ? t("object.eyebrow.collections") : "+"}</span>
      </button>

      {!obj.coverMediaId && !isWeblink && (
        <button
          type="button"
          className="btn btn-sm btn-ghost hover-reveal"
          style={{ height: 23, fontSize: 11.5, padding: "0 6px", color: "var(--text-muted)" }}
          onClick={handlePickCoverImage}
        >
          <ImagePlus size={11.5} /> {t("object.eyebrow.addCover")}
        </button>
      )}

      {obj.isConfidential && (
        <span
          className="badge-pill"
          style={{ background: "var(--success-soft)", color: "var(--success)" }}
        >
          <Lock size={11} /> AES-256-GCM
        </span>
      )}

      {/* Searchable Collection Picker with Inline Creation */}
      {activePopover === "collections" && (
        <>
          <div className="popover-backdrop" onClick={() => setActivePopover(null)} />
          <div className="floating-popover" style={{ top: 28, left: 72 }}>
            <div className="popover-search-box">
              <Search size={12} style={{ color: "var(--text-muted)" }} />
              <input
                autoFocus
                value={colSearch}
                onChange={(e) => setColSearch(e.target.value)}
                onKeyDown={(e) => {
                  if (e.nativeEvent.isComposing) return;
                  if (e.key === "Enter" && colSearch.trim()) {
                    e.preventDefault();
                    handleInlineCreateCollection(colSearch);
                  }
                }}
                placeholder={t("object.eyebrow.searchColPlaceholder")}
              />
            </div>
            {filteredCols.map((c) => {
              const active = obj.collectionIds.includes(c.id);
              return (
                <button
                  key={c.id}
                  className={`popover-item ${active ? "active" : ""}`}
                  onClick={() => handleToggleCollection(c.id)}
                >
                  <StudioIcon name={c.icon} size={13} color={c.color} />
                  <span style={{ flex: 1 }}>{c.name}</span>
                  {active && <Check size={13} />}
                </button>
              );
            })}
            {colSearch.trim() && !exactColMatch && (
              <>
                <div className="popover-sep" />
                <button
                  className="popover-item active"
                  onClick={() => handleInlineCreateCollection(colSearch)}
                >
                  <Plus size={13} />
                  <span>
                    {t("object.eyebrow.createColPrefix")}
                    <strong>{colSearch.trim()}</strong>
                    {t("object.eyebrow.createColSuffix")}
                  </span>
                </button>
              </>
            )}
            <div className="popover-footer">
              <span>{t("common.popoverCreateToggle")}</span>
              <span>{t("common.popoverEscClose")}</span>
            </div>
          </div>
        </>
      )}
    </div>
  );

  const renderTitleAndSubtitle = () => (
    <>
      <input
        ref={titleInputRef}
        type="text"
        className="object-title-input"
        value={title}
        placeholder={t("common.untitled")}
        onChange={(e) => handleTitleChange(e.target.value)}
        onKeyDown={(e) => {
          if (e.nativeEvent.isComposing) return;
          if (e.key === "Enter") {
            e.preventDefault();
            commitTitleNow(true);
            editorRef.current?.focusFirstBlock();
          } else if (e.key === "ArrowDown") {
            e.preventDefault();
            subtitleInputRef.current?.focus();
          }
        }}
        onBlur={() => commitTitleNow(false)}
      />

      <input
        ref={subtitleInputRef}
        type="text"
        className="object-subtitle-input"
        value={subtitle}
        placeholder={
          isWeblink
            ? t("object.subtitlePlaceholder.weblink")
            : t("object.subtitlePlaceholder.default")
        }
        onChange={(e) => handleSubtitleChange(e.target.value)}
        onKeyDown={(e) => {
          if (e.nativeEvent.isComposing) return;
          if (e.key === "Enter" || e.key === "ArrowDown") {
            e.preventDefault();
            commitSubtitleNow(true);
            editorRef.current?.focusFirstBlock();
          } else if (e.key === "ArrowUp") {
            e.preventDefault();
            titleInputRef.current?.focus();
          }
        }}
        onBlur={() => commitSubtitleNow(false)}
      />
    </>
  );

  const renderConflictBanner = () => {
    if (!detail.hasConflictBackups) return null;
    return (
      <div className="conflict-backup-banner">
        <div style={{ display: "flex", alignItems: "center", gap: 9, minWidth: 0 }}>
          <AlertTriangle size={15} style={{ color: "var(--warning)", flexShrink: 0 }} />
          <div style={{ minWidth: 0 }}>
            <div style={{ fontWeight: 650, fontSize: 12.5 }}>{t("object.conflictBanner.title")}</div>
            <div style={{ fontSize: 11.5, color: "var(--text-secondary)" }}>
              {t("object.conflictBanner.desc")}
            </div>
          </div>
        </div>
        <div style={{ display: "flex", alignItems: "center", gap: 6, flexShrink: 0 }}>
          <button type="button" className="btn btn-sm" onClick={handleOpenHistory}>
            <History size={12.5} /> {t("object.conflictBanner.reviewBtn")}
          </button>
          <button type="button" className="btn btn-sm btn-ghost" onClick={handleDismissConflictBackups}>
            {t("object.conflictBanner.dismissBtn")}
          </button>
        </div>
      </div>
    );
  };

  const renderFileObjectHero = () => {
    if (!isFileObject) return null;
    if (!primaryFileAsset) {
      return (
        <div className="file-hero-empty-card">
          <div style={{ display: "flex", alignItems: "center", gap: 10, minWidth: 0 }}>
            <span className="type-icon-pill" style={getTypeBadgeStyle(accentColor)}>
              <Paperclip size={14} />
            </span>
            <div style={{ fontSize: 12.5, color: "var(--text-secondary)", lineHeight: 1.5 }}>
              {t("file.card.emptyPrimaryHint")}
            </div>
          </div>
          <button
            type="button"
            className="btn btn-sm btn-primary"
            style={{ flexShrink: 0 }}
            onClick={handleAttachOrReplacePrimaryFile}
          >
            <Upload size={13} /> {t("file.card.attachPrimaryBtn")}
          </button>
        </div>
      );
    }
    return (
      <div style={{ marginBottom: 14 }}>
        <FileAttachmentCard
          spaceId={obj.spaceId}
          ownerKind="object"
          ownerId={obj.id}
          assetId={primaryFileAsset.id}
          summary={primaryFileAsset}
          isHero={true}
          onSummaryUpdated={(updated) => {
            if (detailRef.current) {
              const nextRefs = {
                ...(detailRef.current.assetRefs || {}),
                primary_file: updated,
                [updated.id]: updated,
              };
              const nextDetail = { ...detailRef.current, assetRefs: nextRefs };
              detailRef.current = nextDetail;
              setDetail(nextDetail);
            }
          }}
          onBootstrapRefresh={onBootstrapRefresh}
          onToast={onToast}
        />
        <div style={{ display: "flex", justifyContent: "flex-end", marginTop: -10 }}>
          <button
            type="button"
            className="btn btn-sm btn-ghost"
            style={{ height: 24, fontSize: 11.5 }}
            onClick={handleAttachOrReplacePrimaryFile}
          >
            <Upload size={12} /> {t("file.card.replacePrimaryBtn")}
          </button>
        </div>
      </div>
    );
  };

  const renderSourceBar = () => {
    if (!sourceObjectId && !sourceUrl) return null;
    if (isWeblink) return null;
    return (
      <div
        className="source-context-bar"
        style={isHighlight ? { borderLeftColor: highlightAccent } : undefined}
      >
        <div className="source-context-main">
          {faviconDataUrl ? (
            <img src={faviconDataUrl} alt="" className="weblink-favicon" style={{ width: 15, height: 15 }} />
          ) : (
            <Globe size={14} style={{ color: "var(--text-muted)", flexShrink: 0 }} />
          )}
          <span className="source-context-label">{t("object.sourceBar.label")}:</span>
          {sourceObjectId ? (
            <button
              type="button"
              className="source-context-link"
              onClick={(e) =>
                onOpenObject(sourceObjectId, {
                  newTab: e.ctrlKey || e.metaKey,
                  sidePanel: e.shiftKey,
                })
              }
              title={t("object.sourceBar.openWeblink")}
            >
              {sourceTitle || sourceUrl}
            </button>
          ) : (
            <span className="source-context-title">{sourceTitle || sourceUrl}</span>
          )}
        </div>
        {sourceUrl && looksLikeUrl(sourceUrl) && (
          <button
            type="button"
            className="btn btn-sm btn-ghost"
            style={{ height: 24, fontSize: 11.5, flexShrink: 0 }}
            onClick={() => handleOpenExternal(sourceUrl)}
            title={sourceUrl}
          >
            <ExternalLink size={11.5} />
            <span>{t("object.sourceBar.openOriginal")}</span>
          </button>
        )}
      </div>
    );
  };

  const renderHeaderBlock = () => (
    <div className="object-header-zone">
      {renderConflictBanner()}
      {renderEyebrowRow()}
      {isWeblink && renderWeblinkHero()}
      {renderSourceBar()}
      {renderTitleAndSubtitle()}
    </div>
  );

  const editorElement = (
    <>
      {renderFileObjectHero()}
      <BlockEditor
        key={`${editorSessionKeyRef.current}:${editorRemountKey}`}
        ref={editorRef}
        objectId={obj.id}
        spaceId={obj.spaceId}
        isDraft={isDraft}
        assetOwnerKind={coverScopeOwnerKind}
        assetOwnerId={coverScopeOwnerId}
        currentTypeId={obj.typeId}
        initialBlocks={detail.blocks}
        assetRefs={detail.assetRefs}
        revision={isDraft ? undefined : obj.revision}
        objectTypes={bootstrap.objectTypes}
        templates={bootstrap.templates}
        tags={bootstrap.tags}
        knownObjects={knownObjectsForEditor}
        editorPrefs={editorPrefs}
        onAttachTag={handleAttachTagFromEditor}
        onAttachTags={handleAttachTagsFromEditor}
        onBootstrapRefresh={onBootstrapRefresh}
        onFocusTitle={handleFocusTitleFromEditor}
        onOpenAddWeblink={onOpenAddWeblink}
        onEnsurePersisted={handleEditorEnsurePersisted}
        onSaved={handleEditorSaved}
        onConflict={handleEditorConflict}
        onOpenObject={onOpenObject}
        onToast={onToast}
      />
      {isObjectEmpty && typeTemplates.length > 0 && (
        <div className="template-starter-bar">
          <span className="template-starter-label">
            <Sparkles size={12.5} />
            <span>{t("template.starter.label")}</span>
          </span>
          {typeTemplates.map((tpl) => {
            const isDef = objType?.defaultTemplateId === tpl.id;
            const col = tpl.coverColor || obj.typeColor;
            return (
              <button
                key={tpl.id}
                type="button"
                className={`template-starter-chip ${isDef ? "recommended" : ""}`}
                onClick={() => void handleApplyTemplate(tpl, "replace")}
              >
                <StudioIcon name={tpl.icon || obj.typeIcon} size={12.5} color={col} />
                <span>{tpl.name}</span>
                {isDef && <span style={{ fontSize: 10, color: "var(--warning)" }}>★</span>}
              </button>
            );
          })}
          {onOpenTypeSettings && (
            <button
              type="button"
              className="btn btn-sm btn-ghost"
              style={{ height: 25, fontSize: 11.5 }}
              onClick={() => onOpenTypeSettings(obj.typeId)}
            >
              <Settings2 size={12} /> {t("template.starter.manage")}
            </button>
          )}
        </div>
      )}
    </>
  );

  const headings = detail.blocks.filter(
    (b) =>
      (b.blockType === "heading1" ||
        b.blockType === "heading2" ||
        b.blockType === "heading3" ||
        b.blockType === "heading4") &&
      b.content.trim().length > 0,
  );

  const layouts: { id: PageLayout; label: string; desc: string; icon: React.ReactNode }[] = [
    {
      id: "standard",
      label: t("settings.types.layout.standard"),
      desc: t("object.layout.standard.desc"),
      icon: <FileText size={13} />,
    },
    {
      id: "index_card",
      label: t("settings.types.layout.index_card"),
      desc: t("object.layout.indexCard.desc"),
      icon: <CreditCard size={13} />,
    },
    {
      id: "profile",
      label: t("settings.types.layout.profile"),
      desc: t("object.layout.profile.desc"),
      icon: <UserCircle2 size={13} />,
    },
    {
      id: "encyclopedia",
      label: t("settings.types.layout.encyclopedia"),
      desc: t("object.layout.encyclopedia.desc"),
      icon: <BookOpen size={13} />,
    },
  ];

  const changeableTypes = bootstrap.objectTypes.filter((ot) => ot.slug !== "daily_note");

  return (
    <div style={{ display: "flex", flexDirection: "column", height: "100%", overflow: "hidden" }}>
      {/* Clean Decluttered Capacities Topbar */}
      <div className="view-topbar">
        <div className="breadcrumbs">
          <button className="breadcrumb-btn" onClick={() => onOpenType(obj.typeId)}>
            <StudioIcon name={obj.typeIcon} size={13} color={obj.typeColor} />
            <span>{displayTypePlural}</span>
          </button>
          <ChevronRight size={13} style={{ color: "var(--text-muted)", flexShrink: 0 }} />
          <span
            style={{
              fontWeight: 500,
              color: "var(--text-primary)",
              overflow: "hidden",
              textOverflow: "ellipsis",
              whiteSpace: "nowrap",
            }}
          >
            {title || obj.title || t("common.untitled")}
          </span>
        </div>

        <div className="topbar-actions">
          {/* Capacities Authentic Page Settings Sliders Icon Button */}
          <button
            className={`icon-btn ${activePopover === "settings" ? "active" : ""}`}
            onClick={() => {
              setChangeTypeOpen(false);
              setActivePopover((cur) => (cur === "settings" ? null : "settings"));
            }}
            title={t("object.topbar.pageSettingsTooltip")}
          >
            <SlidersHorizontal size={14} />
          </button>

          <button
            className={`icon-btn ${obj.pinned ? "active" : ""}`}
            onClick={() => updateMeta({ id: obj.id, pinned: !obj.pinned })}
            title={obj.pinned ? t("object.topbar.unpinTooltip") : t("object.topbar.pinTooltip")}
          >
            <Pin size={14} />
          </button>
          {!isDraft && (
            <button
              className="icon-btn"
              onClick={() => onOpenInSidePanel(obj.id)}
              title={t("object.topbar.sidePanelTooltip")}
            >
              <PanelRight size={14} />
            </button>
          )}
          <button
            className={`icon-btn ${activePopover === "more" ? "active" : ""}`}
            onClick={() => {
              setChangeTypeOpen(false);
              setActivePopover((cur) => (cur === "more" ? null : "more"));
            }}
            title={t("object.topbar.moreTooltip")}
          >
            <MoreHorizontal size={15} />
          </button>

          {/* Capacities Authentic Page Settings Popover (SlidersHorizontal) */}
          {activePopover === "settings" && (
            <>
              <div className="popover-backdrop" onClick={() => setActivePopover(null)} />
              <div className="floating-popover topbar-popover" style={{ top: 36, right: 32, width: 282 }}>
                <div className="popover-heading">
                  {t("object.settings.pageLayout", { type: displayTypePlural })}
                </div>
                {layouts.map((l) => (
                  <button
                    key={l.id}
                    className={`popover-item ${pageLayout === l.id ? "active" : ""}`}
                    onClick={() => onChangeTypeLayout(obj.typeId, l.id)}
                  >
                    {l.icon}
                    <div style={{ flex: 1 }}>
                      <div style={{ fontWeight: 500, fontSize: 12.5 }}>{l.label}</div>
                      <div style={{ fontSize: 11, color: "var(--text-muted)" }}>{l.desc}</div>
                    </div>
                    {pageLayout === l.id && <Check size={13} />}
                  </button>
                ))}

                <div className="popover-sep" />
                {pageLayout === "standard" && (
                  <div
                    style={{
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "space-between",
                      padding: "6px 9px",
                      fontSize: 12.5,
                    }}
                  >
                    <span>{t("object.settings.wideLayout")}</span>
                    <button
                      type="button"
                      className={`toggle-switch ${effectiveWide ? "on" : ""}`}
                      onClick={() => {
                        if (!obj.wideMode && typeCfg.defaultWideLayout) {
                          patchTypeUiConfig({ defaultWideLayout: false });
                        } else {
                          updateMeta({ id: obj.id, wideMode: !obj.wideMode });
                        }
                      }}
                    />
                  </div>
                )}

                {(objType?.propertiesSchema.length || 0) > 0 && (
                  <div
                    style={{
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "space-between",
                      padding: "6px 9px",
                      fontSize: 12.5,
                    }}
                  >
                    <span>{t("object.settings.showProperties")}</span>
                    <button
                      type="button"
                      className={`toggle-switch ${showProperties ? "on" : ""}`}
                      onClick={() => setShowProperties((v) => !v)}
                    />
                  </div>
                )}

                <div className="popover-sep" />
                <div className="popover-heading">{t("object.settings.coverImage")}</div>
                <div style={{ display: "flex", flexDirection: "column", gap: 6, padding: "2px 8px 6px" }}>
                  <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 6 }}>
                    <span style={{ fontSize: 12, color: "var(--text-secondary)" }}>
                      {t("object.settings.size")}
                    </span>
                    <div className="segmented">
                      {(
                        [
                          ["wide", t("object.settings.wide")],
                          ["small", t("object.settings.small")],
                        ] as const
                      ).map(([mode, lbl]) => (
                        <button
                          key={mode}
                          type="button"
                          className={`seg-btn ${typeCfg.coverMode === mode ? "active" : ""}`}
                          style={{ height: 22, padding: "0 10px", fontSize: 11 }}
                          onClick={() => patchTypeUiConfig({ coverMode: mode })}
                        >
                          {lbl}
                        </button>
                      ))}
                    </div>
                  </div>
                  <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 6 }}>
                    <span style={{ fontSize: 12, color: "var(--text-secondary)" }}>
                      {t("object.settings.imageFit")}
                    </span>
                    <div className="segmented">
                      {(
                        [
                          ["cover", t("object.settings.crop")],
                          ["contain", t("object.settings.full")],
                        ] as const
                      ).map(([fit, lbl]) => (
                        <button
                          key={fit}
                          type="button"
                          className={`seg-btn ${typeCfg.coverFit === fit ? "active" : ""}`}
                          style={{ height: 22, padding: "0 10px", fontSize: 11 }}
                          onClick={() => patchTypeUiConfig({ coverFit: fit })}
                        >
                          {lbl}
                        </button>
                      ))}
                    </div>
                  </div>
                </div>
                <button
                  className="popover-item"
                  onClick={() => {
                    setActivePopover(null);
                    handlePickCoverImage();
                  }}
                >
                  <ImagePlus size={13} />
                  <span>
                    {obj.coverMediaId ? t("object.settings.changeCover") : t("object.settings.setCover")}
                  </span>
                </button>
                {obj.coverMediaId && (
                  <button
                    className="popover-item"
                    style={{ color: "var(--danger)" }}
                    onClick={() => {
                      setActivePopover(null);
                      handleRemoveCoverImage();
                    }}
                  >
                    <Trash2 size={13} />
                    <span>{t("object.settings.removeCover")}</span>
                  </button>
                )}

                <div className="popover-sep" />
                <div className="popover-heading">{t("object.settings.accentColor")}</div>
                <div style={{ display: "flex", gap: 5, flexWrap: "wrap", padding: "4px 8px 6px" }}>
                  {CURATED_COLORS.map((c) => (
                    <button
                      key={c}
                      type="button"
                      style={{
                        width: 19,
                        height: 19,
                        borderRadius: "50%",
                        border: c === accentColor ? "2px solid var(--text-primary)" : "1px solid transparent",
                        background: c,
                        cursor: "pointer",
                      }}
                      onClick={() => updateMeta({ id: obj.id, coverColor: c })}
                    />
                  ))}
                </div>
              </div>
            </>
          )}

          {/* Capacities Authentic More Actions Popover (...) */}
          {activePopover === "more" && (
            <>
              <div
                className="popover-backdrop"
                onClick={() => {
                  setActivePopover(null);
                  setChangeTypeOpen(false);
                }}
              />
              <div className="floating-popover topbar-popover" style={{ top: 36, right: 0, minWidth: 248 }}>
                {!isDraft && (
                  <button
                    className="popover-item"
                    onClick={() => {
                      setActivePopover(null);
                      onOpenInSidePanel(obj.id);
                    }}
                  >
                    <PanelRight size={14} />
                    <span>{t("object.more.openSidePanel")}</span>
                  </button>
                )}
                <button
                  className="popover-item"
                  onClick={() => {
                    setActivePopover(null);
                    updateMeta({ id: obj.id, pinned: !obj.pinned });
                  }}
                >
                  <Pin size={14} />
                  <span>{obj.pinned ? t("object.more.unpin") : t("object.more.pin")}</span>
                </button>

                <div className="popover-sep" />

                {/* Change Object Type (Expandable Submenu!) */}
                {obj.typeSlug !== "daily_note" && (
                  <>
                    <button
                      className={`popover-item ${changeTypeOpen ? "active" : ""}`}
                      onClick={() => setChangeTypeOpen((v) => !v)}
                    >
                      <ArrowLeftRight size={14} />
                      <span style={{ flex: 1 }}>{t("object.more.changeType")}</span>
                      {changeTypeOpen ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
                    </button>
                    {changeTypeOpen && (
                      <div className="change-type-list">
                        {changeableTypes.map((ot) => {
                          const current = ot.id === obj.typeId;
                          const otDisplay = typeName(ot);
                          return (
                            <button
                              key={ot.id}
                              className={`popover-item ${current ? "active" : ""}`}
                              style={{ padding: "5px 8px" }}
                              onClick={() => handleChangeObjectType(ot.id, otDisplay)}
                            >
                              <span
                                className="type-icon-pill"
                                style={{ ...getTypeBadgeStyle(ot.color), width: 18, height: 18 }}
                              >
                                <StudioIcon name={ot.icon} size={11} color={ot.color} />
                              </span>
                              <span style={{ flex: 1, fontSize: 12.5 }}>{otDisplay}</span>
                              {current && <Check size={12.5} />}
                            </button>
                          );
                        })}
                      </div>
                    )}
                  </>
                )}

                {onOpenTypeSettings && (
                  <button
                    className="popover-item"
                    onClick={() => {
                      setActivePopover(null);
                      onOpenTypeSettings(obj.typeId);
                    }}
                  >
                    <Settings2 size={14} />
                    <span>{t("object.more.typeSettings")}</span>
                  </button>
                )}

                <div className="popover-sep" />

                {!isDraft && (
                  <>
                    <button className="popover-item" onClick={handleDuplicate}>
                      <Copy size={14} />
                      <span>{t("object.more.duplicate")}</span>
                    </button>
                    <button className="popover-item" onClick={handleOpenHistory}>
                      <History size={14} />
                      <span>{t("object.more.revisions")}</span>
                    </button>
                  </>
                )}
                {typeTemplates.length > 0 && (
                  <>
                    <button
                      className={`popover-item ${applyTplOpen ? "active" : ""}`}
                      onClick={() => setApplyTplOpen((v) => !v)}
                    >
                      <Sparkles size={14} />
                      <span style={{ flex: 1 }}>{t("object.more.applyTemplate")}</span>
                      {applyTplOpen ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
                    </button>
                    {applyTplOpen && (
                      <div className="change-type-list">
                        {typeTemplates.map((tpl) => {
                          const col = tpl.coverColor || obj.typeColor;
                          return (
                            <button
                              key={tpl.id}
                              className="popover-item"
                              style={{ padding: "5px 8px" }}
                              onClick={() => void handleApplyTemplate(tpl, "auto")}
                            >
                              <span
                                className="type-icon-pill"
                                style={{ ...getTypeBadgeStyle(col), width: 18, height: 18 }}
                              >
                                <StudioIcon name={tpl.icon || obj.typeIcon} size={11} color={col} />
                              </span>
                              <span style={{ flex: 1, fontSize: 12.5 }}>{tpl.name}</span>
                            </button>
                          );
                        })}
                      </div>
                    )}
                  </>
                )}
                {!isDraft && (
                  <button
                    className="popover-item"
                    onClick={() => {
                      setActivePopover(null);
                      setApplyTplOpen(false);
                      setTplName(t("object.templateModal.defaultName", { title: title || obj.title }));
                      setTplDesc("");
                      setTplDefaultTitle("");
                      setTplIncludeProps(true);
                      setTplIncludeTags(true);
                      setTplIncludeCover(true);
                      setTplSetAsDefault(false);
                      setTplConfirmDeclassify(false);
                      setSaveTplOpen(true);
                    }}
                  >
                    <BookmarkPlus size={14} />
                    <span>{t("object.more.saveTemplate")}</span>
                  </button>
                )}
                <button className="popover-item" onClick={handleCopyMarkdown}>
                  <FileCode2 size={14} />
                  <span>{t("object.more.copyMarkdown")}</span>
                </button>
                {!isDraft && (
                  <button
                    className="popover-item"
                    onClick={() => {
                      setActivePopover(null);
                      onOpenLocalGraph(obj.id);
                    }}
                  >
                    <Network size={14} />
                    <span>{t("object.more.localGraph")}</span>
                  </button>
                )}
                <button className="popover-item" onClick={handleToggleConfidential}>
                  {obj.isConfidential ? (
                    <Lock size={14} style={{ color: "var(--success)" }} />
                  ) : (
                    <LockOpen size={14} />
                  )}
                  <span>
                    {obj.isConfidential
                      ? t("object.more.confidentialOff")
                      : t("object.more.confidentialOn")}
                  </span>
                </button>
                {isWeblink && weblinkUrl && (
                  <button
                    className="popover-item"
                    onClick={() => {
                      setActivePopover(null);
                      handleRefreshWeblinkMeta();
                    }}
                  >
                    <RefreshCw size={14} />
                    <span>{t("object.more.refreshWeblink")}</span>
                  </button>
                )}

                <div className="popover-sep" />
                <div className="more-stats-box">
                  <span>{t("object.more.statsWords", { count: obj.wordCount })}</span>
                  <span>
                    {t("object.more.statsChars", { count: charCount.toLocaleString(locale) })}
                  </span>
                  <span>{t("object.more.statsBlocks", { count: detail.blocks.length })}</span>
                </div>

                <div className="popover-sep" />
                <button
                  className="popover-item"
                  style={{ color: "var(--danger)" }}
                  onClick={handleSoftDelete}
                >
                  <Trash2 size={14} />
                  <span>{isDraft ? t("object.more.discardDraft") : t("object.more.delete")}</span>
                </button>
              </div>
            </>
          )}
        </div>
      </div>

      {/* Scrollable Page Body per Selected Capacities Layout */}
      <div className="view-scroll">
        {pageLayout === "index_card" ? (
          <div className="layout-index-card-bg">
            <div className="layout-index-card">
              <div className="layout-index-card-inner">
                {renderCoverBanner()}
                {renderHeaderBlock()}
                {renderTagsRow()}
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
                {renderBacklinks()}
              </div>
            </div>
          </div>
        ) : pageLayout === "profile" ? (
          <div className="layout-profile-grid">
            <aside className="profile-sidebar-card">
              <div
                className="profile-avatar-circle"
                style={{ background: accentColor, cursor: "pointer" }}
                onClick={handlePickCoverImage}
                title={t("object.profile.avatarTooltip")}
              >
                {obj.coverMediaId ? (
                  <MediaImage
                    mediaId={obj.coverMediaId}
                    scope={{
                      spaceId: obj.spaceId,
                      ownerKind: coverScopeOwnerKind,
                      ownerId: coverScopeOwnerId,
                      assetId: obj.coverMediaId,
                    }}
                    alt={obj.title || t("common.untitled")}
                  />
                ) : (
                  (title || obj.title).trim().slice(0, 1).toUpperCase() || "?"
                )}
              </div>
              <div style={{ textAlign: "center", marginBottom: 12 }}>
                <div style={{ fontWeight: 700, fontSize: 16 }}>
                  {title || obj.title || t("common.untitled")}
                </div>
                {subtitle && (
                  <div style={{ fontSize: 12.5, color: "var(--text-secondary)", marginTop: 4 }}>
                    {subtitle}
                  </div>
                )}
              </div>
              {renderTagsRow()}
              {renderProperties(true)}
            </aside>
            <div>
              {renderHeaderBlock()}
              {editorElement}
              {renderBacklinks()}
            </div>
          </div>
        ) : pageLayout === "encyclopedia" ? (
          <div className="object-page-container wide">
            {renderCoverBanner()}
            <div className="layout-encyclopedia-banner">
              {renderHeaderBlock()}
              {renderTagsRow()}
              {renderProperties()}
            </div>
            {headings.length > 0 && (
              <div className="encyclopedia-toc">
                <div style={{ fontSize: 11, fontWeight: 600, color: "var(--text-muted)", marginBottom: 6 }}>
                  {t("object.toc")}
                </div>
                <div style={{ display: "flex", flexWrap: "wrap", gap: "4px 12px" }}>
                  {headings.map((h) => (
                    <button
                      key={h.id}
                      type="button"
                      className="btn btn-sm btn-ghost"
                      style={{ height: 24, fontSize: 12 }}
                      onClick={() => scrollToBlock(h.id)}
                    >
                      • {stripInlineFormattingToPlainText(h.content)}
                    </button>
                  ))}
                </div>
              </div>
            )}
            {editorElement}
            {renderBacklinks()}
          </div>
        ) : (
          <div className={`object-page-container ${effectiveWide ? "wide" : ""}`}>
            {renderCoverBanner()}
            {renderHeaderBlock()}
            {renderTagsRow()}
            {renderProperties()}
            {editorElement}
            {renderBacklinks()}
          </div>
        )}
      </div>

      {/* Revision History Modal */}
      {historyOpen && (
        <div className="modal-backdrop" onClick={() => setHistoryOpen(false)}>
          <div className="modal-card" style={{ width: 540 }} onClick={(e) => e.stopPropagation()}>
            <div
              style={{
                padding: "14px 18px",
                borderBottom: "1px solid var(--border-subtle)",
                display: "flex",
                justifyContent: "space-between",
                alignItems: "center",
              }}
            >
              <span style={{ fontWeight: 700, fontSize: 14.5, display: "inline-flex", alignItems: "center", gap: 7 }}>
                <History size={15} /> {t("object.history.title", { title: title || obj.title })}
              </span>
              <button className="icon-btn" onClick={() => setHistoryOpen(false)}>
                <X size={15} />
              </button>
            </div>
            <div style={{ padding: 16, maxHeight: 420, overflowY: "auto" }}>
              {loadingRevisions ? (
                <div style={{ fontSize: 13, color: "var(--text-muted)", textAlign: "center", padding: 24 }}>
                  {t("object.history.loading")}
                </div>
              ) : revisions.length === 0 ? (
                <div style={{ fontSize: 13, color: "var(--text-muted)", textAlign: "center", padding: 24 }}>
                  {t("object.history.empty")}
                </div>
              ) : (
                <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                  {revisions.map((rev) => (
                    <div
                      key={rev.id}
                      style={{
                        display: "flex",
                        alignItems: "center",
                        justifyContent: "space-between",
                        gap: 10,
                        padding: "10px 12px",
                        borderRadius: 8,
                        border: "1px solid var(--border-base)",
                        background: "var(--bg-front)",
                      }}
                    >
                      <div style={{ minWidth: 0, flex: 1 }}>
                        <div style={{ display: "flex", alignItems: "center", gap: 7, fontWeight: 600, fontSize: 13 }}>
                          <span>Rev.{rev.revision} · {rev.title}</span>
                          {rev.isConflictBackup && (
                            <span className="file-badge-pill warning">
                              {t("object.history.conflictBadge")}
                            </span>
                          )}
                        </div>
                        <div style={{ fontSize: 11.5, color: "var(--text-muted)", marginTop: 2 }}>
                          {new Date(rev.createdAt).toLocaleString(locale)} ·{" "}
                          {t("object.history.blocksCount", { count: rev.blockCount })}
                        </div>
                        {rev.summary && (
                          <div
                            style={{
                              fontSize: 12,
                              color: "var(--text-secondary)",
                              marginTop: 4,
                              overflow: "hidden",
                              textOverflow: "ellipsis",
                              whiteSpace: "nowrap",
                            }}
                          >
                            {rev.summary}
                          </div>
                        )}
                      </div>
                      <button
                        type="button"
                        className="btn btn-sm"
                        onClick={() => handleRestoreRevision(rev.id)}
                      >
                        <RotateCcw size={12} /> {t("common.restore")}
                      </button>
                    </div>
                  ))}
                </div>
              )}
            </div>
          </div>
        </div>
      )}

      {/* Save as Template Modal */}
      {saveTplOpen && (
        <div className="modal-backdrop" onClick={() => setSaveTplOpen(false)}>
          <div className="modal-card" style={{ width: 480 }} onClick={(e) => e.stopPropagation()}>
            <div
              style={{
                padding: "14px 18px",
                borderBottom: "1px solid var(--border-subtle)",
                display: "flex",
                justifyContent: "space-between",
                alignItems: "center",
              }}
            >
              <span style={{ fontWeight: 700, fontSize: 14.5, display: "inline-flex", alignItems: "center", gap: 7 }}>
                <BookmarkPlus size={15} /> {t("object.templateModal.title", { type: displayTypeName })}
              </span>
              <button className="icon-btn" onClick={() => setSaveTplOpen(false)}>
                <X size={15} />
              </button>
            </div>
            <form onSubmit={handleSaveAsTemplate} style={{ padding: 18 }}>
              <div className="form-field">
                <label>{t("object.templateModal.nameLabel")}</label>
                <input
                  autoFocus
                  className="form-input"
                  value={tplName}
                  onChange={(e) => setTplName(e.target.value)}
                  required
                />
              </div>
              <div className="form-field">
                <label>{t("object.templateModal.descLabel")}</label>
                <input
                  className="form-input"
                  value={tplDesc}
                  onChange={(e) => setTplDesc(e.target.value)}
                  placeholder={t("object.templateModal.descPlaceholder")}
                />
              </div>
              {obj.typeSlug !== "daily_note" && (
                <div className="form-field">
                  <label>{t("object.templateModal.defaultTitleLabel")}</label>
                  <input
                    className="form-input"
                    value={tplDefaultTitle}
                    onChange={(e) => setTplDefaultTitle(e.target.value)}
                    placeholder={t("object.templateModal.defaultTitlePlaceholder")}
                  />
                </div>
              )}

              <div
                style={{
                  display: "grid",
                  gridTemplateColumns: "1fr 1fr",
                  gap: 8,
                  marginBottom: 12,
                  fontSize: 12.5,
                }}
              >
                <label style={{ display: "inline-flex", alignItems: "center", gap: 6, cursor: "pointer" }}>
                  <input
                    type="checkbox"
                    checked={tplIncludeProps}
                    onChange={(e) => setTplIncludeProps(e.target.checked)}
                  />
                  <span>{t("object.templateModal.includeProps")}</span>
                </label>
                <label style={{ display: "inline-flex", alignItems: "center", gap: 6, cursor: "pointer" }}>
                  <input
                    type="checkbox"
                    checked={tplIncludeTags}
                    onChange={(e) => setTplIncludeTags(e.target.checked)}
                  />
                  <span>{t("object.templateModal.includeTags")}</span>
                </label>
                <label style={{ display: "inline-flex", alignItems: "center", gap: 6, cursor: "pointer" }}>
                  <input
                    type="checkbox"
                    checked={tplIncludeCover}
                    onChange={(e) => setTplIncludeCover(e.target.checked)}
                  />
                  <span>{t("object.templateModal.includeCover")}</span>
                </label>
                <label style={{ display: "inline-flex", alignItems: "center", gap: 6, cursor: "pointer" }}>
                  <input
                    type="checkbox"
                    checked={tplSetAsDefault}
                    onChange={(e) => setTplSetAsDefault(e.target.checked)}
                  />
                  <span>{t("object.templateModal.setAsDefault", { type: displayTypeName })}</span>
                </label>
              </div>

              {obj.isConfidential && (
                <div
                  style={{
                    padding: "10px 12px",
                    borderRadius: 8,
                    border: "1px solid var(--warning)",
                    background: "var(--warning-soft)",
                    marginBottom: 12,
                    fontSize: 12,
                  }}
                >
                  <div style={{ fontWeight: 650, display: "flex", alignItems: "center", gap: 6, marginBottom: 4 }}>
                    <AlertTriangle size={13.5} style={{ color: "var(--warning)" }} />
                    <span>{t("object.templateModal.confidentialWarnTitle")}</span>
                  </div>
                  <div style={{ color: "var(--text-secondary)", marginBottom: 8 }}>
                    {t("object.templateModal.confidentialWarnBody")}
                  </div>
                  <label style={{ display: "inline-flex", alignItems: "center", gap: 6, fontWeight: 600, cursor: "pointer" }}>
                    <input
                      type="checkbox"
                      checked={tplConfirmDeclassify}
                      onChange={(e) => setTplConfirmDeclassify(e.target.checked)}
                    />
                    <span>{t("object.templateModal.confidentialConfirmLabel")}</span>
                  </label>
                </div>
              )}

              <div style={{ display: "flex", justifyContent: "flex-end", gap: 8, marginTop: 14 }}>
                <button type="button" className="btn btn-sm" onClick={() => setSaveTplOpen(false)}>
                  {t("common.cancel")}
                </button>
                {onOpenTemplateEditor && (
                  <button
                    type="button"
                    className="btn btn-sm"
                    disabled={!tplName.trim() || (obj.isConfidential && !tplConfirmDeclassify)}
                    onClick={() => void submitSaveTemplate(true)}
                  >
                    <Sparkles size={12.5} /> {t("object.templateModal.saveAndEditBtn")}
                  </button>
                )}
                <button
                  type="submit"
                  className="btn btn-sm btn-primary"
                  disabled={!tplName.trim() || (obj.isConfidential && !tplConfirmDeclassify)}
                >
                  {t("object.templateModal.saveBtn")}
                </button>
              </div>
            </form>
          </div>
        </div>
      )}
    </div>
  );
};
