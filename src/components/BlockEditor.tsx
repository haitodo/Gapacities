import React, {
  forwardRef,
  useCallback,
  useEffect,
  useImperativeHandle,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import { createPortal } from "react-dom";
import {
  AlertTriangle,
  Bold,
  Check,
  CheckSquare,
  ChevronDown,
  ChevronRight,
  Code,
  Code2,
  Copy,
  ExternalLink,
  FileText,
  Globe,
  Hash,
  Heading1,
  Heading2,
  Heading3,
  Image as ImageIcon,
  Info,
  Italic,
  Layers,
  Lightbulb,
  Link2,
  List,
  ListOrdered,
  Loader2,
  Minus,
  Quote,
  Sparkles,
  Strikethrough,
} from "lucide-react";
import { api, extractErrorCode, extractErrorMessage } from "../api/client";
import { loadLanguage, translate, useI18n, type TranslationKey } from "../i18n";
import type {
  Block,
  BlockInput,
  BlockType,
  CachedMediaAsset,
  ObjectDetail,
  ObjectSummary,
  ObjectType,
  SearchHit,
  Tag,
} from "../types/models";
import { BlockContextMenu, type BlockWidthMode } from "./BlockContextMenu";
import {
  BlockHandleTooltip,
  CapacitiesPlusIcon,
  CapacitiesSixDotsIcon,
  type HandleTooltipData,
} from "./BlockHandleIcons";
import { BlockSelectionBar } from "./BlockSelectionBar";
import { CURATED_COLORS, StudioIcon } from "./Icon";
import { MediaImage } from "./MediaImage";
import {
  computeBlockDropTarget,
  reorderBlocksByIds,
  serializeBlocksMarkdown,
  serializeBlocksPlainText,
  type BlockRectEntry,
} from "../utils/blockDnd";
import {
  enqueueObjectSave,
  notifyObjectUpdated,
  registerFlushHandler,
  subscribeObjectUpdated,
} from "../utils/flushRegistry";
import { loadImageAssetCached, primeImageAssetFromBlob } from "../utils/mediaCache";
import { getTagBadgeStyle, getTypeBadgeStyle } from "../utils/palette";
import type { EditorPreferences } from "../utils/preferences";
import {
  detectActiveInlineFormats,
  hasRichMarkup,
  RICH_INLINE_TOKEN_RE,
  toggleInlineFormat,
  type InlineFormat,
} from "../utils/richText";
import {
  computeSelectionToolbarPosition,
  findScrollContainer,
  measureTextareaSelectionRects,
} from "../utils/selectionToolbar";
import { createHistory, pushHistory, redoHistory, undoHistory, type HistoryStack } from "../utils/undoHistory";
import { extractHostname, isWeblinkAutoFetchEnabled, looksLikeStrictHttpUrl } from "../utils/url";

export interface BlockEditorHandle {
  focusFirstBlock: () => void;
  flush: () => Promise<void>;
  undo: () => void;
  redo: () => void;
}

interface BlockEditorProps {
  objectId: string;
  spaceId: string;
  initialBlocks: Block[];
  revision?: number;
  objectTypes: ObjectType[];
  tags?: Tag[];
  knownObjects?: ObjectSummary[];
  editorPrefs?: EditorPreferences;
  onAttachTag?: (tagId: string) => void;
  onBootstrapRefresh?: () => void;
  onFocusTitle?: () => void;
  onOpenAddWeblink?: (initialUrl?: string) => void;
  onSaved: (detail: ObjectDetail) => void;
  onConflict?: () => void;
  onOpenObject: (objectId: string, opts?: { newTab?: boolean; sidePanel?: boolean }) => void;
  onToast: (msg: string, kind?: "info" | "success" | "error") => void;
}

// Bounded LRU cache so inline @mentions render with their true Object Type icon & color
const MAX_MENTION_META_CACHE = 500;
const mentionTypeMetaCache = new Map<string, { icon: string; color: string }>();

function setMentionTypeMeta(id: string, meta: { icon: string; color: string }): void {
  if (mentionTypeMetaCache.has(id)) {
    mentionTypeMetaCache.delete(id);
  } else if (mentionTypeMetaCache.size >= MAX_MENTION_META_CACHE) {
    const oldest = mentionTypeMetaCache.keys().next().value;
    if (oldest) mentionTypeMetaCache.delete(oldest);
  }
  mentionTypeMetaCache.set(id, meta);
}

export function clearMentionTypeMetaCache(): void {
  mentionTypeMetaCache.clear();
}

interface LocalBlock {
  id: string;
  blockType: BlockType;
  content: string;
  props: Record<string, unknown>;
}

interface BlockDragState {
  draggingIds: Set<string>;
  anchorBlockId: string;
  pointerX: number;
  pointerY: number;
  insertIndex: number;
  indicatorY: number;
  indicatorLeft: number;
  indicatorWidth: number;
  isNoOp: boolean;
  previewLabel: string;
  count: number;
}

const NON_TEXT_BLOCK_TYPES: Set<BlockType> = new Set(["image", "object_ref", "divider"]);

const SLASH_OPTION_DEFS: {
  type: BlockType | "insert_image" | "insert_object_ref";
  labelKey: TranslationKey;
  descKey: TranslationKey;
  keywords: string;
  icon: React.ReactNode;
}[] = [
  { type: "paragraph", labelKey: "editor.slash.paragraph.label", descKey: "editor.slash.paragraph.desc", keywords: "text p paragraph テキスト", icon: <FileText size={14} /> },
  { type: "heading1", labelKey: "editor.slash.heading1.label", descKey: "editor.slash.heading1.desc", keywords: "h1 heading 1 title 見出し", icon: <Heading1 size={14} /> },
  { type: "heading2", labelKey: "editor.slash.heading2.label", descKey: "editor.slash.heading2.desc", keywords: "h2 heading 2 section 見出し", icon: <Heading2 size={14} /> },
  { type: "heading3", labelKey: "editor.slash.heading3.label", descKey: "editor.slash.heading3.desc", keywords: "h3 heading 3 見出し", icon: <Heading3 size={14} /> },
  { type: "todo", labelKey: "editor.slash.todo.label", descKey: "editor.slash.todo.desc", keywords: "todo task check checkbox タスク", icon: <CheckSquare size={14} /> },
  { type: "bullet", labelKey: "editor.slash.bullet.label", descKey: "editor.slash.bullet.desc", keywords: "bullet ul list 箇条書き", icon: <List size={14} /> },
  { type: "numbered", labelKey: "editor.slash.numbered.label", descKey: "editor.slash.numbered.desc", keywords: "number ol list 番号", icon: <ListOrdered size={14} /> },
  { type: "toggle", labelKey: "editor.slash.toggle.label", descKey: "editor.slash.toggle.desc", keywords: "toggle collapse accordion トグル 折りたたみ", icon: <ChevronRight size={14} /> },
  { type: "callout", labelKey: "editor.slash.callout.label", descKey: "editor.slash.callout.desc", keywords: "callout info tip warning note コールアウト", icon: <Lightbulb size={14} /> },
  { type: "quote", labelKey: "editor.slash.quote.label", descKey: "editor.slash.quote.desc", keywords: "quote citation 引用", icon: <Quote size={14} /> },
  { type: "code", labelKey: "editor.slash.code.label", descKey: "editor.slash.code.desc", keywords: "code snippet sql rust コード", icon: <Code2 size={14} /> },
  { type: "group", labelKey: "editor.slash.group.label", descKey: "editor.slash.group.desc", keywords: "group container box グループ", icon: <Layers size={14} /> },
  { type: "divider", labelKey: "editor.slash.divider.label", descKey: "editor.slash.divider.desc", keywords: "divider hr line 区切り線", icon: <Minus size={14} /> },
  { type: "insert_object_ref", labelKey: "editor.slash.embed.label", descKey: "editor.slash.embed.desc", keywords: "embed link card object ref 埋込 カード", icon: <Link2 size={14} /> },
  { type: "insert_image", labelKey: "editor.slash.image.label", descKey: "editor.slash.image.desc", keywords: "image photo picture media 画像", icon: <ImageIcon size={14} /> },
];

const TEXT_BLOCK_TYPES: Set<BlockType> = new Set([
  "paragraph",
  "heading1",
  "heading2",
  "heading3",
  "todo",
  "bullet",
  "numbered",
  "quote",
  "callout",
  "toggle",
]);

function makeClientId(): string {
  return `blk_${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 8)}`;
}

function fileToBase64(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const res = String(reader.result || "");
      const idx = res.indexOf(",");
      resolve(idx >= 0 ? res.slice(idx + 1) : res);
    };
    reader.onerror = () => reject(new Error(translate(loadLanguage(), "editor.imageReadError")));
    reader.readAsDataURL(file);
  });
}

/** Renders rich inline mentions (@[[id|title]]), clickable URLs, tags, bold, italic, and inline code cleanly. */
const RichInlineText: React.FC<{
  text: string;
  placeholder?: string;
  className?: string;
  tags?: Tag[];
  showInlineTypeIcons?: boolean;
  onActivateEdit: () => void;
  onOpenObject: (id: string, opts?: { newTab?: boolean; sidePanel?: boolean }) => void;
}> = React.memo(({
  text,
  placeholder,
  className,
  tags = [],
  showInlineTypeIcons = true,
  onActivateEdit,
  onOpenObject,
}) => {
  const { t } = useI18n();
  if (!text) {
    return (
      <div className={`block-rich-display empty ${className || ""}`} onClick={onActivateEdit}>
        {placeholder || ""}
      </div>
    );
  }

  let key = 0;

  const renderInlineSegment = (segment: string, depth = 0): React.ReactNode[] => {
    const tokenRe = new RegExp(RICH_INLINE_TOKEN_RE.source, "g");
    const nodes: React.ReactNode[] = [];
    let lastIndex = 0;
    let match: RegExpExecArray | null;

    while ((match = tokenRe.exec(segment)) !== null) {
      if (match.index > lastIndex) {
        nodes.push(segment.slice(lastIndex, match.index));
      }
      const token = match[0];
      if (match[2] && match[3]) {
        const targetId = match[2];
        const label = match[3];
        const typeMeta = mentionTypeMetaCache.get(targetId);
        nodes.push(
          <button
            key={`m_${key++}`}
            type="button"
            className="inline-mention"
            title={t("editor.mentionTooltip")}
            onClick={(e) => {
              e.stopPropagation();
              onOpenObject(targetId, { newTab: e.ctrlKey || e.metaKey, sidePanel: e.shiftKey });
            }}
          >
            {showInlineTypeIcons &&
              (typeMeta ? (
                <StudioIcon name={typeMeta.icon} size={12.5} color={typeMeta.color} />
              ) : (
                <FileText size={12} style={{ color: "var(--text-muted)" }} />
              ))}
            <span>{label}</span>
          </button>,
        );
      } else if (/^https?:\/\//i.test(token)) {
        nodes.push(
          <a
            key={`u_${key++}`}
            className="inline-url-link"
            title={t("common.openInBrowser")}
            onClick={(e) => {
              e.preventDefault();
              e.stopPropagation();
              api.openExternalUrl(token).catch(() => {});
            }}
          >
            {token}
          </a>,
        );
      } else if (token.startsWith("`") && token.endsWith("`")) {
        nodes.push(
          <code key={`c_${key++}`} className="inline-code-span">
            {token.slice(1, -1)}
          </code>,
        );
      } else if (token.startsWith("***") && token.endsWith("***") && token.length > 6) {
        const inner = token.slice(3, -3);
        nodes.push(
          <strong key={`bi_${key++}`}>
            <em>{depth < 3 ? renderInlineSegment(inner, depth + 1) : inner}</em>
          </strong>,
        );
      } else if (token.startsWith("**") && token.endsWith("**")) {
        const inner = token.slice(2, -2);
        nodes.push(
          <strong key={`b_${key++}`}>
            {depth < 3 ? renderInlineSegment(inner, depth + 1) : inner}
          </strong>,
        );
      } else if (token.startsWith("~~") && token.endsWith("~~")) {
        const inner = token.slice(2, -2);
        nodes.push(
          <del key={`s_${key++}`}>
            {depth < 3 ? renderInlineSegment(inner, depth + 1) : inner}
          </del>,
        );
      } else if (token.startsWith("*") && token.endsWith("*")) {
        const inner = token.slice(1, -1);
        nodes.push(
          <em key={`i_${key++}`}>
            {depth < 3 ? renderInlineSegment(inner, depth + 1) : inner}
          </em>,
        );
      } else if (token.startsWith("#")) {
        const tagName = token.slice(1).toLowerCase();
        const matchedTag = tags.find((t) => t.name.toLowerCase() === tagName);
        nodes.push(
          <span
            key={`t_${key++}`}
            className="inline-tag-chip"
            style={matchedTag ? getTagBadgeStyle(matchedTag.color) : undefined}
          >
            {token}
          </span>,
        );
      } else {
        nodes.push(token);
      }
      lastIndex = match.index + token.length;
    }
    if (lastIndex < segment.length) {
      nodes.push(segment.slice(lastIndex));
    }
    return nodes;
  };

  return (
    <div className={`block-rich-display ${className || ""}`} onClick={onActivateEdit}>
      {renderInlineSegment(text)}
    </div>
  );
});

const AutoTextarea: React.FC<{
  value: string;
  placeholder?: string;
  className?: string;
  autoFocus?: boolean;
  noWrap?: boolean;
  spellCheck?: boolean;
  onChange: (val: string) => void;
  onKeyDown?: (e: React.KeyboardEvent<HTMLTextAreaElement>) => void;
  onKeyUp?: (e: React.KeyboardEvent<HTMLTextAreaElement>) => void;
  onMouseDown?: (e: React.MouseEvent<HTMLTextAreaElement>) => void;
  onPaste?: (e: React.ClipboardEvent<HTMLTextAreaElement>) => void;
  onSelect?: (e: React.SyntheticEvent<HTMLTextAreaElement>) => void;
  onCompositionStart?: () => void;
  onCompositionEnd?: (e: React.CompositionEvent<HTMLTextAreaElement>) => void;
  onFocus?: () => void;
  onBlur?: () => void;
  inputRef?: (el: HTMLTextAreaElement | null) => void;
}> = React.memo(({
  value,
  placeholder,
  className,
  autoFocus,
  noWrap,
  spellCheck = true,
  onChange,
  onKeyDown,
  onKeyUp,
  onMouseDown,
  onPaste,
  onSelect,
  onCompositionStart,
  onCompositionEnd,
  onFocus,
  onBlur,
  inputRef,
}) => {
  const ref = useRef<HTMLTextAreaElement | null>(null);
  const inputRefLatest = useRef(inputRef);
  inputRefLatest.current = inputRef;

  const setElRef = useCallback((el: HTMLTextAreaElement | null) => {
    ref.current = el;
    inputRefLatest.current?.(el);
  }, []);

  const syncHeight = useCallback(() => {
    const el = ref.current;
    if (!el) return;
    el.style.height = "0px";
    el.style.height = `${Math.max(el.scrollHeight, 26)}px`;
  }, []);

  useLayoutEffect(() => {
    syncHeight();
  }, [value, className, noWrap, syncHeight]);

  useEffect(() => {
    const el = ref.current;
    if (!el || typeof ResizeObserver === "undefined") return;
    let lastWidth = el.clientWidth;
    const ro = new ResizeObserver(() => {
      const w = el.clientWidth;
      if (w !== lastWidth && w > 0) {
        lastWidth = w;
        syncHeight();
      }
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, [syncHeight]);

  return (
    <textarea
      ref={setElRef}
      rows={1}
      wrap={noWrap ? "off" : undefined}
      spellCheck={spellCheck}
      style={noWrap ? { whiteSpace: "pre", overflowX: "auto" } : undefined}
      value={value}
      placeholder={placeholder}
      className={className}
      autoFocus={autoFocus}
      onChange={(e) => onChange(e.target.value)}
      onKeyDown={onKeyDown}
      onKeyUp={onKeyUp}
      onMouseDown={onMouseDown}
      onPaste={onPaste}
      onSelect={onSelect}
      onCompositionStart={onCompositionStart}
      onCompositionEnd={onCompositionEnd}
      onFocus={onFocus}
      onBlur={onBlur}
    />
  );
});

const EmbeddedObjectCard: React.FC<{
  refObjectId: string;
  display: "inline" | "small_card" | "wide_card" | "embed";
  onChangeDisplay: (d: "inline" | "small_card" | "wide_card" | "embed") => void;
  onOpen: (id: string, opts?: { newTab?: boolean; sidePanel?: boolean }) => void;
}> = React.memo(({ refObjectId, display, onChangeDisplay, onOpen }) => {
  const { t, typeName } = useI18n();
  const [detail, setDetail] = useState<ObjectDetail | null>(null);
  const [loadFailed, setLoadFailed] = useState(false);

  useEffect(() => {
    let alive = true;
    setLoadFailed(false);
    api
      .getObjectDetail(refObjectId)
      .then((d) => {
        if (alive) setDetail(d);
      })
      .catch(() => {
        if (alive) {
          setDetail(null);
          setLoadFailed(true);
        }
      });
    return () => {
      alive = false;
    };
  }, [refObjectId]);

  if (loadFailed) {
    return (
      <div className="embed-ref-inline" style={{ opacity: 0.7 }}>
        <AlertTriangle size={13} /> {t("common.unexpectedError")}
      </div>
    );
  }

  if (!detail) {
    return (
      <div className="embed-ref-inline" style={{ opacity: 0.6 }}>
        <Link2 size={13} /> {t("editor.loadingRef")}
      </div>
    );
  }

  const obj = detail.object;
  const isWeblink = obj.typeSlug === "weblink";
  const weblinkUrl = typeof obj.properties?.url === "string" ? obj.properties.url : "";
  const weblinkSource =
    typeof obj.properties?.source === "string" && obj.properties.source
      ? obj.properties.source
      : weblinkUrl
        ? extractHostname(weblinkUrl)
        : "";
  const faviconDataUrl =
    typeof obj.properties?.faviconDataUrl === "string" ? obj.properties.faviconDataUrl : null;

  const openHandler = (e: React.MouseEvent) => {
    onOpen(obj.id, { newTab: e.ctrlKey || e.metaKey, sidePanel: e.shiftKey });
  };

  if (display === "inline") {
    return (
      <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
        <button className="embed-ref-inline" onClick={openHandler}>
          {faviconDataUrl ? (
            <img src={faviconDataUrl} alt="" className="weblink-favicon" style={{ width: 14, height: 14 }} />
          ) : (
            <StudioIcon name={obj.icon || obj.typeIcon} size={13} color={obj.typeColor} />
          )}
          <span>{obj.title}</span>
          <span style={{ fontSize: 11, color: "var(--text-muted)" }}>{typeName(obj.typeName, obj.typeSlug)}</span>
        </button>
        <button
          className="btn btn-sm btn-ghost"
          style={{ height: 24, fontSize: 11 }}
          onClick={() => onChangeDisplay("wide_card")}
          title={t("editor.switchToCard")}
        >
          {t("editor.cardBtn")}
        </button>
      </div>
    );
  }

  return (
    <div
      className="embed-ref-card"
      onClick={openHandler}
    >
      <div className="embed-ref-inner">
        <div
          className={
            obj.coverMediaId && display !== "small_card" ? "embed-ref-weblink-grid" : undefined
          }
        >
          <div style={{ minWidth: 0 }}>
            <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
              <div style={{ display: "flex", alignItems: "center", gap: 7, minWidth: 0 }}>
                {faviconDataUrl ? (
                  <img src={faviconDataUrl} alt="" className="weblink-favicon" />
                ) : (
                  <span
                    className="type-icon-pill"
                    style={getTypeBadgeStyle(obj.typeColor)}
                  >
                    <StudioIcon name={obj.icon || obj.typeIcon} size={12.5} color={obj.typeColor} />
                  </span>
                )}
                <span
                  style={{
                    fontWeight: 600,
                    fontSize: 14,
                    overflow: "hidden",
                    textOverflow: "ellipsis",
                    whiteSpace: "nowrap",
                  }}
                >
                  {obj.title}
                </span>
                <span
                  className="badge-pill"
                  style={{ ...getTypeBadgeStyle(obj.typeColor), flexShrink: 0 }}
                >
                  {isWeblink && weblinkSource ? weblinkSource : typeName(obj.typeName, obj.typeSlug)}
                </span>
              </div>

              <div
                style={{ display: "flex", alignItems: "center", gap: 4, flexShrink: 0 }}
                onClick={(e) => e.stopPropagation()}
              >
                {isWeblink && weblinkUrl && (
                  <button
                    className="icon-btn"
                    style={{ width: 24, height: 24 }}
                    title={t("common.openInBrowser")}
                    onClick={() => api.openExternalUrl(weblinkUrl).catch(() => {})}
                  >
                    <ExternalLink size={12.5} />
                  </button>
                )}
                <div className="segmented">
                  {(["inline", "small_card", "wide_card", "embed"] as const).map((m) => (
                    <button
                      key={m}
                      className={`seg-btn ${display === m ? "active" : ""}`}
                      style={{ height: 21, padding: "0 6px", fontSize: 10.5 }}
                      onClick={() => onChangeDisplay(m)}
                    >
                      {m === "inline"
                        ? t("editor.embed.inline")
                        : m === "small_card"
                          ? t("editor.embed.small")
                          : m === "wide_card"
                            ? t("editor.embed.wide")
                            : t("editor.embed.embed")}
                    </button>
                  ))}
                </div>
              </div>
            </div>

            {(display === "wide_card" || display === "embed") && obj.subtitle && (
              <div
                style={{
                  fontSize: 12.5,
                  color: "var(--text-secondary)",
                  marginTop: 6,
                  lineHeight: 1.5,
                  display: "-webkit-box",
                  WebkitLineClamp: 2,
                  WebkitBoxOrient: "vertical",
                  overflow: "hidden",
                }}
              >
                {obj.subtitle}
              </div>
            )}

            {isWeblink && weblinkUrl && display !== "small_card" && (
              <div className="weblink-url-text" style={{ marginTop: 6 }}>
                {weblinkUrl}
              </div>
            )}

            {!isWeblink && display !== "small_card" && obj.excerpt && (
              <div style={{ fontSize: 12.5, color: "var(--text-muted)", marginTop: 6, lineHeight: 1.5 }}>
                {obj.excerpt}
              </div>
            )}
          </div>

          {obj.coverMediaId && display !== "small_card" && (
            <MediaImage mediaId={obj.coverMediaId} alt={obj.title} className="embed-ref-thumb" />
          )}
        </div>

        {display === "embed" && detail.blocks.length > 0 && (
          <div
            style={{
              marginTop: 10,
              paddingTop: 10,
              borderTop: "1px solid var(--border-subtle)",
              display: "flex",
              flexDirection: "column",
              gap: 4,
              fontSize: 13,
            }}
          >
            {detail.blocks.slice(0, 6).map((b) => (
              <div key={b.id} style={{ color: "var(--text-secondary)" }}>
                {b.content.replace(/@\[\[[^|\]]+\|([^\]]+)\]\]/g, "@$1")}
              </div>
            ))}
          </div>
        )}
      </div>
    </div>
  );
});

const LocalImageBlock: React.FC<{ mediaId: string; caption: string; onCaptionChange: (v: string) => void }> = React.memo(({
  mediaId,
  caption,
  onCaptionChange,
}) => {
  const { t } = useI18n();
  const [asset, setAsset] = useState<CachedMediaAsset | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let alive = true;
    setError(null);
    setAsset(null);
    loadImageAssetCached(mediaId)
      .then((a) => {
        if (alive) setAsset(a);
      })
      .catch((e) => {
        if (alive) setError(extractErrorMessage(e));
      });
    return () => {
      alive = false;
    };
  }, [mediaId]);

  if (error) {
    return (
      <div className="block-callout warning">
        <AlertTriangle size={15} />
        <span>{t("editor.imageIntegrityError", { error })}</span>
      </div>
    );
  }
  if (!asset) {
    return <div className="skeleton-box" style={{ height: 180, width: "100%", borderRadius: 10 }} />;
  }

  return (
    <figure style={{ margin: "6px 0" }}>
      <img
        src={asset.objectUrl}
        alt={caption || asset.filename}
        style={{
          maxWidth: "100%",
          maxHeight: 460,
          borderRadius: 10,
          boxShadow: "var(--shadow-card)",
          display: "block",
        }}
      />
      <input
        type="text"
        value={caption}
        onChange={(e) => onCaptionChange(e.target.value)}
        placeholder={t("editor.imageCaptionPlaceholder", { filename: asset.filename })}
        style={{
          marginTop: 6,
          width: "100%",
          border: "none",
          outline: "none",
          background: "transparent",
          fontSize: 12,
          color: "var(--text-muted)",
        }}
      />
    </figure>
  );
});

export const BlockEditor = forwardRef<BlockEditorHandle, BlockEditorProps>(
  (
    {
      objectId,
      spaceId,
      initialBlocks,
      revision,
      objectTypes,
      tags = [],
      knownObjects = [],
      editorPrefs,
      onAttachTag,
      onBootstrapRefresh,
      onFocusTitle,
      onOpenAddWeblink,
      onSaved,
      onConflict,
      onOpenObject,
      onToast,
    },
    ref,
  ) => {
    const { lang, t, typeName, typePlural } = useI18n();
    const toLocalBlocks = (src: Block[]): LocalBlock[] =>
      src.length > 0
        ? src.map((b) => ({
            id: b.id,
            blockType: b.blockType,
            content: b.content,
            props: b.props || {},
          }))
        : [{ id: makeClientId(), blockType: "paragraph", content: "", props: {} }];

    // Prime mention type icon/color cache from known objects (e.g. outgoingLinks / pinned / recent)
    useEffect(() => {
      for (const o of knownObjects) {
        setMentionTypeMeta(o.id, { icon: o.icon || o.typeIcon, color: o.typeColor });
      }
    }, [knownObjects]);

    const [blocks, setBlocks] = useState<LocalBlock[]>(() => toLocalBlocks(initialBlocks));

    const [focusedBlockId, setFocusedBlockId] = useState<string | null>(null);
    const [textSelection, setTextSelection] = useState<null | {
      blockId: string;
      start: number;
      end: number;
    }>(null);
    const [selectedIds, setSelectedIds] = useState<Set<string>>(new Set());
    const [blockMenu, setBlockMenu] = useState<null | { blockId: string; anchorEl: HTMLElement }>(null);
    const [dragState, setDragState] = useState<BlockDragState | null>(null);
    const [hoveredHandle, setHoveredHandle] = useState<HandleTooltipData | null>(null);
    const [isTypingInEditor, setIsTypingInEditor] = useState<boolean>(false);

    // Smart URL paste banner (Capacities signature!)
    const [urlPastePrompt, setUrlPastePrompt] = useState<null | {
      blockId: string;
      url: string;
      converting: boolean;
    }>(null);

    // Popovers: Slash (/), Mention (@ or [[), Quick-Create (+), Inline Tag (#)
    const [popover, setPopover] = useState<
      | null
      | { kind: "slash"; blockId: string; query: string; index: number }
      | {
          kind: "mention";
          blockId: string;
          query: string;
          index: number;
          mode: "inline" | "card";
          trigger: "@" | "[[";
        }
      | { kind: "quick_create"; blockId: string; query: string; index: number }
      | { kind: "tag"; blockId: string; query: string; index: number }
    >(null);
    const [mentionHits, setMentionHits] = useState<SearchHit[]>([]);
    const [copiedBlockId, setCopiedBlockId] = useState<string | null>(null);

    const editorRootRef = useRef<HTMLDivElement | null>(null);
    const refsMap = useRef<Map<string, HTMLTextAreaElement>>(new Map());
    const blockRowRefsMap = useRef<Map<string, HTMLDivElement>>(new Map());
    const gripBtnRefsMap = useRef<Map<string, HTMLButtonElement>>(new Map());
    const saveTimerRef = useRef<number | null>(null);
    const latestBlocksRef = useRef<LocalBlock[]>(blocks);
    const focusedBlockIdRef = useRef<string | null>(focusedBlockId);
    const selectedIdsRef = useRef<Set<string>>(selectedIds);
    const blockMenuRef = useRef<null | { blockId: string; anchorEl: HTMLElement }>(blockMenu);
    const dragStateRef = useRef<BlockDragState | null>(dragState);
    const lastSelectionAnchorIdRef = useRef<string | null>(null);
    const lastMousePosRef = useRef<{ x: number; y: number } | null>(null);
    const dragCleanupRef = useRef<(() => void) | null>(null);
    const objectIdRef = useRef<string>(objectId);
    const revisionRef = useRef<number | undefined>(revision);
    const dirtyTargetRef = useRef<{ objectId: string; blocks: LocalBlock[]; revision?: number } | null>(
      null,
    );
    const inFlightSaveRef = useRef<Promise<void>>(Promise.resolve());
    const historyRef = useRef<HistoryStack<LocalBlock[]>>(createHistory(blocks));
    const editorInstanceKeyRef = useRef<string>(`blk_ed_${Math.random().toString(36).slice(2, 8)}`);

    // Floating selection toolbar state refs (Capacities-faithful drag/scroll/IME handling)
    const toolbarRef = useRef<HTMLDivElement | null>(null);
    const isPointerSelectingRef = useRef<boolean>(false);
    const pointerSelectBlockIdRef = useRef<string | null>(null);
    const isComposingRef = useRef<boolean>(false);
    const pendingSelectionRef = useRef<{ blockId: string; start: number; end: number } | null>(null);
    const scrollRafRef = useRef<number | null>(null);
    const mouseupRafRef = useRef<number | null>(null);

    // Stable callback refs so executeSave / flushPending never break the 360ms debounce on parent re-renders!
    const onSavedRef = useRef(onSaved);
    const onConflictRef = useRef(onConflict);
    const onToastRef = useRef(onToast);
    const langRef = useRef(lang);
    onSavedRef.current = onSaved;
    onConflictRef.current = onConflict;
    onToastRef.current = onToast;
    langRef.current = lang;

    // Track revisions saved by THIS editor instance so external updates (revision restore / task toggle / side panel)
    // always sync into blocks while our own save echo never resets history or caret!
    const ownSavedRevisionsRef = useRef<Set<number>>(new Set());
    const mountedObjectIdRef = useRef<string>(objectId);
    const refCallbacksMapRef = useRef<Map<string, (el: HTMLTextAreaElement | null) => void>>(new Map());

    const getInputRefCallback = useCallback((blockId: string) => {
      let cb = refCallbacksMapRef.current.get(blockId);
      if (!cb) {
        cb = (el: HTMLTextAreaElement | null) => {
          if (el) {
            refsMap.current.set(blockId, el);
          } else {
            refsMap.current.delete(blockId);
          }
        };
        refCallbacksMapRef.current.set(blockId, cb);
      }
      return cb;
    }, []);

    latestBlocksRef.current = blocks;
    focusedBlockIdRef.current = focusedBlockId;
    selectedIdsRef.current = selectedIds;
    blockMenuRef.current = blockMenu;
    dragStateRef.current = dragState;

    const focusBlock = useCallback((id: string, caretOffset?: number | "end") => {
      focusedBlockIdRef.current = id;
      setFocusedBlockId(id);
      setBlockMenu(null);
      setSelectedIds((cur) => (cur.size > 0 ? new Set() : cur));
      requestAnimationFrame(() => {
        const el = refsMap.current.get(id);
        if (el) {
          el.focus();
          const pos =
            caretOffset === undefined || caretOffset === "end"
              ? el.value.length
              : Math.max(0, Math.min(el.value.length, caretOffset));
          el.setSelectionRange(pos, pos);
        }
      });
    }, []);

    const executeSave = useCallback(
      (targetId: string, snapBlocks: LocalBlock[], fallbackRev?: number): Promise<void> => {
        const payload: BlockInput[] = snapBlocks.map((b) => ({
          id: b.id,
          blockType: b.blockType,
          content: b.content,
          props: b.props,
        }));
        const queued = enqueueObjectSave(targetId, async () => {
          // Read the live revision AFTER prior queued saves (blocks or meta) complete!
          const liveRev =
            objectIdRef.current === targetId ? revisionRef.current : fallbackRev;
          try {
            const detail = await api.saveObjectBlocks(targetId, payload, liveRev);
            if (objectIdRef.current === targetId) {
              ownSavedRevisionsRef.current.add(detail.object.revision);
              revisionRef.current = detail.object.revision;
              onSavedRef.current(detail);
            }
            notifyObjectUpdated(detail);
          } catch (e) {
            if (extractErrorCode(e) === "CONFLICT") {
              if (objectIdRef.current === targetId) {
                onToastRef.current(extractErrorMessage(e), "error");
                onConflictRef.current?.();
              }
            } else {
              // Preserve dirty snapshot on transient error so edits are NOT silently lost!
              if (objectIdRef.current === targetId && !dirtyTargetRef.current) {
                dirtyTargetRef.current = {
                  objectId: targetId,
                  blocks: snapBlocks,
                  revision: liveRev,
                };
              }
              onToastRef.current(
                translate(langRef.current, "editor.saveFailed", { error: extractErrorMessage(e) }),
                "error",
              );
            }
          }
        });
        inFlightSaveRef.current = queued;
        return queued;
      },
      [],
    );

    const flushPending = useCallback(async (): Promise<void> => {
      if (saveTimerRef.current !== null) {
        window.clearTimeout(saveTimerRef.current);
        saveTimerRef.current = null;
      }
      const pending = dirtyTargetRef.current;
      if (pending) {
        dirtyTargetRef.current = null;
        await executeSave(pending.objectId, pending.blocks, pending.revision);
      } else {
        await inFlightSaveRef.current;
      }
    }, [executeSave]);

    const scheduleSave = useCallback(
      (nextBlocks: LocalBlock[], immediate = false) => {
        dirtyTargetRef.current = {
          objectId: objectIdRef.current,
          blocks: nextBlocks,
          revision: revisionRef.current,
        };
        if (saveTimerRef.current !== null) {
          window.clearTimeout(saveTimerRef.current);
          saveTimerRef.current = null;
        }
        if (immediate) {
          void flushPending();
        } else {
          saveTimerRef.current = window.setTimeout(() => {
            saveTimerRef.current = null;
            void flushPending();
          }, 360);
        }
      },
      [flushPending],
    );

    const applyHistoryBlocks = useCallback(
      (nextBlocks: LocalBlock[]) => {
        latestBlocksRef.current = nextBlocks;
        setBlocks(nextBlocks);
        scheduleSave(nextBlocks, true);
      },
      [scheduleSave],
    );

    const handleUndo = useCallback(() => {
      const nextStack = undoHistory(historyRef.current);
      if (!nextStack) return;
      historyRef.current = nextStack;
      setTextSelection(null);
      setBlockMenu(null);
      applyHistoryBlocks(nextStack.present);
    }, [applyHistoryBlocks]);

    const handleRedo = useCallback(() => {
      const nextStack = redoHistory(historyRef.current);
      if (!nextStack) return;
      historyRef.current = nextStack;
      setTextSelection(null);
      setBlockMenu(null);
      applyHistoryBlocks(nextStack.present);
    }, [applyHistoryBlocks]);

    useImperativeHandle(
      ref,
      () => ({
        focusFirstBlock: () => {
          const first = latestBlocksRef.current[0];
          if (first) focusBlock(first.id, "end");
        },
        flush: flushPending,
        undo: handleUndo,
        redo: handleRedo,
      }),
      [focusBlock, flushPending, handleUndo, handleRedo],
    );

    // Register with global unsaved-edit flush registry (window close / vault lock / route switch)
    useEffect(() => {
      return registerFlushHandler(editorInstanceKeyRef.current, flushPending);
    }, [flushPending]);

    // Flush any pending unsaved blocks and tear down any active drag session on actual unmount ONLY
    useEffect(() => {
      return () => {
        dragCleanupRef.current?.();
        void flushPending();
      };
    }, [flushPending]);

    // Dismiss handle hover tooltip on scroll so it never lingers detached
    useEffect(() => {
      if (!hoveredHandle) return;
      const clearTip = () => setHoveredHandle(null);
      window.addEventListener("scroll", clearTip, true);
      return () => window.removeEventListener("scroll", clearTip, true);
    }, [hoveredHandle]);

    // Clear block selection when clicking outside blocks, handles, menu, and bottom action bar
    useEffect(() => {
      if (selectedIds.size === 0) return;
      const onPointerDown = (e: PointerEvent) => {
        const target = e.target as HTMLElement | null;
        if (!target) return;
        if (target.closest(".cap-block-menu")) return;
        if (target.closest(".block-selection-rail")) return;
        if (target.closest(".block-handle-btn")) return;
        if ((e.ctrlKey || e.metaKey) && e.shiftKey && target.closest(".block-row")) return;
        setBlockMenu(null);
        setSelectedIds(new Set());
      };
      document.addEventListener("pointerdown", onPointerDown, true);
      return () => document.removeEventListener("pointerdown", onPointerDown, true);
    }, [selectedIds.size]);

    // Reset blocks when switching object — skipping redundant double-reset on initial mount!
    useEffect(() => {
      if (mountedObjectIdRef.current === objectId) {
        return;
      }
      mountedObjectIdRef.current = objectId;
      dragCleanupRef.current?.();
      void flushPending();
      objectIdRef.current = objectId;
      revisionRef.current = revision;
      ownSavedRevisionsRef.current.clear();
      refCallbacksMapRef.current.clear();
      blockRowRefsMap.current.clear();
      gripBtnRefsMap.current.clear();
      const fresh = toLocalBlocks(initialBlocks);
      latestBlocksRef.current = fresh;
      historyRef.current = createHistory(fresh);
      setBlocks(fresh);
      setFocusedBlockId(null);
      setTextSelection(null);
      setSelectedIds(new Set());
      setPopover(null);
      setBlockMenu(null);
      setDragState(null);
      setHoveredHandle(null);
      setIsTypingInEditor(false);
      setUrlPastePrompt(null);
    }, [objectId]);

    const blocksDifferFromLocal = (local: LocalBlock[], incoming: Block[]): boolean => {
      const normalized = toLocalBlocks(incoming);
      if (local.length !== normalized.length) return true;
      for (let i = 0; i < local.length; i++) {
        const a = local[i];
        const b = normalized[i];
        if (
          a.id !== b.id ||
          a.blockType !== b.blockType ||
          a.content !== b.content ||
          JSON.stringify(a.props) !== JSON.stringify(b.props)
        ) {
          return true;
        }
      }
      return false;
    };

    // Keep revisionRef AND blocks in sync on external updates (revision restore, SidePanel edit, TasksView toggle)
    useEffect(() => {
      return subscribeObjectUpdated((updated) => {
        if (updated.object.id !== objectIdRef.current) return;
        const incomingRev = updated.object.revision;
        if (revisionRef.current !== undefined && incomingRev < revisionRef.current) {
          return; // Never roll back to a stale out-of-order revision
        }
        revisionRef.current = incomingRev;
        if (ownSavedRevisionsRef.current.delete(incomingRev)) {
          return; // Echo of this editor's own save — do not disturb caret/undo stack
        }
        if (!dirtyTargetRef.current && blocksDifferFromLocal(latestBlocksRef.current, updated.blocks)) {
          const synced = toLocalBlocks(updated.blocks);
          latestBlocksRef.current = synced;
          historyRef.current = createHistory(synced);
          setBlocks(synced);
        }
      });
    }, []);

    // Fallback sync when parent passes a newer revision/initialBlocks prop directly
    useEffect(() => {
      if (revision === undefined) return;
      if (objectIdRef.current !== objectId) return;
      if (revisionRef.current !== undefined && revision <= revisionRef.current) return;
      revisionRef.current = revision;
      if (ownSavedRevisionsRef.current.delete(revision)) return;
      if (!dirtyTargetRef.current && blocksDifferFromLocal(latestBlocksRef.current, initialBlocks)) {
        const synced = toLocalBlocks(initialBlocks);
        latestBlocksRef.current = synced;
        historyRef.current = createHistory(synced);
        setBlocks(synced);
      }
    }, [revision, initialBlocks, objectId]);

    // Fetch mention search hits when @ / [[ popover is open
    useEffect(() => {
      if (!popover || popover.kind !== "mention") return;
      let alive = true;
      api
        .searchObjects(spaceId, popover.query, 8)
        .then((hits) => {
          if (alive) setMentionHits(hits.filter((h) => h.objectId !== objectId));
        })
        .catch(() => {});
      return () => {
        alive = false;
      };
    }, [popover?.kind === "mention" ? popover.query : null, spaceId, objectId]);

    // StrictMode-safe commit: computes `next` cleanly from `latestBlocksRef` OUTSIDE setBlocks
    // so history pushes & immediate IPC saves NEVER double-fire!
    const commitBlocks = useCallback(
      (
        updater: (prev: LocalBlock[]) => LocalBlock[],
        immediate = false,
        opts?: { skipHistory?: boolean; skipSave?: boolean },
      ) => {
        const prev = latestBlocksRef.current;
        const next = updater(prev);
        if (next === prev) return;
        latestBlocksRef.current = next;
        if (!opts?.skipHistory) {
          historyRef.current = pushHistory(historyRef.current, next, {
            coalesceMs: immediate ? 0 : 500,
            kind: immediate ? "structural" : "typing",
            maxEntries: 100,
          });
        }
        setBlocks(next);
        if (!opts?.skipSave) {
          scheduleSave(next, immediate);
        }
      },
      [scheduleSave],
    );

    const insertImageFile = async (blockId: string, file: File) => {
      const targetId = objectIdRef.current;
      try {
        const b64 = await fileToBase64(file);
        const filename = file.name || `clipboard_${Date.now()}.png`;
        const asset = await api.storeImageBytes(spaceId, filename, b64);
        primeImageAssetFromBlob(asset, file);
        if (objectIdRef.current !== targetId) return;
        const newParaId = makeClientId();
        const imgBlockId = makeClientId();
        commitBlocks((prev) => {
          const idx = prev.findIndex((b) => b.id === blockId);
          const copy = [...prev];
          const insertAt = idx >= 0 ? idx : Math.max(0, copy.length - 1);
          const cur = copy[insertAt];
          const imgBlock: LocalBlock = {
            id: imgBlockId,
            blockType: "image",
            content: "",
            props: { mediaId: asset.id, caption: "" },
          };
          if (cur && cur.blockType === "paragraph" && cur.content.trim() === "") {
            copy[insertAt] = imgBlock;
            copy.splice(insertAt + 1, 0, {
              id: newParaId,
              blockType: "paragraph",
              content: "",
              props: {},
            });
          } else {
            copy.splice(insertAt + 1, 0, imgBlock, {
              id: newParaId,
              blockType: "paragraph",
              content: "",
              props: {},
            });
          }
          return copy;
        }, true);
        onToastRef.current(t("editor.toast.imageSavedClipboard"), "success");
        focusBlock(newParaId);
      } catch (err) {
        onToastRef.current(extractErrorMessage(err), "error");
      }
    };

    // Convert pasted URL into a rich Capacities Weblink Object Card in 1 click!
    const handleConvertPastedUrlToWeblink = async () => {
      if (!urlPastePrompt || urlPastePrompt.converting) return;
      const targetId = objectIdRef.current;
      const { blockId, url } = urlPastePrompt;
      const weblinkType = objectTypes.find((t) => t.slug === "weblink");
      if (!weblinkType) {
        setUrlPastePrompt(null);
        return;
      }

      setUrlPastePrompt({ blockId, url, converting: true });
      try {
        let title = extractHostname(url);
        let subtitle = "";
        let source = extractHostname(url);
        let coverMediaId: string | undefined;
        let faviconDataUrl: string | undefined;

        if (isWeblinkAutoFetchEnabled()) {
          try {
            const meta = await api.fetchUrlMetadata(url);
            title = meta.title || title;
            subtitle = meta.description || "";
            source = meta.siteName || source;
            faviconDataUrl = meta.faviconDataUrl || undefined;
            if (meta.thumbnailBase64) {
              const stored = await api.storeImageBytes(
                spaceId,
                meta.thumbnailFilename || "weblink_cover.png",
                meta.thumbnailBase64,
              );
              coverMediaId = stored.id;
            }
          } catch {
            // graceful fallback
          }
        }

        const created = await api.createObject({
          spaceId,
          typeId: weblinkType.id,
          title,
          subtitle: subtitle || undefined,
          icon: "globe",
          coverColor: weblinkType.color,
          coverMediaId,
          layout: "index_card",
          properties: {
            url,
            source,
            readStatus: "Unread",
            ...(faviconDataUrl ? { faviconDataUrl } : {}),
          },
          initialBlocks: [{ blockType: "paragraph", content: "", props: {} }],
        });

        onBootstrapRefresh?.();
        if (objectIdRef.current !== targetId) return;

        const nextParaId = makeClientId();
        const cardBlockId = makeClientId();
        commitBlocks((prev) => {
          const idx = prev.findIndex((b) => b.id === blockId);
          if (idx < 0) return prev;
          const copy = [...prev];
          const remaining = copy[idx].content.replace(url, "").trim();
          const cardBlock: LocalBlock = {
            id: cardBlockId,
            blockType: "object_ref",
            content: "",
            props: { refObjectId: created.object.id, display: "wide_card" },
          };
          if (!remaining) {
            copy[idx] = cardBlock;
            copy.splice(idx + 1, 0, {
              id: nextParaId,
              blockType: "paragraph",
              content: "",
              props: {},
            });
          } else {
            copy[idx] = { ...copy[idx], content: remaining };
            copy.splice(idx + 1, 0, cardBlock, {
              id: nextParaId,
              blockType: "paragraph",
              content: "",
              props: {},
            });
          }
          return copy;
        }, true);

        onToastRef.current(t("editor.toast.weblinkEmbedded", { title }), "success");
        setUrlPastePrompt(null);
        focusBlock(nextParaId);
      } catch (err) {
        onToastRef.current(extractErrorMessage(err), "error");
        setUrlPastePrompt(null);
      }
    };

    const handleBlockPaste = (blockId: string, e: React.ClipboardEvent<HTMLTextAreaElement>) => {
      // 1. Check clipboard for image data (screenshots / copied images!)
      const items = e.clipboardData?.items;
      if (items) {
        for (let i = 0; i < items.length; i++) {
          const item = items[i];
          if (item.type.startsWith("image/")) {
            const file = item.getAsFile();
            if (file) {
              e.preventDefault();
              insertImageFile(blockId, file);
              return;
            }
          }
        }
      }

      // 2. Check clipboard for URL -> offer instant Capacities Weblink card conversion!
      const pasted = e.clipboardData?.getData("text")?.trim() || "";
      if (looksLikeStrictHttpUrl(pasted)) {
        setUrlPastePrompt({ blockId, url: pasted, converting: false });
      }
    };

    const handleContentChange = (blockId: string, val: string, fromCompositionEnd = false) => {
      setIsTypingInEditor(true);
      setHoveredHandle(null);
      setTextSelection((cur) => (cur?.blockId === blockId ? null : cur));
      if (urlPastePrompt && urlPastePrompt.blockId === blockId && !val.includes(urlPastePrompt.url)) {
        setUrlPastePrompt(null);
      }

      // CRITICAL: Japanese IME composition safety — update controlled text without triggering
      // Markdown prefix conversion, popovers, Undo checkpoints, or debounced saves mid-composition!
      if (isComposingRef.current && !fromCompositionEnd) {
        commitBlocks(
          (prev) => prev.map((b) => (b.id === blockId ? { ...b, content: val } : b)),
          false,
          { skipHistory: true, skipSave: true },
        );
        return;
      }

      // Markdown prefix auto-conversion
      const block = latestBlocksRef.current.find((b) => b.id === blockId);
      if (block && block.blockType === "paragraph") {
        const prefixMap: [string, BlockType, Record<string, unknown>][] = [
          ["# ", "heading1", {}],
          ["## ", "heading2", {}],
          ["### ", "heading3", {}],
          ["- ", "bullet", {}],
          ["* ", "bullet", {}],
          ...(!editorPrefs?.disableAutoNumberedLists
            ? ([["1. ", "numbered", {}]] as [string, BlockType, Record<string, unknown>][])
            : []),
          ["[] ", "todo", { checked: false, priority: "medium" }],
          ["[ ] ", "todo", { checked: false, priority: "medium" }],
          ["> ", "quote", {}],
          ["```", "code", { language: "plaintext" }],
        ];
        for (const [prefix, targetType, extraProps] of prefixMap) {
          if (val === prefix) {
            commitBlocks(
              (prev) =>
                prev.map((b) =>
                  b.id === blockId
                    ? { ...b, blockType: targetType, content: "", props: { ...b.props, ...extraProps } }
                    : b,
                ),
              true,
            );
            setPopover(null);
            return;
          }
        }
        if (val === "---") {
          const newParaId = makeClientId();
          commitBlocks((prev) => {
            const idx = prev.findIndex((b) => b.id === blockId);
            if (idx < 0) return prev;
            const copy = [...prev];
            copy[idx] = { ...copy[idx], blockType: "divider", content: "", props: {} };
            copy.splice(idx + 1, 0, {
              id: newParaId,
              blockType: "paragraph",
              content: "",
              props: {},
            });
            return copy;
          }, true);
          focusBlock(newParaId);
          return;
        }
      }

      commitBlocks((prev) => prev.map((b) => (b.id === blockId ? { ...b, content: val } : b)));

      // Trigger Slash (/), Quick-Create (+), Mention (@ or [[), or Inline Tag (#) relative to caret!
      if (val.startsWith("/")) {
        setPopover({ kind: "slash", blockId, query: val.slice(1).toLowerCase(), index: 0 });
        return;
      }
      if (val.startsWith("+")) {
        setPopover({ kind: "quick_create", blockId, query: val.slice(1).toLowerCase(), index: 0 });
        return;
      }

      const el = refsMap.current.get(blockId);
      const caret = el ? (el.selectionStart ?? val.length) : val.length;
      const beforeCaret = val.slice(0, caret);

      // Check [[ trigger before caret
      const wikiIdx = beforeCaret.lastIndexOf("[[");
      if (wikiIdx !== -1 && (wikiIdx === 0 || beforeCaret[wikiIdx - 1] !== "@")) {
        const tail = beforeCaret.slice(wikiIdx + 2);
        if (!tail.includes("]]") && !tail.includes("\n")) {
          setPopover({ kind: "mention", blockId, query: tail, index: 0, mode: "inline", trigger: "[[" });
          return;
        }
      }

      // Check @ trigger before caret
      const atIdx = beforeCaret.lastIndexOf("@");
      if (atIdx !== -1 && (atIdx === 0 || /\s/.test(beforeCaret[atIdx - 1]))) {
        const tail = beforeCaret.slice(atIdx + 1);
        if (!tail.startsWith("[[") && !tail.includes(" ") && !tail.includes("\n")) {
          setPopover({ kind: "mention", blockId, query: tail, index: 0, mode: "inline", trigger: "@" });
          return;
        }
      }

      // Check # inline tag trigger before caret
      const hashIdx = beforeCaret.lastIndexOf("#");
      if (hashIdx !== -1 && (hashIdx === 0 || /\s/.test(beforeCaret[hashIdx - 1]))) {
        const tail = beforeCaret.slice(hashIdx + 1);
        if (tail.length > 0 && !tail.startsWith("#") && !tail.includes(" ") && !tail.includes("\n")) {
          setPopover({ kind: "tag", blockId, query: tail, index: 0 });
          return;
        }
      }

      if (popover && popover.blockId === blockId) {
        setPopover(null);
      }
    };

    const applySlashAction = async (
      blockId: string,
      action: BlockType | "insert_image" | "insert_object_ref",
    ) => {
      setPopover(null);
      if (action === "insert_object_ref") {
        setPopover({ kind: "mention", blockId, query: "", index: 0, mode: "card", trigger: "@" });
        return;
      }
      if (action === "insert_image") {
        const targetId = objectIdRef.current;
        try {
          const asset = await api.pickAndStoreImage(spaceId);
          if (!asset || objectIdRef.current !== targetId) return;
          const newParaId = makeClientId();
          commitBlocks((prev) => {
            const idx = prev.findIndex((b) => b.id === blockId);
            if (idx < 0) return prev;
            const copy = [...prev];
            copy[idx] = {
              ...copy[idx],
              blockType: "image",
              content: "",
              props: { mediaId: asset.id, caption: "" },
            };
            copy.splice(idx + 1, 0, {
              id: newParaId,
              blockType: "paragraph",
              content: "",
              props: {},
            });
            return copy;
          }, true);
          onToastRef.current(t("editor.toast.imageSavedLocal", { filename: asset.filename }), "success");
          focusBlock(newParaId);
        } catch (e) {
          onToastRef.current(extractErrorMessage(e), "error");
        }
        return;
      }

      const extraProps: Record<string, unknown> =
        action === "todo"
          ? { checked: false, priority: "medium" }
          : action === "callout"
            ? { tone: "info" }
            : action === "code"
              ? { language: "rust" }
              : action === "toggle"
                ? { collapsed: false, details: "" }
                : {};

      if (action === "divider") {
        const nextId = makeClientId();
        commitBlocks((prev) => {
          const idx = prev.findIndex((b) => b.id === blockId);
          if (idx < 0) return prev;
          const copy = [...prev];
          copy[idx] = { ...copy[idx], blockType: "divider", content: "", props: {} };
          copy.splice(idx + 1, 0, {
            id: nextId,
            blockType: "paragraph",
            content: "",
            props: {},
          });
          return copy;
        }, true);
        focusBlock(nextId);
        return;
      }

      commitBlocks(
        (prev) =>
          prev.map((b) =>
            b.id === blockId ? { ...b, blockType: action, content: "", props: { ...b.props, ...extraProps } } : b,
          ),
        true,
      );
      focusBlock(blockId);
    };

    // Caret-aware mention insertion: replaces ONLY `[triggerIdx .. caret]` and preserves trailing text!
    const insertInlineMentionText = (blockId: string, targetId: string, title: string, trigger: "@" | "[[") => {
      const el = refsMap.current.get(blockId);
      const token = `@[[${targetId}|${title}]] `;
      let nextCaret: number | "end" = "end";
      commitBlocks(
        (prev) =>
          prev.map((b) => {
            if (b.id !== blockId) return b;
            const caret = el ? Math.min(b.content.length, el.selectionStart ?? b.content.length) : b.content.length;
            const head = b.content.slice(0, caret);
            const tail = b.content.slice(caret);
            const idx = head.lastIndexOf(trigger);
            const before = idx >= 0 ? head.slice(0, idx) : head;
            nextCaret = before.length + token.length;
            return { ...b, content: `${before}${token}${tail}` };
          }),
        true,
      );
      focusBlock(blockId, nextCaret);
    };

    const applyMentionPick = (
      blockId: string,
      hit: SearchHit,
      mode: "inline" | "card",
      trigger: "@" | "[[",
    ) => {
      setPopover(null);
      setMentionTypeMeta(hit.objectId, { icon: hit.typeIcon, color: hit.typeColor });
      if (mode === "card") {
        const nextId = makeClientId();
        commitBlocks((prev) => {
          const idx = prev.findIndex((b) => b.id === blockId);
          if (idx < 0) return prev;
          const copy = [...prev];
          copy[idx] = {
            ...copy[idx],
            blockType: "object_ref",
            content: "",
            props: { refObjectId: hit.objectId, display: "wide_card" },
          };
          copy.splice(idx + 1, 0, {
            id: nextId,
            blockType: "paragraph",
            content: "",
            props: {},
          });
          return copy;
        }, true);
        focusBlock(nextId);
        return;
      }
      insertInlineMentionText(blockId, hit.objectId, hit.title, trigger);
    };

    // From-the-flow creation inside @ / [[ mention popover!
    const applyInlineCreateFromMention = async (
      blockId: string,
      title: string,
      ot: ObjectType,
      mode: "inline" | "card",
      trigger: "@" | "[[",
    ) => {
      setPopover(null);
      const targetId = objectIdRef.current;
      try {
        const created = await api.createObject({
          spaceId,
          typeId: ot.id,
          title: title.trim() || t("editor.newObjectTitle", { name: typeName(ot) }),
        });
        setMentionTypeMeta(created.object.id, { icon: ot.icon, color: ot.color });
        onBootstrapRefresh?.();
        if (objectIdRef.current !== targetId) return;
        if (mode === "card") {
          const nextId = makeClientId();
          commitBlocks((prev) => {
            const idx = prev.findIndex((b) => b.id === blockId);
            if (idx < 0) return prev;
            const copy = [...prev];
            copy[idx] = {
              ...copy[idx],
              blockType: "object_ref",
              content: "",
              props: { refObjectId: created.object.id, display: "wide_card" },
            };
            copy.splice(idx + 1, 0, {
              id: nextId,
              blockType: "paragraph",
              content: "",
              props: {},
            });
            return copy;
          }, true);
          focusBlock(nextId);
        } else {
          insertInlineMentionText(blockId, created.object.id, created.object.title, trigger);
        }
        onToastRef.current(
          t("editor.toast.createdAndLinked", { type: typeName(ot), title: created.object.title }),
          "success",
        );
      } catch (e) {
        onToastRef.current(extractErrorMessage(e), "error");
      }
    };

    const applyInlineTagPick = async (blockId: string, existingTag: Tag | null, rawName: string) => {
      setPopover(null);
      const cleanName = existingTag ? existingTag.name : rawName.trim().replace(/^#/, "");
      if (!cleanName) return;
      const targetId = objectIdRef.current;
      const el = refsMap.current.get(blockId);
      const savedCaret = el ? (el.selectionStart ?? undefined) : undefined;

      let tagId = existingTag?.id;
      if (!tagId) {
        try {
          const color = CURATED_COLORS[tags.length % CURATED_COLORS.length];
          const created = await api.createTag({
            spaceId,
            name: cleanName,
            color,
            description: "",
          });
          tagId = created.id;
          onBootstrapRefresh?.();
        } catch (e) {
          onToastRef.current(extractErrorMessage(e), "error");
          return;
        }
      }

      if (objectIdRef.current !== targetId) return;

      if (tagId && onAttachTag) {
        onAttachTag(tagId);
      }

      const token = `#${cleanName} `;
      let nextCaret: number | "end" = "end";
      commitBlocks(
        (prev) =>
          prev.map((b) => {
            if (b.id !== blockId) return b;
            const caret = Math.min(b.content.length, savedCaret ?? b.content.length);
            const head = b.content.slice(0, caret);
            const tail = b.content.slice(caret);
            const hashIdx = head.lastIndexOf("#");
            const before = hashIdx >= 0 ? head.slice(0, hashIdx) : head;
            nextCaret = before.length + token.length;
            return { ...b, content: `${before}${token}${tail}` };
          }),
        true,
      );
      focusBlock(blockId, nextCaret);
    };

    const applyQuickCreate = async (blockId: string, ot: ObjectType) => {
      if (ot.slug === "weblink" && onOpenAddWeblink) {
        setPopover(null);
        commitBlocks(
          (prev) =>
            prev.map((b) =>
              b.id === blockId && (b.content.startsWith("/") || b.content.startsWith("+"))
                ? { ...b, content: "" }
                : b,
            ),
          true,
        );
        onOpenAddWeblink();
        return;
      }
      const targetId = objectIdRef.current;
      const block = latestBlocksRef.current.find((b) => b.id === blockId);
      const typedTitle = block?.content.startsWith("+") ? block.content.slice(1).trim() : "";
      const title = typedTitle || t("editor.newObjectTitle", { name: typeName(ot) });
      setPopover(null);
      try {
        const created = await api.createObject({
          spaceId,
          typeId: ot.id,
          title,
        });
        setMentionTypeMeta(created.object.id, { icon: ot.icon, color: ot.color });
        onBootstrapRefresh?.();
        if (objectIdRef.current !== targetId) return;
        const nextId = makeClientId();
        commitBlocks((prev) => {
          const idx = prev.findIndex((b) => b.id === blockId);
          if (idx < 0) return prev;
          const copy = [...prev];
          copy[idx] = {
            ...copy[idx],
            blockType: "object_ref",
            content: "",
            props: { refObjectId: created.object.id, display: "wide_card" },
          };
          copy.splice(idx + 1, 0, {
            id: nextId,
            blockType: "paragraph",
            content: "",
            props: {},
          });
          return copy;
        }, true);
        onToastRef.current(
          t("editor.toast.createdAndEmbedded", { type: typeName(ot), title: created.object.title }),
          "success",
        );
        focusBlock(nextId);
      } catch (e) {
        onToastRef.current(extractErrorMessage(e), "error");
      }
    };

    const moveBlock = (blockId: string, delta: -1 | 1) => {
      commitBlocks((prev) => {
        const idx = prev.findIndex((b) => b.id === blockId);
        const nextIdx = idx + delta;
        if (idx < 0 || nextIdx < 0 || nextIdx >= prev.length) return prev;
        const copy = [...prev];
        const [item] = copy.splice(idx, 1);
        copy.splice(nextIdx, 0, item);
        return copy;
      }, true);
      focusBlock(blockId);
    };

    const insertAdjacentBlock = useCallback(
      (blockId: string, position: "above" | "below") => {
        const nid = makeClientId();
        setHoveredHandle(null);
        setBlockMenu(null);
        setSelectedIds(new Set());
        commitBlocks((prev) => {
          const idx = prev.findIndex((b) => b.id === blockId);
          if (idx < 0) return prev;
          const copy = [...prev];
          const insertAt = position === "above" ? idx : idx + 1;
          copy.splice(insertAt, 0, {
            id: nid,
            blockType: "paragraph",
            content: "",
            props: {},
          });
          return copy;
        }, true);
        focusBlock(nid, 0);
      },
      [commitBlocks, focusBlock],
    );

    const buildConvertedBlock = (b: LocalBlock, targetType: BlockType): LocalBlock => {
      if (NON_TEXT_BLOCK_TYPES.has(b.blockType) && targetType !== "divider") {
        return b;
      }
      if (b.blockType === targetType) return b;

      const preservedWidth = b.props.width ? { width: b.props.width } : {};
      const preservedDetails =
        b.blockType === "toggle" &&
        targetType !== "toggle" &&
        typeof b.props.details === "string" &&
        b.props.details.trim()
          ? `${b.content ? "\n" : ""}${b.props.details}`
          : "";
      const nextContent =
        targetType === "divider" ? "" : `${b.content}${preservedDetails}`;

      let nextProps: Record<string, unknown> = { ...preservedWidth };
      if (targetType === "todo") {
        nextProps = {
          ...nextProps,
          checked: Boolean(b.props.checked),
          priority: b.props.priority || "medium",
          ...(b.props.indent ? { indent: b.props.indent } : {}),
        };
      } else if (targetType === "bullet" || targetType === "numbered") {
        if (b.props.indent) nextProps.indent = b.props.indent;
      } else if (targetType === "callout") {
        nextProps.tone = b.props.tone || "info";
      } else if (targetType === "code") {
        nextProps.language = b.props.language || "plaintext";
      } else if (targetType === "toggle") {
        nextProps.collapsed = Boolean(b.props.collapsed);
        nextProps.details = typeof b.props.details === "string" ? b.props.details : "";
      } else if (targetType === "group") {
        nextProps.label = b.props.label || translate(langRef.current, "editor.blockGroupDefault");
      }

      return {
        ...b,
        blockType: targetType,
        content: nextContent,
        props: nextProps,
      };
    };

    const applyTurnBlocksInto = useCallback(
      (targetIds: ReadonlySet<string>, nextType: BlockType) => {
        if (targetIds.size === 0) return;
        commitBlocks((prev) => {
          let changed = false;
          const next = prev.map((b) => {
            if (!targetIds.has(b.id)) return b;
            const converted = buildConvertedBlock(b, nextType);
            if (converted !== b) changed = true;
            return converted;
          });
          return changed ? next : prev;
        }, true);
      },
      [commitBlocks],
    );

    const applyToggleBlockType = useCallback(
      (targetIds: ReadonlySet<string>, kind: "todo" | "quote" | "toggle") => {
        if (targetIds.size === 0) return;
        const targets = latestBlocksRef.current.filter(
          (b) => targetIds.has(b.id) && !NON_TEXT_BLOCK_TYPES.has(b.blockType),
        );
        if (targets.length === 0) return;
        const allAlreadyKind = targets.every((b) => b.blockType === kind);
        applyTurnBlocksInto(targetIds, allAlreadyKind ? "paragraph" : kind);
      },
      [applyTurnBlocksInto],
    );

    const applySetBlocksWidth = useCallback(
      (targetIds: ReadonlySet<string>, width: BlockWidthMode) => {
        if (targetIds.size === 0) return;
        commitBlocks(
          (prev) =>
            prev.map((b) =>
              targetIds.has(b.id) ? { ...b, props: { ...b.props, width } } : b,
            ),
          true,
        );
      },
      [commitBlocks],
    );

    const applyMoveBlocks = useCallback(
      (targetIds: ReadonlySet<string>, delta: -1 | 1) => {
        if (targetIds.size === 0) return;
        commitBlocks((prev) => {
          let firstIdx = -1;
          let lastIdx = -1;
          for (let i = 0; i < prev.length; i++) {
            if (targetIds.has(prev[i].id)) {
              if (firstIdx === -1) firstIdx = i;
              lastIdx = i;
            }
          }
          if (firstIdx < 0) return prev;
          if (delta < 0 && firstIdx === 0) return prev;
          if (delta > 0 && lastIdx >= prev.length - 1) return prev;
          const insertIndex = delta < 0 ? firstIdx - 1 : Math.min(prev.length, lastIdx + 2);
          return reorderBlocksByIds(prev, targetIds, insertIndex);
        }, true);
      },
      [commitBlocks],
    );

    const applyIndentBlocks = useCallback(
      (targetIds: ReadonlySet<string>, delta: -1 | 1) => {
        if (targetIds.size === 0) return;
        commitBlocks((prev) => {
          let changed = false;
          const next = prev.map((b) => {
            if (
              !targetIds.has(b.id) ||
              (b.blockType !== "bullet" && b.blockType !== "numbered" && b.blockType !== "todo")
            ) {
              return b;
            }
            const cur = Number(b.props.indent || 0);
            const nextIndent = Math.max(0, Math.min(3, cur + delta));
            if (nextIndent === cur) return b;
            changed = true;
            return { ...b, props: { ...b.props, indent: nextIndent } };
          });
          return changed ? next : prev;
        }, true);
      },
      [commitBlocks],
    );

    const applyDuplicateBlocks = useCallback(
      (targetIds: ReadonlySet<string>) => {
        if (targetIds.size === 0) return;
        const clonedIds: string[] = [];
        commitBlocks((prev) => {
          const targets = prev.filter((b) => targetIds.has(b.id));
          if (targets.length === 0) return prev;
          let lastIdx = -1;
          for (let i = prev.length - 1; i >= 0; i--) {
            if (targetIds.has(prev[i].id)) {
              lastIdx = i;
              break;
            }
          }
          const clones: LocalBlock[] = targets.map((b) => {
            const cid = makeClientId();
            clonedIds.push(cid);
            return { ...b, id: cid, props: { ...b.props } };
          });
          const copy = [...prev];
          copy.splice(lastIdx + 1, 0, ...clones);
          return copy;
        }, true);
        if (clonedIds.length > 0) {
          setSelectedIds(new Set(clonedIds));
          lastSelectionAnchorIdRef.current = clonedIds[0];
        }
      },
      [commitBlocks],
    );

    const applyDeleteBlocks = useCallback(
      (targetIds: ReadonlySet<string>) => {
        if (targetIds.size === 0) return;
        setBlockMenu(null);
        setSelectedIds(new Set());
        commitBlocks((prev) => {
          const remaining = prev.filter((b) => !targetIds.has(b.id));
          if (remaining.length === 0) {
            return [{ id: makeClientId(), blockType: "paragraph", content: "", props: {} }];
          }
          return remaining;
        }, true);
      },
      [commitBlocks],
    );

    const applyGroupBlocks = useCallback(
      (targetIds: ReadonlySet<string>) => {
        if (targetIds.size === 0) return;
        let createdGroupId: string | null = null;
        commitBlocks((prev) => {
          const selected = prev.filter((b) => targetIds.has(b.id));
          const firstIdx = prev.findIndex((b) => targetIds.has(b.id));
          if (firstIdx < 0 || selected.length === 0) return prev;
          const mergedText = selected
            .map((b) => {
              if (b.blockType === "toggle" && typeof b.props.details === "string" && b.props.details.trim()) {
                return [b.content, b.props.details].filter(Boolean).join("\n");
              }
              return b.content;
            })
            .filter(Boolean)
            .join("\n");
          createdGroupId = makeClientId();
          const groupBlock: LocalBlock = {
            id: createdGroupId,
            blockType: "group",
            content: mergedText,
            props: {
              label:
                selected.length === 1
                  ? t("editor.blockGroupDefault")
                  : t("editor.groupedLabel", { count: selected.length }),
            },
          };
          const remaining = prev.filter((b) => !targetIds.has(b.id));
          remaining.splice(firstIdx, 0, groupBlock);
          return remaining;
        }, true);
        setBlockMenu(null);
        setSelectedIds(createdGroupId ? new Set([createdGroupId]) : new Set());
        onToastRef.current(t("editor.toast.grouped"), "info");
      },
      [commitBlocks, t],
    );

    const applyCopyBlocks = useCallback(
      (targetIds: ReadonlySet<string>, format: "plain" | "markdown") => {
        const targets = latestBlocksRef.current.filter((b) => targetIds.has(b.id));
        if (targets.length === 0) return;
        const text =
          format === "markdown"
            ? serializeBlocksMarkdown(targets)
            : serializeBlocksPlainText(targets);
        navigator.clipboard
          ?.writeText(text)
          .then(() => {
            onToastRef.current(
              format === "markdown" ? t("editor.toast.copiedMarkdown") : t("editor.toast.copiedText"),
              "success",
            );
          })
          .catch(() => {
            onToastRef.current(t("object.toast.clipboardCopyFailed"), "error");
          });
      },
      [t],
    );

    const groupSelectedBlocks = () => {
      if (selectedIds.size < 2) return;
      applyGroupBlocks(selectedIds);
    };

    const openMenuForBlockHandle = useCallback(
      (blockId: string, anchorEl: HTMLElement, opts?: { shiftKey?: boolean; ctrlKey?: boolean }) => {
        setHoveredHandle(null);
        setPopover(null);
        setTextSelection(null);

        // Blur active textarea cleanly so block-level shortcuts & selection bar take focus cleanly
        const activeEl = document.activeElement;
        if (activeEl instanceof HTMLTextAreaElement || activeEl instanceof HTMLInputElement) {
          activeEl.blur();
        }

        const currentSelected = selectedIdsRef.current;

        // Shift+Click: contiguous range selection from last anchor block
        if (opts?.shiftKey && lastSelectionAnchorIdRef.current) {
          const list = latestBlocksRef.current;
          const a = list.findIndex((b) => b.id === lastSelectionAnchorIdRef.current);
          const b = list.findIndex((item) => item.id === blockId);
          if (a >= 0 && b >= 0) {
            const lo = Math.min(a, b);
            const hi = Math.max(a, b);
            const nextSel = new Set(list.slice(lo, hi + 1).map((item) => item.id));
            setSelectedIds(nextSel);
            setBlockMenu(null);
            return;
          }
        }

        // Ctrl/Cmd+Click: toggle individual block in multi-selection
        if (opts?.ctrlKey) {
          const nextSel = new Set(currentSelected);
          if (nextSel.has(blockId)) {
            nextSel.delete(blockId);
          } else {
            nextSel.add(blockId);
          }
          lastSelectionAnchorIdRef.current = blockId;
          setSelectedIds(nextSel);
          setBlockMenu(null);
          return;
        }

        // Toggle closed if clicking the already-open block menu handle
        if (blockMenuRef.current?.blockId === blockId) {
          setBlockMenu(null);
          return;
        }

        // Keep multi-selection intact if clicking a handle belonging to an active multi-selection
        if (currentSelected.size > 1 && currentSelected.has(blockId)) {
          setBlockMenu({ blockId, anchorEl });
          return;
        }

        lastSelectionAnchorIdRef.current = blockId;
        setSelectedIds(new Set([blockId]));
        setBlockMenu({ blockId, anchorEl });
      },
      [],
    );

    /**
     * Pointer-Events custom block drag-and-drop engine (100% reliable in Tauri WebView2 & browsers).
     * Cleanly separates short clicks (< 4px movement -> open Capacities block menu & select block)
     * from drags (>= 4px -> live drop indicator, floating ghost preview, smooth auto-scroll, undoable commit).
     */
    const handleGripPointerDown = useCallback(
      (blockId: string, e: React.PointerEvent<HTMLButtonElement>) => {
        if (e.button !== 0) return;
        e.preventDefault();
        e.stopPropagation();

        // Tear down any stray prior session defensively
        dragCleanupRef.current?.();
        setHoveredHandle(null);

        const anchorEl = e.currentTarget;
        const startX = e.clientX;
        const startY = e.clientY;
        const shiftKey = e.shiftKey;
        const ctrlKey = e.ctrlKey || e.metaKey;
        const scrollContainer = findScrollContainer(editorRootRef.current);

        let isDragging = false;
        let draggingIds: Set<string> = new Set([blockId]);
        let previewLabel = "";
        let lastClientX = startX;
        let lastClientY = startY;
        let autoScrollRaf: number | null = null;

        const measureAndUpdateDrag = (clientX: number, clientY: number) => {
          const list = latestBlocksRef.current;
          const rects: BlockRectEntry[] = [];
          for (const b of list) {
            const rowEl = blockRowRefsMap.current.get(b.id);
            if (!rowEl) continue;
            const r = rowEl.getBoundingClientRect();
            rects.push({
              id: b.id,
              top: r.top,
              bottom: r.bottom,
              left: r.left,
              right: r.right,
            });
          }
          const target = computeBlockDropTarget(clientY, rects, draggingIds);
          if (!target) return;
          const nextDrag: BlockDragState = {
            draggingIds,
            anchorBlockId: blockId,
            pointerX: clientX,
            pointerY: clientY,
            insertIndex: target.insertIndex,
            indicatorY: target.indicatorY,
            indicatorLeft: target.indicatorLeft,
            indicatorWidth: target.indicatorWidth,
            isNoOp: target.isNoOp,
            previewLabel,
            count: draggingIds.size,
          };
          dragStateRef.current = nextDrag;
          setDragState(nextDrag);
        };

        const runAutoScrollStep = () => {
          autoScrollRaf = null;
          if (!isDragging) return;
          if (scrollContainer) {
            const rect = scrollContainer.getBoundingClientRect();
            const edge = 56;
            let deltaY = 0;
            if (lastClientY < rect.top + edge) {
              const ratio = Math.min(1, (rect.top + edge - lastClientY) / edge);
              deltaY = -Math.max(2, Math.round(ratio * 14));
            } else if (lastClientY > rect.bottom - edge) {
              const ratio = Math.min(1, (lastClientY - (rect.bottom - edge)) / edge);
              deltaY = Math.max(2, Math.round(ratio * 14));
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

        const cleanup = () => {
          if (autoScrollRaf !== null) {
            cancelAnimationFrame(autoScrollRaf);
            autoScrollRaf = null;
          }
          window.removeEventListener("pointermove", onPointerMove, true);
          window.removeEventListener("pointerup", onPointerUp, true);
          window.removeEventListener("pointercancel", onCancel, true);
          window.removeEventListener("blur", onCancel);
          window.removeEventListener("keydown", onKeyDown, true);
          document.body.classList.remove("is-dragging-blocks");
          if (dragCleanupRef.current === cleanup) {
            dragCleanupRef.current = null;
          }
        };

        const cancelDrag = () => {
          cleanup();
          dragStateRef.current = null;
          setDragState(null);
        };

        const onKeyDown = (ke: KeyboardEvent) => {
          if (ke.key === "Escape") {
            ke.preventDefault();
            ke.stopPropagation();
            cancelDrag();
          }
        };

        const onPointerMove = (me: PointerEvent) => {
          lastClientX = me.clientX;
          lastClientY = me.clientY;
          if (!isDragging) {
            if (Math.hypot(me.clientX - startX, me.clientY - startY) < 4) {
              return;
            }
            isDragging = true;
            const currentSel = selectedIdsRef.current;
            draggingIds =
              currentSel.size > 1 && currentSel.has(blockId)
                ? new Set(currentSel)
                : new Set([blockId]);

            if (draggingIds.size > 1) {
              previewLabel = translate(langRef.current, "editor.drag.movingMultiple", {
                count: draggingIds.size,
              });
            } else {
              const blk = latestBlocksRef.current.find((b) => b.id === blockId);
              const rawText = blk
                ? blk.content.replace(/@\[\[[^|\]]+\|([^\]]+)\]\]/g, "$1").trim()
                : "";
              previewLabel =
                rawText.length > 48
                  ? `${rawText.slice(0, 48)}…`
                  : rawText || translate(langRef.current, "editor.drag.emptyBlock");
            }

            isPointerSelectingRef.current = false;
            setTextSelection(null);
            setPopover(null);
            setBlockMenu(null);
            setHoveredHandle(null);
            const activeEl = document.activeElement;
            if (activeEl instanceof HTMLTextAreaElement || activeEl instanceof HTMLInputElement) {
              activeEl.blur();
            }
            document.body.classList.add("is-dragging-blocks");
            autoScrollRaf = requestAnimationFrame(runAutoScrollStep);
          }

          measureAndUpdateDrag(me.clientX, me.clientY);
        };

        const onPointerUp = (ue: PointerEvent) => {
          cleanup();
          if (isDragging) {
            const finalDrag = dragStateRef.current;
            dragStateRef.current = null;
            setDragState(null);
            if (finalDrag && !finalDrag.isNoOp) {
              commitBlocks(
                (prev) => reorderBlocksByIds(prev, finalDrag.draggingIds, finalDrag.insertIndex),
                true,
              );
            }
            return;
          }

          // Short click (< 4px movement): open block menu / adjust selection
          openMenuForBlockHandle(blockId, anchorEl, {
            shiftKey: ue.shiftKey || shiftKey,
            ctrlKey: ue.ctrlKey || ue.metaKey || ctrlKey,
          });
        };

        const onCancel = () => {
          cancelDrag();
        };

        dragCleanupRef.current = cleanup;
        window.addEventListener("pointermove", onPointerMove, true);
        window.addEventListener("pointerup", onPointerUp, true);
        window.addEventListener("pointercancel", onCancel, true);
        window.addEventListener("blur", onCancel);
        window.addEventListener("keydown", onKeyDown, true);
      },
      [commitBlocks, openMenuForBlockHandle],
    );

    // Keyboard shortcuts while one or more blocks are selected (only when no text field or modal is active)
    useEffect(() => {
      if (selectedIds.size === 0 && !blockMenu) return;
      const onKeyDown = (e: KeyboardEvent) => {
        if (e.isComposing || e.keyCode === 229) return;
        if (dragStateRef.current) return;

        // Ignore if a modal or command palette overlay is open above the editor
        if (document.querySelector(".modal-backdrop")) return;

        const active = document.activeElement;
        const isEditingField =
          active instanceof HTMLInputElement ||
          active instanceof HTMLTextAreaElement ||
          active instanceof HTMLSelectElement ||
          (active instanceof HTMLElement && active.isContentEditable);

        if (e.key === "Escape") {
          e.preventDefault();
          if (blockMenuRef.current) {
            setBlockMenu(null);
          } else {
            setSelectedIds(new Set());
          }
          return;
        }

        if (isEditingField) return;
        const targetIds = selectedIdsRef.current;
        if (targetIds.size === 0) return;

        const ctrl = e.ctrlKey || e.metaKey;
        const k = e.key.toLowerCase();

        if (e.key === "Backspace" || e.key === "Delete") {
          e.preventDefault();
          applyDeleteBlocks(targetIds);
        } else if (ctrl && !e.shiftKey && !e.altKey && k === "d") {
          e.preventDefault();
          applyDuplicateBlocks(targetIds);
        } else if (ctrl && !e.shiftKey && !e.altKey && k === "g") {
          e.preventDefault();
          applyGroupBlocks(targetIds);
        } else if (ctrl && !e.shiftKey && !e.altKey && k === "c") {
          e.preventDefault();
          applyCopyBlocks(targetIds, "plain");
        } else if (e.altKey && e.key === "ArrowUp") {
          e.preventDefault();
          applyMoveBlocks(targetIds, -1);
        } else if (e.altKey && e.key === "ArrowDown") {
          e.preventDefault();
          applyMoveBlocks(targetIds, 1);
        } else if (ctrl && !e.altKey && k === "z" && !e.shiftKey && historyRef.current.past.length > 0) {
          e.preventDefault();
          handleUndo();
        } else if (
          ctrl &&
          !e.altKey &&
          ((k === "z" && e.shiftKey) || k === "y") &&
          historyRef.current.future.length > 0
        ) {
          e.preventDefault();
          handleRedo();
        }
      };
      window.addEventListener("keydown", onKeyDown);
      return () => window.removeEventListener("keydown", onKeyDown);
    }, [
      selectedIds.size,
      blockMenu,
      applyDeleteBlocks,
      applyDuplicateBlocks,
      applyGroupBlocks,
      applyCopyBlocks,
      applyMoveBlocks,
      handleUndo,
      handleRedo,
    ]);

    const slashOptions = SLASH_OPTION_DEFS.map((o) => ({
      type: o.type,
      label: t(o.labelKey),
      desc: t(o.descKey),
      keywords: o.keywords,
      icon: o.icon,
    }));

    const filteredSlash =
      popover?.kind === "slash"
        ? slashOptions.filter(
            (o) =>
              o.label.toLowerCase().includes(popover.query) ||
              o.keywords.toLowerCase().includes(popover.query) ||
              o.desc.toLowerCase().includes(popover.query),
          )
        : [];

    const filteredSlashTypes =
      popover?.kind === "slash"
        ? objectTypes.filter(
            (ot) =>
              ot.slug !== "daily_note" &&
              (popover.query === "" ||
                ot.name.toLowerCase().includes(popover.query) ||
                ot.pluralName.toLowerCase().includes(popover.query) ||
                typeName(ot).toLowerCase().includes(popover.query) ||
                typePlural(ot).toLowerCase().includes(popover.query) ||
                ot.slug.includes(popover.query)),
          )
        : [];

    const filteredQuickTypes =
      popover?.kind === "quick_create"
        ? objectTypes.filter(
            (ot) =>
              ot.slug !== "daily_note" &&
              (popover.query === "" ||
                ot.name.toLowerCase().includes(popover.query) ||
                ot.pluralName.toLowerCase().includes(popover.query) ||
                typeName(ot).toLowerCase().includes(popover.query) ||
                typePlural(ot).toLowerCase().includes(popover.query)),
          )
        : [];

    const inlineCreateTypes =
      popover?.kind === "mention" && popover.query.trim().length > 0
        ? objectTypes.filter((t) => ["page", "concept", "project", "book", "person", "task"].includes(t.slug)).slice(0, 4)
        : [];

    const filteredInlineTags =
      popover?.kind === "tag"
        ? tags.filter((t) => t.name.toLowerCase().includes(popover.query.toLowerCase()))
        : [];
    const exactInlineTagMatch =
      popover?.kind === "tag" &&
      tags.some((t) => t.name.toLowerCase() === popover.query.trim().toLowerCase());

    const textSelectionRef = useRef(textSelection);
    textSelectionRef.current = textSelection;

    const syncSelectionFromElement = useCallback((blockId: string, el: HTMLTextAreaElement) => {
      if (isComposingRef.current || isPointerSelectingRef.current || pendingSelectionRef.current) {
        return;
      }
      // Fast-path: collapsed caret with no active toolbar skips array lookup & setState completely!
      if (document.activeElement !== el || el.selectionEnd <= el.selectionStart) {
        if (textSelectionRef.current?.blockId === blockId) {
          setTextSelection(null);
        }
        return;
      }
      const blk = latestBlocksRef.current.find((b) => b.id === blockId);
      if (!blk || blk.blockType === "code") {
        if (textSelectionRef.current?.blockId === blockId) {
          setTextSelection(null);
        }
        return;
      }
      const start = el.selectionStart;
      const end = el.selectionEnd;
      const cur = textSelectionRef.current;
      if (!cur || cur.blockId !== blockId || cur.start !== start || cur.end !== end) {
        setTextSelection({ blockId, start, end });
      }
    }, []);

    // Complete pointer drag selection on window mouseup (Capacities hides toolbar mid-drag, shows on release)
    useEffect(() => {
      const finishPointerSelection = () => {
        if (!isPointerSelectingRef.current) return;
        isPointerSelectingRef.current = false;
        const targetBlockId = pointerSelectBlockIdRef.current || focusedBlockIdRef.current;
        pointerSelectBlockIdRef.current = null;
        if (!targetBlockId) return;
        if (mouseupRafRef.current !== null) {
          cancelAnimationFrame(mouseupRafRef.current);
        }
        mouseupRafRef.current = requestAnimationFrame(() => {
          mouseupRafRef.current = null;
          if (isPointerSelectingRef.current || isComposingRef.current) return;
          const el = refsMap.current.get(targetBlockId);
          if (!el) return;
          syncSelectionFromElement(targetBlockId, el);
        });
      };

      const cancelPointerSelection = () => {
        isPointerSelectingRef.current = false;
        pointerSelectBlockIdRef.current = null;
      };

      const handleSelectionChange = () => {
        if (isPointerSelectingRef.current || isComposingRef.current || pendingSelectionRef.current) {
          return;
        }
        const bid = focusedBlockIdRef.current;
        if (!bid) return;
        const el = refsMap.current.get(bid);
        if (!el || document.activeElement !== el) return;
        syncSelectionFromElement(bid, el);
      };

      window.addEventListener("mouseup", finishPointerSelection);
      window.addEventListener("pointercancel", cancelPointerSelection);
      window.addEventListener("blur", cancelPointerSelection);
      document.addEventListener("selectionchange", handleSelectionChange);
      return () => {
        window.removeEventListener("mouseup", finishPointerSelection);
        window.removeEventListener("pointercancel", cancelPointerSelection);
        window.removeEventListener("blur", cancelPointerSelection);
        document.removeEventListener("selectionchange", handleSelectionChange);
        if (mouseupRafRef.current !== null) {
          cancelAnimationFrame(mouseupRafRef.current);
          mouseupRafRef.current = null;
        }
      };
    }, [syncSelectionFromElement]);

    // Synchronously restore selection after inline format toggle so browser never paints a collapsed caret
    useLayoutEffect(() => {
      const pending = pendingSelectionRef.current;
      if (!pending) return;
      const el = refsMap.current.get(pending.blockId);
      pendingSelectionRef.current = null;
      if (el) {
        el.focus();
        const max = el.value.length;
        const s = Math.max(0, Math.min(pending.start, max));
        const e = Math.max(s, Math.min(pending.end, max));
        el.setSelectionRange(s, e);
      }
    }, [blocks]);

    const applyInlineFormat = (block: LocalBlock, el: HTMLTextAreaElement, format: InlineFormat) => {
      const start = el.selectionStart;
      const end = el.selectionEnd;
      if (end <= start) return;
      const res = toggleInlineFormat(block.content, start, end, format);
      pendingSelectionRef.current = {
        blockId: block.id,
        start: res.selectionStart,
        end: res.selectionEnd,
      };
      commitBlocks((prev) => prev.map((b) => (b.id === block.id ? { ...b, content: res.content } : b)), true);
      setTextSelection({
        blockId: block.id,
        start: res.selectionStart,
        end: res.selectionEnd,
      });
    };

    const handleTextareaMouseDown = (blockId: string, e: React.MouseEvent<HTMLTextAreaElement>) => {
      if ((e.ctrlKey || e.metaKey) && e.shiftKey) {
        e.preventDefault();
        return;
      }
      if (e.button === 0) {
        isPointerSelectingRef.current = true;
        pointerSelectBlockIdRef.current = blockId;
        setTextSelection(null);
      }
    };

    const handleTextareaSelect = (blockId: string, e: React.SyntheticEvent<HTMLTextAreaElement>) => {
      syncSelectionFromElement(blockId, e.currentTarget);
    };

    const handleTextareaKeyUp = (blockId: string, e: React.KeyboardEvent<HTMLTextAreaElement>) => {
      if (e.key === "Escape") return;
      syncSelectionFromElement(blockId, e.currentTarget);
    };

    const handleTextareaFocus = (blockId: string) => {
      focusedBlockIdRef.current = blockId;
      setFocusedBlockId(blockId);
      if (blockMenuRef.current) setBlockMenu(null);
      if (selectedIdsRef.current.size > 0) setSelectedIds(new Set());
    };

    const handleTextareaBlur = (blockId: string) => {
      setFocusedBlockId((cur) => (cur === blockId ? null : cur));
      setTextSelection((cur) => (cur?.blockId === blockId ? null : cur));
    };

    const handleCompositionStart = () => {
      isComposingRef.current = true;
      setTextSelection(null);
    };

    const handleCompositionEnd = (blockId?: string, e?: React.CompositionEvent<HTMLTextAreaElement>) => {
      isComposingRef.current = false;
      if (blockId && e) {
        handleContentChange(blockId, e.currentTarget.value, true);
      }
    };

    const applyToolbarFormat = (format: InlineFormat) => {
      if (!textSelection) return;
      const blk = blocks.find((b) => b.id === textSelection.blockId);
      const el = refsMap.current.get(textSelection.blockId);
      if (!blk || !el || blk.blockType === "code") return;
      applyInlineFormat(blk, el, format);
    };

    const activeSelectionBlock =
      textSelection &&
      textSelection.blockId === focusedBlockId &&
      textSelection.end > textSelection.start &&
      !popover
        ? blocks.find((b) => b.id === textSelection.blockId) ?? null
        : null;

    const showSelectionToolbar = Boolean(
      activeSelectionBlock &&
        activeSelectionBlock.blockType !== "code" &&
        textSelection &&
        textSelection.end <= activeSelectionBlock.content.length,
    );

    const activeFormats =
      showSelectionToolbar && activeSelectionBlock && textSelection
        ? detectActiveInlineFormats(activeSelectionBlock.content, textSelection.start, textSelection.end)
        : { bold: false, italic: false, strike: false, code: false };

    const repositionSelectionToolbar = useCallback(() => {
      const toolbarEl = toolbarRef.current;
      if (!toolbarEl || !textSelection) return;
      const el = refsMap.current.get(textSelection.blockId);
      if (!el || !el.isConnected) {
        toolbarEl.style.visibility = "hidden";
        toolbarEl.style.pointerEvents = "none";
        return;
      }
      const lineRects = measureTextareaSelectionRects(el, textSelection.start, textSelection.end);
      const tbRect = toolbarEl.getBoundingClientRect();
      const scrollContainer = findScrollContainer(el);
      const containerBounds = scrollContainer
        ? scrollContainer.getBoundingClientRect()
        : { left: 0, top: 0, right: window.innerWidth, bottom: window.innerHeight };

      const pos = computeSelectionToolbarPosition(
        lineRects,
        { width: tbRect.width, height: tbRect.height },
        containerBounds,
        { width: window.innerWidth, height: window.innerHeight },
      );

      if (!pos.visible) {
        toolbarEl.style.visibility = "hidden";
        toolbarEl.style.pointerEvents = "none";
        return;
      }

      toolbarEl.dataset.placement = pos.placement;
      toolbarEl.style.left = `${pos.left}px`;
      toolbarEl.style.top = `${pos.top}px`;
      toolbarEl.style.visibility = "visible";
      toolbarEl.style.pointerEvents = "auto";
    }, [textSelection]);

    // Measure & position synchronously before first paint (zero flash/jump)
    useLayoutEffect(() => {
      if (!showSelectionToolbar) return;
      repositionSelectionToolbar();
    }, [showSelectionToolbar, repositionSelectionToolbar, activeSelectionBlock?.content]);

    // Smoothly track selection while scrolling or resizing (zero React re-renders during scroll)
    useEffect(() => {
      if (!showSelectionToolbar) return;
      const scheduleReposition = () => {
        if (scrollRafRef.current !== null) return;
        scrollRafRef.current = requestAnimationFrame(() => {
          scrollRafRef.current = null;
          repositionSelectionToolbar();
        });
      };

      window.addEventListener("scroll", scheduleReposition, true);
      window.addEventListener("resize", scheduleReposition);
      return () => {
        window.removeEventListener("scroll", scheduleReposition, true);
        window.removeEventListener("resize", scheduleReposition);
        if (scrollRafRef.current !== null) {
          cancelAnimationFrame(scrollRafRef.current);
          scrollRafRef.current = null;
        }
      };
    }, [showSelectionToolbar, repositionSelectionToolbar]);

    const handleKeyDown = (block: LocalBlock, idx: number, e: React.KeyboardEvent<HTMLTextAreaElement>) => {
      // CRITICAL: Japanese IME composition safety!
      if (e.nativeEvent.isComposing || e.keyCode === 229) return;

      if (e.key === "Escape" && urlPastePrompt) {
        e.preventDefault();
        setUrlPastePrompt(null);
        return;
      }

      const el = e.currentTarget;

      // Popover navigation
      if (popover && popover.blockId === block.id) {
        const count =
          popover.kind === "slash"
            ? filteredSlash.length + filteredSlashTypes.length
            : popover.kind === "mention"
              ? mentionHits.length + inlineCreateTypes.length
              : popover.kind === "tag"
                ? filteredInlineTags.length + (popover.query.trim() && !exactInlineTagMatch ? 1 : 0)
                : filteredQuickTypes.length;

        if (e.key === "ArrowDown" && count > 0) {
          e.preventDefault();
          setPopover({ ...popover, index: (popover.index + 1) % count });
          return;
        }
        if (e.key === "ArrowUp" && count > 0) {
          e.preventDefault();
          setPopover({ ...popover, index: (popover.index - 1 + count) % count });
          return;
        }
        if (e.key === "Escape") {
          e.preventDefault();
          setPopover(null);
          return;
        }
        if (e.key === "Enter" && count > 0) {
          e.preventDefault();
          if (popover.kind === "slash") {
            if (popover.index < filteredSlash.length) {
              applySlashAction(block.id, filteredSlash[popover.index].type);
            } else {
              const ot = filteredSlashTypes[popover.index - filteredSlash.length];
              if (ot) applyQuickCreate(block.id, ot);
            }
          } else if (popover.kind === "mention") {
            if (popover.index < mentionHits.length) {
              applyMentionPick(block.id, mentionHits[popover.index], popover.mode, popover.trigger);
            } else {
              const ot = inlineCreateTypes[popover.index - mentionHits.length];
              if (ot) {
                applyInlineCreateFromMention(block.id, popover.query, ot, popover.mode, popover.trigger);
              }
            }
          } else if (popover.kind === "tag") {
            if (popover.index < filteredInlineTags.length) {
              applyInlineTagPick(block.id, filteredInlineTags[popover.index], filteredInlineTags[popover.index].name);
            } else {
              applyInlineTagPick(block.id, null, popover.query);
            }
          } else if (popover.kind === "quick_create") {
            applyQuickCreate(block.id, filteredQuickTypes[popover.index]);
          }
          return;
        }
      }

      // Escape dismisses the floating selection toolbar (matching Capacities)
      if (e.key === "Escape" && textSelection && textSelection.blockId === block.id) {
        e.preventDefault();
        setTextSelection(null);
        return;
      }

      // Cross-block Undo / Redo (Ctrl+Z, Ctrl+Shift+Z, Ctrl+Y)
      if ((e.ctrlKey || e.metaKey) && !e.altKey) {
        const k = e.key.toLowerCase();
        if (k === "z" && !e.shiftKey) {
          if (historyRef.current.past.length > 0) {
            e.preventDefault();
            handleUndo();
            return;
          }
        }
        if ((k === "z" && e.shiftKey) || k === "y") {
          if (historyRef.current.future.length > 0) {
            e.preventDefault();
            handleRedo();
            return;
          }
        }
      }

      // Inline formatting shortcuts (Ctrl+B, Ctrl+I, Ctrl+Shift+S, Ctrl+E)
      if ((e.ctrlKey || e.metaKey) && !e.altKey && block.blockType !== "code") {
        const k = e.key.toLowerCase();
        if (k === "b" && !e.shiftKey) {
          e.preventDefault();
          applyInlineFormat(block, el, "bold");
          return;
        }
        if (k === "i" && !e.shiftKey) {
          e.preventDefault();
          applyInlineFormat(block, el, "italic");
          return;
        }
        if (k === "s" && e.shiftKey) {
          e.preventDefault();
          applyInlineFormat(block, el, "strike");
          return;
        }
        if (k === "e" && !e.shiftKey) {
          e.preventDefault();
          applyInlineFormat(block, el, "code");
          return;
        }
      }

      // Tab / Shift+Tab indentation for lists & todos
      if (
        e.key === "Tab" &&
        (block.blockType === "bullet" || block.blockType === "numbered" || block.blockType === "todo")
      ) {
        e.preventDefault();
        const curIndent = Number(block.props.indent || 0);
        const nextIndent = e.shiftKey ? Math.max(0, curIndent - 1) : Math.min(3, curIndent + 1);
        commitBlocks(
          (prev) =>
            prev.map((b) =>
              b.id === block.id ? { ...b, props: { ...b.props, indent: nextIndent } } : b,
            ),
          true,
        );
        return;
      }

      // Alt + ArrowUp / ArrowDown: Move block
      if (e.altKey && e.key === "ArrowUp") {
        e.preventDefault();
        moveBlock(block.id, -1);
        return;
      }
      if (e.altKey && e.key === "ArrowDown") {
        e.preventDefault();
        moveBlock(block.id, 1);
        return;
      }

      // Natural ArrowUp / ArrowDown movement across blocks (respecting soft-wrapped multi-line paragraphs!)
      if (!e.altKey && !e.shiftKey && !e.ctrlKey && e.key === "ArrowUp") {
        const beforeCaret = el.value.slice(0, el.selectionStart);
        const lineHeight = parseFloat(window.getComputedStyle(el).lineHeight) || 24;
        const isSoftWrapped = el.scrollHeight > lineHeight * 1.65;
        const atTop = isSoftWrapped ? el.selectionStart === 0 : !beforeCaret.includes("\n");
        if (atTop) {
          e.preventDefault();
          if (idx === 0) {
            onFocusTitle?.();
            return;
          }
          for (let j = idx - 1; j >= 0; j--) {
            if (TEXT_BLOCK_TYPES.has(blocks[j].blockType) || blocks[j].blockType === "code" || blocks[j].blockType === "group") {
              focusBlock(blocks[j].id, "end");
              return;
            }
          }
          onFocusTitle?.();
          return;
        }
      }
      if (!e.altKey && !e.shiftKey && !e.ctrlKey && e.key === "ArrowDown") {
        const afterCaret = el.value.slice(el.selectionEnd);
        const lineHeight = parseFloat(window.getComputedStyle(el).lineHeight) || 24;
        const isSoftWrapped = el.scrollHeight > lineHeight * 1.65;
        const atBottom = isSoftWrapped ? el.selectionEnd === el.value.length : !afterCaret.includes("\n");
        if (atBottom) {
          for (let j = idx + 1; j < blocks.length; j++) {
            if (TEXT_BLOCK_TYPES.has(blocks[j].blockType) || blocks[j].blockType === "code" || blocks[j].blockType === "group") {
              e.preventDefault();
              focusBlock(blocks[j].id, 0);
              return;
            }
          }
        }
      }

      // Ctrl + G: Group selected blocks
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "g" && selectedIds.size >= 2) {
        e.preventDefault();
        groupSelectedBlocks();
        return;
      }

      // Ctrl + Enter: Toggle todo checked or toggle open/close
      if ((e.ctrlKey || e.metaKey) && e.key === "Enter") {
        if (block.blockType === "todo") {
          e.preventDefault();
          commitBlocks(
            (prev) =>
              prev.map((b) =>
                b.id === block.id ? { ...b, props: { ...b.props, checked: !b.props.checked } } : b,
              ),
            true,
          );
          return;
        }
        if (block.blockType === "toggle") {
          e.preventDefault();
          commitBlocks(
            (prev) =>
              prev.map((b) =>
                b.id === block.id ? { ...b, props: { ...b.props, collapsed: !b.props.collapsed } } : b,
              ),
            true,
          );
          return;
        }
      }

      // Enter (without Shift, outside code/group): Split block cleanly at caret!
      if (e.key === "Enter" && !e.shiftKey && block.blockType !== "code" && block.blockType !== "group") {
        e.preventDefault();
        const isList =
          block.blockType === "bullet" ||
          block.blockType === "numbered" ||
          block.blockType === "todo";
        if (isList && block.content.trim().length === 0) {
          const curIndent = Number(block.props.indent || 0);
          if (curIndent > 0) {
            commitBlocks(
              (prev) =>
                prev.map((b) =>
                  b.id === block.id ? { ...b, props: { ...b.props, indent: curIndent - 1 } } : b,
                ),
              true,
            );
          } else {
            commitBlocks(
              (prev) => prev.map((b) => (b.id === block.id ? { ...b, blockType: "paragraph", props: {} } : b)),
              true,
            );
          }
          return;
        }

        const before = block.content.slice(0, el.selectionStart);
        const after = block.content.slice(el.selectionEnd);
        const nextId = makeClientId();
        const nextType: BlockType = isList ? block.blockType : "paragraph";
        const nextProps: Record<string, unknown> =
          nextType === "todo"
            ? { checked: false, priority: "medium", indent: block.props.indent || 0 }
            : isList && block.props.indent
              ? { indent: block.props.indent }
              : {};

        commitBlocks((prev) => {
          const copy = [...prev];
          copy[idx] = { ...copy[idx], content: before };
          copy.splice(idx + 1, 0, {
            id: nextId,
            blockType: nextType,
            content: after,
            props: nextProps,
          });
          return copy;
        }, true);
        focusBlock(nextId, 0);
        return;
      }

      // Backspace at position 0 -> revert non-paragraph OR merge cleanly with previous text block!
      if (e.key === "Backspace" && el.selectionStart === 0 && el.selectionEnd === 0) {
        if (block.blockType !== "paragraph") {
          e.preventDefault();
          const curIndent = Number(block.props.indent || 0);
          if (curIndent > 0) {
            commitBlocks(
              (prev) =>
                prev.map((b) =>
                  b.id === block.id ? { ...b, props: { ...b.props, indent: curIndent - 1 } } : b,
                ),
              true,
            );
          } else {
            // Preserve toggle details text instead of silently discarding it when reverting to paragraph!
            const preservedDetails =
              block.blockType === "toggle" && typeof block.props.details === "string" && block.props.details.trim()
                ? `\n${block.props.details}`
                : "";
            commitBlocks(
              (prev) =>
                prev.map((b) =>
                  b.id === block.id
                    ? { ...b, blockType: "paragraph", content: `${b.content}${preservedDetails}`, props: {} }
                    : b,
                ),
              true,
            );
          }
          return;
        }
        if (idx > 0) {
          const prevBlock = blocks[idx - 1];
          if (TEXT_BLOCK_TYPES.has(prevBlock.blockType)) {
            e.preventDefault();
            const joinOffset = prevBlock.content.length;
            commitBlocks((prev) => {
              const copy = prev.filter((b) => b.id !== block.id);
              copy[idx - 1] = { ...copy[idx - 1], content: prevBlock.content + block.content };
              return copy;
            }, true);
            focusBlock(prevBlock.id, joinOffset);
            return;
          }
          if (block.content === "" && blocks.length > 1) {
            e.preventDefault();
            commitBlocks((prev) => prev.filter((b) => b.id !== block.id), true);
            focusBlock(prevBlock.id, "end");
          }
        }
      }
    };

    const handleTailClick = () => {
      const last = blocks[blocks.length - 1];
      if (last && last.blockType === "paragraph") {
        focusBlock(last.id, "end");
        return;
      }
      const nid = makeClientId();
      commitBlocks(
        (prev) => [
          ...prev,
          { id: nid, blockType: "paragraph", content: "", props: {} },
        ],
        true,
      );
      focusBlock(nid, 0);
    };

    const allowSpellCheck = !editorPrefs?.disableSpellcheck;
    const showInlineIcons = editorPrefs?.showInlineTypeIcons ?? true;

    // Resolve live selected blocks & context menu targets safely against current `blocks`
    const selectedBlocksList =
      selectedIds.size > 0 ? blocks.filter((b) => selectedIds.has(b.id)) : [];
    const activeMenuPrimaryBlock = blockMenu
      ? blocks.find((b) => b.id === blockMenu.blockId) ?? null
      : null;
    const menuTargetIds: Set<string> = blockMenu
      ? selectedIds.size > 1 && selectedIds.has(blockMenu.blockId)
        ? selectedIds
        : new Set([blockMenu.blockId])
      : selectedIds;
    const menuTargetBlocks =
      menuTargetIds.size > 0 ? blocks.filter((b) => menuTargetIds.has(b.id)) : [];

    const computeMoveAndIndentFlags = (ids: ReadonlySet<string>) => {
      let firstIdx = -1;
      let lastIdx = -1;
      let canIndent = false;
      let canOutdent = false;
      for (let i = 0; i < blocks.length; i++) {
        const b = blocks[i];
        if (!ids.has(b.id)) continue;
        if (firstIdx === -1) firstIdx = i;
        lastIdx = i;
        if (b.blockType === "bullet" || b.blockType === "numbered" || b.blockType === "todo") {
          const ind = Number(b.props.indent || 0);
          if (ind < 3) canIndent = true;
          if (ind > 0) canOutdent = true;
        }
      }
      return {
        canMoveUp: firstIdx > 0,
        canMoveDown: lastIdx >= 0 && lastIdx < blocks.length - 1,
        canIndent,
        canOutdent,
      };
    };

    const menuFlags = activeMenuPrimaryBlock
      ? computeMoveAndIndentFlags(menuTargetIds)
      : { canMoveUp: false, canMoveDown: false, canIndent: false, canOutdent: false };
    const selectionFlags =
      selectedBlocksList.length > 0
        ? computeMoveAndIndentFlags(selectedIds)
        : { canMoveUp: false, canMoveDown: false, canIndent: false, canOutdent: false };

    const scrollContainerEl = findScrollContainer(editorRootRef.current);

    // Compute numbered list ordinal per block
    let listOrdinal = 0;

    return (
      <div
        ref={editorRootRef}
        className={`block-editor ${
          isTypingInEditor && !blockMenu && !dragState ? "is-typing" : ""
        } ${dragState ? "is-dragging" : ""}`}
        onMouseMove={(e) => {
          const prev = lastMousePosRef.current;
          if (!prev || Math.abs(e.clientX - prev.x) > 2 || Math.abs(e.clientY - prev.y) > 2) {
            lastMousePosRef.current = { x: e.clientX, y: e.clientY };
            if (isTypingInEditor) setIsTypingInEditor(false);
          }
        }}
        onDragOver={(e) => {
          if (e.dataTransfer.types.includes("Files")) {
            e.preventDefault();
          }
        }}
        onDrop={(e) => {
          const file = Array.from(e.dataTransfer.files || []).find((f) => f.type.startsWith("image/"));
          if (file) {
            e.preventDefault();
            const targetId = focusedBlockId || blocks[blocks.length - 1]?.id;
            if (targetId) insertImageFile(targetId, file);
          }
        }}
      >
        {/* Capacities Floating Selection Formatting Toolbar (viewport-fixed portal, zero layout shift) */}
        {showSelectionToolbar &&
          typeof document !== "undefined" &&
          createPortal(
            <div
              ref={toolbarRef}
              className="selection-toolbar"
              role="toolbar"
              aria-label={t("editor.toolbarAria")}
              data-placement="above"
              style={{ visibility: "hidden", left: 0, top: 0 }}
              onClick={(e) => e.stopPropagation()}
              onMouseDown={(e) => {
                // Keep focus & selection intact in the active textarea
                e.preventDefault();
              }}
            >
              <div className="selection-toolbar-group">
                <button
                  type="button"
                  className={`selection-toolbar-btn ${activeFormats.bold ? "active" : ""}`}
                  aria-pressed={activeFormats.bold}
                  title={t("editor.format.bold")}
                  onMouseDown={(e) => {
                    e.preventDefault();
                    applyToolbarFormat("bold");
                  }}
                >
                  <Bold size={14} />
                </button>
                <button
                  type="button"
                  className={`selection-toolbar-btn ${activeFormats.italic ? "active" : ""}`}
                  aria-pressed={activeFormats.italic}
                  title={t("editor.format.italic")}
                  onMouseDown={(e) => {
                    e.preventDefault();
                    applyToolbarFormat("italic");
                  }}
                >
                  <Italic size={14} />
                </button>
                <button
                  type="button"
                  className={`selection-toolbar-btn ${activeFormats.strike ? "active" : ""}`}
                  aria-pressed={activeFormats.strike}
                  title={t("editor.format.strike")}
                  onMouseDown={(e) => {
                    e.preventDefault();
                    applyToolbarFormat("strike");
                  }}
                >
                  <Strikethrough size={14} />
                </button>
              </div>
              <div className="selection-toolbar-divider" aria-hidden="true" />
              <div className="selection-toolbar-group">
                <button
                  type="button"
                  className={`selection-toolbar-btn ${activeFormats.code ? "active" : ""}`}
                  aria-pressed={activeFormats.code}
                  title={t("editor.format.code")}
                  onMouseDown={(e) => {
                    e.preventDefault();
                    applyToolbarFormat("code");
                  }}
                >
                  <Code size={14} />
                </button>
              </div>
            </div>,
            document.body,
          )}

        {/* Authentic Capacities Left-Handle Hover Tooltip */}
        <BlockHandleTooltip data={dragState || blockMenu ? null : hoveredHandle} />

        {/* Authentic Capacities Block Context Menu (viewport-fixed portal with flyout submenus) */}
        {blockMenu && activeMenuPrimaryBlock && menuTargetBlocks.length > 0 && (
          <BlockContextMenu
            anchorEl={gripBtnRefsMap.current.get(blockMenu.blockId) ?? blockMenu.anchorEl}
            containerEl={scrollContainerEl}
            primaryBlock={activeMenuPrimaryBlock}
            targetBlocks={menuTargetBlocks}
            canMoveUp={menuFlags.canMoveUp}
            canMoveDown={menuFlags.canMoveDown}
            canIndent={menuFlags.canIndent}
            canOutdent={menuFlags.canOutdent}
            onClose={() => setBlockMenu(null)}
            onSetBlockType={(bt) => applyTurnBlocksInto(menuTargetIds, bt)}
            onToggleBlockType={(kind) => applyToggleBlockType(menuTargetIds, kind)}
            onSetWidth={(w) => applySetBlocksWidth(menuTargetIds, w)}
            onMoveUp={() => applyMoveBlocks(menuTargetIds, -1)}
            onMoveDown={() => applyMoveBlocks(menuTargetIds, 1)}
            onIndent={() => applyIndentBlocks(menuTargetIds, 1)}
            onOutdent={() => applyIndentBlocks(menuTargetIds, -1)}
            onGroup={() => applyGroupBlocks(menuTargetIds)}
            onCopyPlain={() => applyCopyBlocks(menuTargetIds, "plain")}
            onCopyMarkdown={() => applyCopyBlocks(menuTargetIds, "markdown")}
            onDuplicate={() => applyDuplicateBlocks(menuTargetIds)}
            onDelete={() => applyDeleteBlocks(menuTargetIds)}
          />
        )}

        {/* Authentic Capacities Bottom Floating Block Selection Rail */}
        {!dragState && selectedBlocksList.length > 0 && (
          <BlockSelectionBar
            containerEl={scrollContainerEl}
            selectedBlocks={selectedBlocksList}
            canMoveUp={selectionFlags.canMoveUp}
            canMoveDown={selectionFlags.canMoveDown}
            onSetBlockType={(bt) => applyTurnBlocksInto(selectedIds, bt)}
            onToggleBlockType={(kind) => applyToggleBlockType(selectedIds, kind)}
            onSetWidth={(w) => applySetBlocksWidth(selectedIds, w)}
            onMoveUp={() => applyMoveBlocks(selectedIds, -1)}
            onMoveDown={() => applyMoveBlocks(selectedIds, 1)}
            onGroup={() => applyGroupBlocks(selectedIds)}
            onCopyPlain={() => applyCopyBlocks(selectedIds, "plain")}
            onDuplicate={() => applyDuplicateBlocks(selectedIds)}
            onDelete={() => applyDeleteBlocks(selectedIds)}
            onClearSelection={() => {
              setBlockMenu(null);
              setSelectedIds(new Set());
            }}
          />
        )}

        {/* Pointer-Events Drag Drop Indicator & Floating Ghost Preview */}
        {dragState &&
          typeof document !== "undefined" &&
          createPortal(
            <>
              {!dragState.isNoOp && (
                <div
                  className="block-drop-indicator"
                  aria-hidden="true"
                  style={{
                    left: dragState.indicatorLeft,
                    top: dragState.indicatorY,
                    width: dragState.indicatorWidth,
                  }}
                />
              )}
              <div
                className="block-drag-ghost"
                aria-hidden="true"
                style={{
                  left: dragState.pointerX + 14,
                  top: dragState.pointerY + 12,
                }}
              >
                <CapacitiesSixDotsIcon size={13} style={{ color: "var(--text-muted)", flexShrink: 0 }} />
                <span className="block-drag-ghost-text">{dragState.previewLabel}</span>
                {dragState.count > 1 && (
                  <span className="block-drag-ghost-badge">{dragState.count}</span>
                )}
              </div>
            </>,
            document.body,
          )}

        {blocks.map((block, idx) => {
          if (block.blockType === "numbered") {
            listOrdinal += 1;
          } else {
            listOrdinal = 0;
          }
          const currentOrdinal = listOrdinal;
          const widthMode = (block.props.width as string) || "standard";
          const indentLevel = Math.min(3, Math.max(0, Number(block.props.indent || 0)));
          const isFocused = focusedBlockId === block.id;
          const isSelected = selectedIds.has(block.id);
          const isMenuOpen = blockMenu?.blockId === block.id;
          const isDraggingSource = Boolean(dragState?.draggingIds.has(block.id));
          const showRich = !isFocused && hasRichMarkup(block.content);

          return (
            <div
              key={block.id}
              ref={(el) => {
                if (el) blockRowRefsMap.current.set(block.id, el);
                else blockRowRefsMap.current.delete(block.id);
              }}
              data-block-id={block.id}
              className={`block-row block-type-${block.blockType} ${isFocused ? "focused" : ""} ${
                isSelected ? "selected" : ""
              } ${isMenuOpen ? "menu-open" : ""} ${isDraggingSource ? "is-dragging-source" : ""} ${
                widthMode === "wide" ? "width-wide" : widthMode === "full" ? "width-full" : ""
              } ${indentLevel > 0 ? `indent-${indentLevel}` : ""}`}
              onClick={(e) => {
                if ((e.ctrlKey || e.metaKey) && e.shiftKey) {
                  e.preventDefault();
                  setBlockMenu(null);
                  lastSelectionAnchorIdRef.current = block.id;
                  setSelectedIds((prev) => {
                    const next = new Set(prev);
                    if (next.has(block.id)) next.delete(block.id);
                    else next.add(block.id);
                    return next;
                  });
                }
              }}
            >
              {/* Authentic Capacities Left Hover Handles (+ insert above/below, 6-dot drag/options) */}
              <div className="block-controls">
                <button
                  type="button"
                  className="block-handle-btn block-handle-plus"
                  aria-label={t("editor.addBlockBelow")}
                  onMouseDown={(e) => {
                    e.preventDefault();
                    e.stopPropagation();
                  }}
                  onMouseEnter={(e) => {
                    if (dragState || blockMenu) return;
                    setHoveredHandle({
                      anchorRect: e.currentTarget.getBoundingClientRect(),
                      line1Strong: t("editor.tooltip.plusClickAction"),
                      line1Rest: t("editor.tooltip.plusClickRest"),
                      line2Strong: t("editor.tooltip.plusShiftAction"),
                      line2Rest: t("editor.tooltip.plusShiftRest"),
                    });
                  }}
                  onMouseLeave={() => setHoveredHandle(null)}
                  onClick={(e) => {
                    e.stopPropagation();
                    insertAdjacentBlock(block.id, e.shiftKey ? "above" : "below");
                  }}
                >
                  <CapacitiesPlusIcon size={15} />
                </button>
                <button
                  ref={(el) => {
                    if (el) gripBtnRefsMap.current.set(block.id, el);
                    else gripBtnRefsMap.current.delete(block.id);
                  }}
                  type="button"
                  className={`block-handle-btn block-handle-grip ${isMenuOpen ? "active" : ""}`}
                  aria-label={t("editor.dragOrMenu")}
                  aria-haspopup="menu"
                  aria-expanded={isMenuOpen}
                  onMouseEnter={(e) => {
                    if (dragState || blockMenu) return;
                    setHoveredHandle({
                      anchorRect: e.currentTarget.getBoundingClientRect(),
                      line1Strong: t("editor.tooltip.gripDragAction"),
                      line1Rest: t("editor.tooltip.gripDragRest"),
                      line2Strong: t("editor.tooltip.gripClickAction"),
                      line2Rest: t("editor.tooltip.gripClickRest"),
                    });
                  }}
                  onMouseLeave={() => setHoveredHandle(null)}
                  onPointerDown={(e) => handleGripPointerDown(block.id, e)}
                  onClick={(e) => e.stopPropagation()}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" || e.key === " ") {
                      e.preventDefault();
                      e.stopPropagation();
                      openMenuForBlockHandle(block.id, e.currentTarget);
                    }
                  }}
                >
                  <CapacitiesSixDotsIcon size={15} />
                </button>
              </div>

              {/* Main Block Renderer */}
              <div className="block-content-wrap">
                {block.blockType === "divider" ? (
                  <hr className="block-divider" />
                ) : block.blockType === "object_ref" ? (
                  <EmbeddedObjectCard
                    refObjectId={String(block.props.refObjectId || "")}
                    display={
                      (block.props.display as "inline" | "small_card" | "wide_card" | "embed") ||
                      "wide_card"
                    }
                    onChangeDisplay={(d) =>
                      commitBlocks(
                        (prev) =>
                          prev.map((b) =>
                            b.id === block.id ? { ...b, props: { ...b.props, display: d } } : b,
                          ),
                        true,
                      )
                    }
                    onOpen={onOpenObject}
                  />
                ) : block.blockType === "image" ? (
                  <LocalImageBlock
                    mediaId={String(block.props.mediaId || "")}
                    caption={String(block.props.caption || "")}
                    onCaptionChange={(cap) =>
                      commitBlocks((prev) =>
                        prev.map((b) =>
                          b.id === block.id ? { ...b, props: { ...b.props, caption: cap } } : b,
                        ),
                      )
                    }
                  />
                ) : block.blockType === "todo" ? (
                  <div className="block-todo-wrap">
                    <input
                      type="checkbox"
                      className="todo-checkbox"
                      checked={Boolean(block.props.checked)}
                      onChange={(e) =>
                        commitBlocks(
                          (prev) =>
                            prev.map((b) =>
                              b.id === block.id
                                ? { ...b, props: { ...b.props, checked: e.target.checked } }
                                : b,
                            ),
                          true,
                        )
                      }
                    />
                    <div style={{ flex: 1, minWidth: 0 }}>
                      {showRich ? (
                        <RichInlineText
                          text={block.content}
                          tags={tags}
                          showInlineTypeIcons={showInlineIcons}
                          className={block.props.checked ? "todo-done" : ""}
                          onActivateEdit={() => focusBlock(block.id, "end")}
                          onOpenObject={onOpenObject}
                        />
                      ) : (
                        <AutoTextarea
                          value={block.content}
                          spellCheck={allowSpellCheck}
                          placeholder={t("editor.placeholder.todo")}
                          className={`block-textarea ${block.props.checked ? "todo-done" : ""}`}
                          onChange={(v) => handleContentChange(block.id, v)}
                          onKeyDown={(e) => handleKeyDown(block, idx, e)}
                          onKeyUp={(e) => handleTextareaKeyUp(block.id, e)}
                          onMouseDown={(e) => handleTextareaMouseDown(block.id, e)}
                          onPaste={(e) => handleBlockPaste(block.id, e)}
                          onSelect={(e) => handleTextareaSelect(block.id, e)}
                          onCompositionStart={handleCompositionStart}
                          onCompositionEnd={(e) => handleCompositionEnd(block.id, e)}
                          onFocus={() => handleTextareaFocus(block.id)}
                          onBlur={() => handleTextareaBlur(block.id)}
                          inputRef={getInputRefCallback(block.id)}
                        />
                      )}
                    </div>
                  </div>
                ) : block.blockType === "bullet" || block.blockType === "numbered" ? (
                  <div className="block-list-wrap">
                    <span className="list-marker">
                      {block.blockType === "bullet" ? "•" : `${currentOrdinal}.`}
                    </span>
                    <div style={{ flex: 1, minWidth: 0 }}>
                      {showRich ? (
                        <RichInlineText
                          text={block.content}
                          tags={tags}
                          showInlineTypeIcons={showInlineIcons}
                          onActivateEdit={() => focusBlock(block.id, "end")}
                          onOpenObject={onOpenObject}
                        />
                      ) : (
                        <AutoTextarea
                          value={block.content}
                          spellCheck={allowSpellCheck}
                          placeholder={t("editor.placeholder.list")}
                          className="block-textarea"
                          onChange={(v) => handleContentChange(block.id, v)}
                          onKeyDown={(e) => handleKeyDown(block, idx, e)}
                          onKeyUp={(e) => handleTextareaKeyUp(block.id, e)}
                          onMouseDown={(e) => handleTextareaMouseDown(block.id, e)}
                          onPaste={(e) => handleBlockPaste(block.id, e)}
                          onSelect={(e) => handleTextareaSelect(block.id, e)}
                          onCompositionStart={handleCompositionStart}
                          onCompositionEnd={(e) => handleCompositionEnd(block.id, e)}
                          onFocus={() => handleTextareaFocus(block.id)}
                          onBlur={() => handleTextareaBlur(block.id)}
                          inputRef={getInputRefCallback(block.id)}
                        />
                      )}
                    </div>
                  </div>
                ) : block.blockType === "callout" ? (
                  <div className={`block-callout ${String(block.props.tone || "info")}`}>
                    <button
                      className="icon-btn"
                      style={{ width: 24, height: 24, marginTop: 1 }}
                      title={t("editor.calloutSwitchTone")}
                      onClick={() => {
                        const tones = ["info", "tip", "warning", "note"];
                        const cur = tones.indexOf(String(block.props.tone || "info"));
                        const nextTone = tones[(cur + 1) % tones.length];
                        commitBlocks(
                          (prev) =>
                            prev.map((b) =>
                              b.id === block.id ? { ...b, props: { ...b.props, tone: nextTone } } : b,
                            ),
                          true,
                        );
                      }}
                    >
                      {block.props.tone === "warning" ? (
                        <AlertTriangle size={15} style={{ color: "var(--warning)" }} />
                      ) : block.props.tone === "tip" ? (
                        <Lightbulb size={15} style={{ color: "var(--success)" }} />
                      ) : (
                        <Info size={15} style={{ color: "var(--info)" }} />
                      )}
                    </button>
                    <div style={{ flex: 1, minWidth: 0 }}>
                      {showRich ? (
                        <RichInlineText
                          text={block.content}
                          tags={tags}
                          showInlineTypeIcons={showInlineIcons}
                          onActivateEdit={() => focusBlock(block.id, "end")}
                          onOpenObject={onOpenObject}
                        />
                      ) : (
                        <AutoTextarea
                          value={block.content}
                          spellCheck={allowSpellCheck}
                          placeholder={t("editor.placeholder.callout")}
                          className="block-textarea"
                          onChange={(v) => handleContentChange(block.id, v)}
                          onKeyDown={(e) => handleKeyDown(block, idx, e)}
                          onKeyUp={(e) => handleTextareaKeyUp(block.id, e)}
                          onMouseDown={(e) => handleTextareaMouseDown(block.id, e)}
                          onPaste={(e) => handleBlockPaste(block.id, e)}
                          onSelect={(e) => handleTextareaSelect(block.id, e)}
                          onCompositionStart={handleCompositionStart}
                          onCompositionEnd={(e) => handleCompositionEnd(block.id, e)}
                          onFocus={() => handleTextareaFocus(block.id)}
                          onBlur={() => handleTextareaBlur(block.id)}
                          inputRef={getInputRefCallback(block.id)}
                        />
                      )}
                    </div>
                  </div>
                ) : block.blockType === "quote" ? (
                  <div className="block-quote">
                    {showRich ? (
                      <RichInlineText
                        text={block.content}
                        tags={tags}
                        showInlineTypeIcons={showInlineIcons}
                        onActivateEdit={() => focusBlock(block.id, "end")}
                        onOpenObject={onOpenObject}
                      />
                    ) : (
                      <AutoTextarea
                        value={block.content}
                        spellCheck={allowSpellCheck}
                        placeholder={t("editor.placeholder.quote")}
                        className="block-textarea"
                        onChange={(v) => handleContentChange(block.id, v)}
                        onKeyDown={(e) => handleKeyDown(block, idx, e)}
                        onKeyUp={(e) => handleTextareaKeyUp(block.id, e)}
                        onMouseDown={(e) => handleTextareaMouseDown(block.id, e)}
                        onPaste={(e) => handleBlockPaste(block.id, e)}
                        onSelect={(e) => handleTextareaSelect(block.id, e)}
                        onCompositionStart={handleCompositionStart}
                        onCompositionEnd={(e) => handleCompositionEnd(block.id, e)}
                        onFocus={() => handleTextareaFocus(block.id)}
                        onBlur={() => handleTextareaBlur(block.id)}
                        inputRef={getInputRefCallback(block.id)}
                      />
                    )}
                  </div>
                ) : block.blockType === "code" ? (
                  <div className="block-code-card">
                    <div className="block-code-header">
                      <select
                        value={String(block.props.language || "plaintext")}
                        onChange={(e) =>
                          commitBlocks(
                            (prev) =>
                              prev.map((b) =>
                                b.id === block.id
                                  ? { ...b, props: { ...b.props, language: e.target.value } }
                                  : b,
                              ),
                            true,
                          )
                        }
                        style={{
                          border: "none",
                          background: "transparent",
                          fontSize: 11.5,
                          color: "var(--text-secondary)",
                          outline: "none",
                        }}
                      >
                        {["plaintext", "rust", "typescript", "sql", "json", "powershell", "python", "markdown"].map(
                          (codeLang) => (
                            <option key={codeLang} value={codeLang}>
                              {codeLang}
                            </option>
                          ),
                        )}
                      </select>
                      <button
                        className="btn btn-sm btn-ghost"
                        style={{ height: 22, fontSize: 11 }}
                        onClick={() => {
                          navigator.clipboard?.writeText(block.content);
                          setCopiedBlockId(block.id);
                          setTimeout(() => setCopiedBlockId(null), 1500);
                        }}
                      >
                        {copiedBlockId === block.id ? <Check size={12} /> : <Copy size={12} />}
                        <span>{copiedBlockId === block.id ? t("common.copied") : t("common.copy")}</span>
                      </button>
                    </div>
                    <div className="code-body-grid">
                      <div className="code-line-numbers" aria-hidden="true">
                        {Array.from(
                          { length: Math.max(1, block.content.split("\n").length) },
                          (_, li) => (
                            <div key={li}>{li + 1}</div>
                          ),
                        )}
                      </div>
                      <AutoTextarea
                        value={block.content}
                        placeholder={t("editor.placeholder.code")}
                        className="block-code-textarea"
                        noWrap
                        spellCheck={false}
                        onChange={(v) => handleContentChange(block.id, v)}
                        onKeyDown={(e) => handleKeyDown(block, idx, e)}
                        onFocus={() => setFocusedBlockId(block.id)}
                        onBlur={() => setFocusedBlockId((cur) => (cur === block.id ? null : cur))}
                        inputRef={getInputRefCallback(block.id)}
                      />
                    </div>
                  </div>
                ) : block.blockType === "toggle" ? (
                  <div className="block-toggle-card">
                    <div style={{ display: "flex", alignItems: "flex-start", gap: 6 }}>
                      <button
                        className="icon-btn"
                        style={{ width: 22, height: 22, marginTop: 3 }}
                        onClick={() =>
                          commitBlocks(
                            (prev) =>
                              prev.map((b) =>
                                b.id === block.id
                                  ? { ...b, props: { ...b.props, collapsed: !b.props.collapsed } }
                                  : b,
                              ),
                            true,
                          )
                        }
                      >
                        {block.props.collapsed ? <ChevronRight size={14} /> : <ChevronDown size={14} />}
                      </button>
                      <AutoTextarea
                        value={block.content}
                        spellCheck={allowSpellCheck}
                        placeholder={t("editor.placeholder.toggleHeading")}
                        className="block-textarea"
                        onChange={(v) => handleContentChange(block.id, v)}
                        onKeyDown={(e) => handleKeyDown(block, idx, e)}
                        onKeyUp={(e) => handleTextareaKeyUp(block.id, e)}
                        onMouseDown={(e) => handleTextareaMouseDown(block.id, e)}
                        onSelect={(e) => handleTextareaSelect(block.id, e)}
                        onCompositionStart={handleCompositionStart}
                        onCompositionEnd={(e) => handleCompositionEnd(block.id, e)}
                        onFocus={() => handleTextareaFocus(block.id)}
                        onBlur={() => handleTextareaBlur(block.id)}
                        inputRef={getInputRefCallback(block.id)}
                      />
                    </div>
                    {!block.props.collapsed && (
                      <div style={{ paddingLeft: 28, paddingTop: 4 }}>
                        <AutoTextarea
                          value={String(block.props.details || "")}
                          spellCheck={allowSpellCheck}
                          placeholder={t("editor.placeholder.toggleDetails")}
                          className="block-textarea"
                          onCompositionStart={handleCompositionStart}
                          onCompositionEnd={(e) => {
                            isComposingRef.current = false;
                            const nextVal = e.currentTarget.value;
                            commitBlocks((prev) =>
                              prev.map((b) =>
                                b.id === block.id ? { ...b, props: { ...b.props, details: nextVal } } : b,
                              ),
                            );
                          }}
                          onKeyDown={(e) => {
                            if (e.nativeEvent.isComposing || e.keyCode === 229) return;
                            if ((e.ctrlKey || e.metaKey) && !e.altKey) {
                              const k = e.key.toLowerCase();
                              if (k === "z" && !e.shiftKey && historyRef.current.past.length > 0) {
                                e.preventDefault();
                                handleUndo();
                              } else if (((k === "z" && e.shiftKey) || k === "y") && historyRef.current.future.length > 0) {
                                e.preventDefault();
                                handleRedo();
                              }
                            }
                          }}
                          onChange={(v) =>
                            commitBlocks(
                              (prev) =>
                                prev.map((b) =>
                                  b.id === block.id ? { ...b, props: { ...b.props, details: v } } : b,
                                ),
                              false,
                              isComposingRef.current ? { skipHistory: true, skipSave: true } : undefined,
                            )
                          }
                        />
                      </div>
                    )}
                  </div>
                ) : block.blockType === "group" ? (
                  <div className="block-group-box">
                    <div style={{ fontSize: 11, fontWeight: 600, color: "var(--text-muted)", marginBottom: 4 }}>
                      {String(block.props.label || t("editor.blockGroupDefault"))}
                    </div>
                    <AutoTextarea
                      value={block.content}
                      spellCheck={allowSpellCheck}
                      placeholder={t("editor.placeholder.groupContent")}
                      className="block-textarea"
                      onChange={(v) => handleContentChange(block.id, v)}
                      onKeyDown={(e) => handleKeyDown(block, idx, e)}
                      onKeyUp={(e) => handleTextareaKeyUp(block.id, e)}
                      onMouseDown={(e) => handleTextareaMouseDown(block.id, e)}
                      onSelect={(e) => handleTextareaSelect(block.id, e)}
                      onCompositionStart={handleCompositionStart}
                      onCompositionEnd={(e) => handleCompositionEnd(block.id, e)}
                      onFocus={() => handleTextareaFocus(block.id)}
                      onBlur={() => handleTextareaBlur(block.id)}
                      inputRef={getInputRefCallback(block.id)}
                    />
                  </div>
                ) : showRich ? (
                  <RichInlineText
                    text={block.content}
                    tags={tags}
                    showInlineTypeIcons={showInlineIcons}
                    className={
                      block.blockType === "heading1"
                        ? "block-h1"
                        : block.blockType === "heading2"
                          ? "block-h2"
                          : block.blockType === "heading3"
                            ? "block-h3"
                            : ""
                    }
                    onActivateEdit={() => focusBlock(block.id, "end")}
                    onOpenObject={onOpenObject}
                  />
                ) : (
                  <AutoTextarea
                    value={block.content}
                    spellCheck={allowSpellCheck}
                    placeholder={
                      block.blockType === "heading1"
                        ? t("editor.placeholder.h1")
                        : block.blockType === "heading2"
                          ? t("editor.placeholder.h2")
                          : block.blockType === "heading3"
                            ? t("editor.placeholder.h3")
                            : idx === 0
                              ? t("editor.placeholder.firstBlock")
                              : isFocused
                                ? t("editor.placeholder.focusedBlock")
                                : ""
                    }
                    className={`block-textarea ${
                      block.blockType === "heading1"
                        ? "block-h1"
                        : block.blockType === "heading2"
                          ? "block-h2"
                          : block.blockType === "heading3"
                            ? "block-h3"
                            : ""
                    }`}
                    onChange={(v) => handleContentChange(block.id, v)}
                    onKeyDown={(e) => handleKeyDown(block, idx, e)}
                    onKeyUp={(e) => handleTextareaKeyUp(block.id, e)}
                    onMouseDown={(e) => handleTextareaMouseDown(block.id, e)}
                    onPaste={(e) => handleBlockPaste(block.id, e)}
                    onSelect={(e) => handleTextareaSelect(block.id, e)}
                    onCompositionStart={handleCompositionStart}
                    onCompositionEnd={(e) => handleCompositionEnd(block.id, e)}
                    onFocus={() => handleTextareaFocus(block.id)}
                    onBlur={() => handleTextareaBlur(block.id)}
                    inputRef={getInputRefCallback(block.id)}
                  />
                )}

                {/* Capacities Smart URL Paste Action Bar */}
                {urlPastePrompt && urlPastePrompt.blockId === block.id && (
                  <div className="paste-url-bar">
                    <div style={{ display: "flex", alignItems: "center", gap: 8, minWidth: 0 }}>
                      <Globe size={14} style={{ color: "var(--text-primary)", flexShrink: 0 }} />
                      <span
                        style={{
                          overflow: "hidden",
                          textOverflow: "ellipsis",
                          whiteSpace: "nowrap",
                          color: "var(--text-secondary)",
                        }}
                      >
                        {t("editor.urlDetectedBanner")}
                      </span>
                    </div>
                    <div style={{ display: "flex", alignItems: "center", gap: 6, flexShrink: 0 }}>
                      <button
                        type="button"
                        className="btn btn-sm btn-primary"
                        disabled={urlPastePrompt.converting}
                        onClick={handleConvertPastedUrlToWeblink}
                      >
                        {urlPastePrompt.converting ? (
                          <Loader2 size={12} className="spin" />
                        ) : (
                          <Sparkles size={12} />
                        )}
                        <span>{urlPastePrompt.converting ? t("editor.urlParsing") : t("editor.urlConvertBtn")}</span>
                      </button>
                      <button
                        type="button"
                        className="btn btn-sm btn-ghost"
                        disabled={urlPastePrompt.converting}
                        onClick={() => setUrlPastePrompt(null)}
                      >
                        {t("editor.urlKeepPlain")}
                      </button>
                    </div>
                  </div>
                )}

                {/* Floating Slash / Mention (@ / [[) / Tag (#) / Quick-Create (+) Popovers */}
                {popover && popover.blockId === block.id && (
                  <div className="floating-popover" style={{ left: 0, top: "100%" }}>
                    {popover.kind === "slash" && (
                      <>
                        {filteredSlash.length > 0 && (
                          <>
                            <div className="popover-heading">{t("editor.popover.createBlock")}</div>
                            {filteredSlash.map((opt, i) => (
                              <button
                                key={opt.type}
                                className={`popover-item ${popover.index === i ? "active" : ""}`}
                                onMouseDown={(e) => {
                                  e.preventDefault();
                                  applySlashAction(block.id, opt.type);
                                }}
                              >
                                {opt.icon}
                                <div style={{ flex: 1 }}>
                                  <div style={{ fontWeight: 500 }}>{opt.label}</div>
                                  <div style={{ fontSize: 11, color: "var(--text-muted)" }}>{opt.desc}</div>
                                </div>
                              </button>
                            ))}
                          </>
                        )}

                        {filteredSlashTypes.length > 0 && (
                          <>
                            {filteredSlash.length > 0 && <div className="popover-sep" />}
                            <div className="popover-heading">{t("editor.popover.createObject")}</div>
                            {filteredSlashTypes.map((ot, oi) => {
                              const flatIdx = filteredSlash.length + oi;
                              return (
                                <button
                                  key={ot.id}
                                  className={`popover-item ${popover.index === flatIdx ? "active" : ""}`}
                                  onMouseDown={(e) => {
                                    e.preventDefault();
                                    applyQuickCreate(block.id, ot);
                                  }}
                                >
                                  <span
                                    className="type-icon-pill"
                                    style={getTypeBadgeStyle(ot.color)}
                                  >
                                    <StudioIcon name={ot.icon} size={12} color={ot.color} />
                                  </span>
                                  <div style={{ flex: 1 }}>
                                    <div style={{ fontWeight: 500 }}>{typeName(ot)}</div>
                                    <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                                      {ot.slug === "weblink"
                                        ? t("editor.popover.openAddWeblink")
                                        : t("editor.popover.createAndEmbed", { name: typeName(ot) })}
                                    </div>
                                  </div>
                                </button>
                              );
                            })}
                          </>
                        )}

                        {filteredSlash.length === 0 && filteredSlashTypes.length === 0 && (
                          <div style={{ padding: 10, fontSize: 12.5, color: "var(--text-muted)" }}>
                            {t("editor.popover.noMatchingCmd")}
                          </div>
                        )}
                      </>
                    )}

                    {popover.kind === "mention" && (
                      <>
                        <div className="popover-heading">
                          {popover.mode === "card"
                            ? t("editor.popover.embedCard")
                            : t("editor.popover.linkObject", { trigger: popover.trigger })}
                        </div>
                        {mentionHits.map((hit, i) => (
                          <button
                            key={hit.objectId}
                            className={`popover-item ${popover.index === i ? "active" : ""}`}
                            onMouseDown={(e) => {
                              e.preventDefault();
                              applyMentionPick(block.id, hit, popover.mode, popover.trigger);
                            }}
                          >
                            <StudioIcon name={hit.typeIcon} size={14} color={hit.typeColor} />
                            <div style={{ flex: 1, minWidth: 0 }}>
                              <div
                                style={{
                                  fontWeight: 500,
                                  overflow: "hidden",
                                  textOverflow: "ellipsis",
                                  whiteSpace: "nowrap",
                                }}
                              >
                                {hit.title}
                              </div>
                              <div style={{ fontSize: 11, color: "var(--text-muted)" }}>{typeName(hit.typeName)}</div>
                            </div>
                          </button>
                        ))}

                        {/* Capacities Signature From-the-Flow Inline Creation */}
                        {inlineCreateTypes.length > 0 && (
                          <>
                            {mentionHits.length > 0 && <div className="popover-sep" />}
                            <div className="popover-heading">
                              {t("editor.popover.createNow", { query: popover.query.trim() })}
                            </div>
                            {inlineCreateTypes.map((ot, ci) => {
                              const flatIdx = mentionHits.length + ci;
                              return (
                                <button
                                  key={ot.id}
                                  className={`popover-item ${popover.index === flatIdx ? "active" : ""}`}
                                  onMouseDown={(e) => {
                                    e.preventDefault();
                                    applyInlineCreateFromMention(
                                      block.id,
                                      popover.query,
                                      ot,
                                      popover.mode,
                                      popover.trigger,
                                    );
                                  }}
                                >
                                  <span
                                    className="type-icon-pill"
                                    style={getTypeBadgeStyle(ot.color)}
                                  >
                                    <StudioIcon name={ot.icon} size={12} color={ot.color} />
                                  </span>
                                  <span style={{ fontSize: 12.5 }}>
                                    {t("editor.popover.createAndLinkAs")}
                                    <strong>{typeName(ot)}</strong>
                                    {t("editor.popover.createAndLinkAsSuffix")}
                                  </span>
                                </button>
                              );
                            })}
                          </>
                        )}

                        {mentionHits.length === 0 && inlineCreateTypes.length === 0 && (
                          <div style={{ padding: 10, fontSize: 12.5, color: "var(--text-muted)" }}>
                            {t("editor.popover.typeObjectName")}
                          </div>
                        )}
                      </>
                    )}

                    {popover.kind === "tag" && (
                      <>
                        <div className="popover-heading">{t("editor.popover.inlineTag")}</div>
                        {filteredInlineTags.map((tg, i) => (
                          <button
                            key={tg.id}
                            className={`popover-item ${popover.index === i ? "active" : ""}`}
                            onMouseDown={(e) => {
                              e.preventDefault();
                              applyInlineTagPick(block.id, tg, tg.name);
                            }}
                          >
                            <span className="tag-pill-dot" style={{ background: tg.color }} />
                            <span style={{ flex: 1, fontWeight: 500 }}>#{tg.name}</span>
                            <span style={{ fontSize: 11, color: "var(--text-muted)" }}>{tg.objectCount}</span>
                          </button>
                        ))}
                        {popover.query.trim() && !exactInlineTagMatch && (
                          <>
                            {filteredInlineTags.length > 0 && <div className="popover-sep" />}
                            <button
                              className={`popover-item ${
                                popover.index === filteredInlineTags.length ? "active" : ""
                              }`}
                              onMouseDown={(e) => {
                                e.preventDefault();
                                applyInlineTagPick(block.id, null, popover.query);
                              }}
                            >
                              <Hash size={13} />
                              <span>
                                {t("editor.popover.createAndAttachTagPrefix")}
                                <strong>#{popover.query.trim()}</strong>
                                {t("editor.popover.createAndAttachTagSuffix")}
                              </span>
                            </button>
                          </>
                        )}
                      </>
                    )}

                    {popover.kind === "quick_create" && (
                      <>
                        <div className="popover-heading">{t("editor.popover.quickCreateEmbed")}</div>
                        {filteredQuickTypes.map((ot, i) => (
                          <button
                            key={ot.id}
                            className={`popover-item ${popover.index === i ? "active" : ""}`}
                            onMouseDown={(e) => {
                              e.preventDefault();
                              applyQuickCreate(block.id, ot);
                            }}
                          >
                            <span
                              className="type-icon-pill"
                              style={getTypeBadgeStyle(ot.color)}
                            >
                              <StudioIcon name={ot.icon} size={12} color={ot.color} />
                            </span>
                            <span>
                              {t("editor.popover.quickCreateItemPrefix")}
                              <strong>{typeName(ot)}</strong>
                              {t("editor.popover.quickCreateItemSuffix")}
                            </span>
                          </button>
                        ))}
                      </>
                    )}

                    {/* Capacities Signature Keyboard Hint Footer */}
                    <div className="popover-footer">
                      <span>{t("common.popoverNav")}</span>
                      <span>{t("common.popoverEsc")}</span>
                      <span>{t("common.popoverSelect")}</span>
                    </div>
                  </div>
                )}
              </div>
            </div>
          );
        })}

        {/* Click anywhere below blocks to continue typing effortlessly */}
        <div className="editor-tail-catcher" onClick={handleTailClick} />
      </div>
    );
  },
);
BlockEditor.displayName = "BlockEditor";
