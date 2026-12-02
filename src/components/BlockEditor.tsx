import React, {
  forwardRef,
  useCallback,
  useEffect,
  useImperativeHandle,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { createPortal } from "react-dom";
import { gapCursor } from "prosemirror-gapcursor";
import "prosemirror-gapcursor/style/gapcursor.css";
import { history, redo, undo } from "prosemirror-history";
import { Fragment, Slice, type Node as PMNode } from "prosemirror-model";
import { EditorState, TextSelection, type Transaction } from "prosemirror-state";
import { EditorView } from "prosemirror-view";
import "prosemirror-view/style/prosemirror.css";
import {
  AlertTriangle,
  Bold,
  Check,
  CheckSquare,
  ChevronDown,
  ChevronRight,
  Code,
  Code2,
  ExternalLink,
  FileText,
  Globe,
  Hash,
  Heading1,
  Heading2,
  Heading3,
  Heading4,
  Highlighter,
  Image as ImageIcon,
  Italic,
  Layers,
  Lightbulb,
  Link2,
  List,
  ListOrdered,
  Loader2,
  Minus,
  Paperclip,
  Quote,
  Search,
  Sparkles,
  Strikethrough,
  Table2,
  Underline,
  Unlink,
} from "lucide-react";
import { api, extractErrorCode, extractErrorMessage } from "../api/client";
import { loadLanguage, translate, useI18n, type TranslationKey } from "../i18n";
import type {
  Block,
  BlockInput,
  BlockType,
  FileAssetSummary,
  FileDropTicketPayload,
  ObjectDetail,
  ObjectSummary,
  ObjectTemplate,
  ObjectTemplateSummary,
  ObjectType,
  SearchHit,
  Tag,
} from "../types/models";
import {
  TEMPLATE_VARIABLE_PRESETS,
  resolveTemplateVariables,
} from "../utils/templateVars";
import { BlockContextMenu, type BlockWidthMode } from "./BlockContextMenu";
import { CapacitiesPlusIcon, CapacitiesSixDotsIcon } from "./BlockHandleIcons";
import { BlockSelectionBar } from "./BlockSelectionBar";
import { FileAttachmentCard, formatFileBytes, ScopedImageBlock } from "./FileAttachmentCard";
import { CURATED_COLORS, StudioIcon } from "./Icon";
import { MediaImage } from "./MediaImage";
import { TableBlockCard } from "./TableBlockCard";
import {
  computeBlockDropTarget,
  serializeBlocksMarkdown,
  serializeBlocksPlainText,
  type BlockRectEntry,
} from "../utils/blockDnd";
import { registerEditorFileDropHandler } from "../utils/fileDropBus";
import {
  enqueueObjectSave,
  notifyObjectUpdated,
  registerFlushHandler,
  subscribeObjectUpdated,
} from "../utils/flushRegistry";
import { buildScopedImageCacheKey, primeImageAssetFromBlob } from "../utils/mediaCache";
import { getTagBadgeStyle, getTypeBadgeStyle } from "../utils/palette";
import type { EditorPreferences } from "../utils/preferences";
import {
  computeSelectionToolbarPosition,
  findScrollContainer,
  measureDomSelectionRects,
} from "../utils/selectionToolbar";
import { extractHostname, isWeblinkAutoFetchEnabled, looksLikeStrictHttpUrl } from "../utils/url";
import {
  createToggleMarkCommand,
  deleteBlocksInView,
  detectPopoverTrigger,
  duplicateBlocksInView,
  findTopLevelBlockById,
  findTopLevelBlockByPos,
  focusBlockById,
  getActiveLinkRange,
  groupBlocksInView,
  indentBlocks,
  insertAdjacentParagraph,
  insertNodeAfterOrReplaceEmptyBlock,
  insertPlainTextAtSelection,
  isMarkActive,
  listTopLevelBlocks,
  moveBlocksByDelta,
  removeLink,
  reorderBlocksInView,
  replaceBlockWithNode,
  replaceRangeWithMention,
  replaceRangeWithPlainText,
  replaceRangeWithTag,
  setBlocksWidth,
  setOrUpdateLink,
  toggleBlocksKind,
  turnBlocksInto,
  type InlineMarkName,
} from "../editor/commands";
import { createGapacitiesNodeViews, type PortalEntry } from "../editor/nodeViews";
import {
  blockDecorationsKey,
  buildGapacitiesInputRulesPlugin,
  buildGapacitiesKeymapPlugins,
  createBlockDecorationsPlugin,
  createUniqueBlockIdPlugin,
  type EditorPlaceholderStrings,
} from "../editor/plugins";
import {
  gapacitiesSchema,
  makeBlockId,
  NON_TEXT_BLOCK_TYPES,
  normalizeEmbedDisplay,
  normalizeIndent,
  normalizeTableAlignments,
  normalizeTableColWidths,
  normalizeTableFitMode,
  normalizeTableHeaders,
  normalizeTableRows,
  sanitizeLinkHref,
  type TableColumnAlign,
  type TableFitMode,
} from "../editor/schema";
import {
  blocksDifferFromDoc,
  localBlocksToBlockInputs,
  parseBlocksToDoc,
  parseInlineMarkdownToNodes,
  parseMarkdownTextToBlockNodes,
  serializeDocToLocalBlocks,
  stripInlineFormattingToPlainText,
  type LocalBlock,
} from "../editor/serializer";

export interface BlockEditorHandle {
  focusFirstBlock: () => void;
  insertTextAtCursor: (text: string) => void;
  getCurrentBlocks: () => BlockInput[];
  flush: () => Promise<void>;
  undo: () => void;
  redo: () => void;
}

interface BlockEditorProps {
  objectId: string;
  spaceId: string;
  ownerKind?: "object" | "template";
  isDraft?: boolean;
  assetOwnerKind?: "object" | "template";
  assetOwnerId?: string;
  readOnly?: boolean;
  currentTypeId?: string;
  initialBlocks: Block[];
  assetRefs?: Record<string, FileAssetSummary>;
  enableNativeDrop?: boolean;
  revision?: number;
  objectTypes: ObjectType[];
  templates?: ObjectTemplateSummary[];
  tags?: Tag[];
  knownObjects?: ObjectSummary[];
  editorPrefs?: EditorPreferences;
  onAttachTag?: (tagId: string) => void;
  onAttachTags?: (tagIds: string[]) => void;
  onBootstrapRefresh?: () => void;
  onFocusTitle?: () => void;
  onEditorFocus?: () => void;
  onSavingChange?: (saving: boolean) => void;
  onOpenAddWeblink?: (initialUrl?: string) => void;
  onEnsurePersisted?: (blocks: BlockInput[]) => Promise<ObjectDetail | null>;
  onSaved?: (detail: ObjectDetail) => void;
  onTemplateSaved?: (template: ObjectTemplate) => void;
  onCustomSaveBlocks?: (blocks: BlockInput[]) => Promise<Record<string, FileAssetSummary> | void>;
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

interface ActivePopoverState {
  kind: "slash" | "mention" | "tag" | "quick_create" | "file_reuse" | "template_var";
  blockId: string;
  from: number;
  to: number;
  query: string;
  index: number;
  mode: "inline" | "card";
  trigger: "@" | "[[";
  coords: { left: number; top: number; bottom: number };
}

interface SelectionToolbarSnapshot {
  visible: boolean;
  from: number;
  to: number;
  blockId: string;
  blockType: BlockType;
  formats: Record<Exclude<InlineMarkName, "link">, boolean> & { link: boolean };
  linkHref: string | null;
}

interface CollapsedLinkPillState {
  href: string;
  from: number;
  to: number;
  rect: { left: number; top: number; bottom: number; right: number };
}

interface HoveredHandleState {
  blockId: string;
  blockType: BlockType;
  top: number;
  left: number;
}

const SLASH_OPTION_DEFS: {
  type: BlockType | "insert_image" | "insert_file" | "reuse_file" | "insert_object_ref";
  labelKey: TranslationKey;
  descKey: TranslationKey;
  keywords: string;
  icon: React.ReactNode;
}[] = [
  { type: "paragraph", labelKey: "editor.slash.paragraph.label", descKey: "editor.slash.paragraph.desc", keywords: "text p paragraph テキスト", icon: <FileText size={14} /> },
  { type: "heading1", labelKey: "editor.slash.heading1.label", descKey: "editor.slash.heading1.desc", keywords: "h1 heading 1 title 見出し", icon: <Heading1 size={14} /> },
  { type: "heading2", labelKey: "editor.slash.heading2.label", descKey: "editor.slash.heading2.desc", keywords: "h2 heading 2 section 見出し", icon: <Heading2 size={14} /> },
  { type: "heading3", labelKey: "editor.slash.heading3.label", descKey: "editor.slash.heading3.desc", keywords: "h3 heading 3 見出し", icon: <Heading3 size={14} /> },
  { type: "heading4", labelKey: "editor.slash.heading4.label", descKey: "editor.slash.heading4.desc", keywords: "h4 heading 4 見出し", icon: <Heading4 size={14} /> },
  { type: "todo", labelKey: "editor.slash.todo.label", descKey: "editor.slash.todo.desc", keywords: "todo task check checkbox タスク", icon: <CheckSquare size={14} /> },
  { type: "bullet", labelKey: "editor.slash.bullet.label", descKey: "editor.slash.bullet.desc", keywords: "bullet ul list 箇条書き", icon: <List size={14} /> },
  { type: "numbered", labelKey: "editor.slash.numbered.label", descKey: "editor.slash.numbered.desc", keywords: "number ol list 番号", icon: <ListOrdered size={14} /> },
  { type: "toggle", labelKey: "editor.slash.toggle.label", descKey: "editor.slash.toggle.desc", keywords: "toggle collapse accordion トグル 折りたたみ", icon: <ChevronRight size={14} /> },
  { type: "callout", labelKey: "editor.slash.callout.label", descKey: "editor.slash.callout.desc", keywords: "callout info tip warning note コールアウト", icon: <Lightbulb size={14} /> },
  { type: "quote", labelKey: "editor.slash.quote.label", descKey: "editor.slash.quote.desc", keywords: "quote citation 引用", icon: <Quote size={14} /> },
  { type: "code", labelKey: "editor.slash.code.label", descKey: "editor.slash.code.desc", keywords: "code snippet sql rust コード", icon: <Code2 size={14} /> },
  { type: "table", labelKey: "editor.slash.table.label", descKey: "editor.slash.table.desc", keywords: "table grid markdown 表 テーブル", icon: <Table2 size={14} /> },
  { type: "group", labelKey: "editor.slash.group.label", descKey: "editor.slash.group.desc", keywords: "group container box グループ", icon: <Layers size={14} /> },
  { type: "divider", labelKey: "editor.slash.divider.label", descKey: "editor.slash.divider.desc", keywords: "divider hr line 区切り線", icon: <Minus size={14} /> },
  { type: "insert_object_ref", labelKey: "editor.slash.embed.label", descKey: "editor.slash.embed.desc", keywords: "embed link card object ref 埋込 カード", icon: <Link2 size={14} /> },
  { type: "insert_image", labelKey: "editor.slash.image.label", descKey: "editor.slash.image.desc", keywords: "image photo picture media 画像", icon: <ImageIcon size={14} /> },
  { type: "insert_file", labelKey: "editor.slash.file.label", descKey: "editor.slash.file.desc", keywords: "file attach pdf zip doc markdown ファイル 添付", icon: <Paperclip size={14} /> },
  { type: "reuse_file", labelKey: "editor.slash.reuseFile.label", descKey: "editor.slash.reuseFile.desc", keywords: "reuse existing file space 再利用 保管 ファイル", icon: <Search size={14} /> },
];

const TURN_INTO_TOOLBAR_TYPES: { type: BlockType; labelKey: TranslationKey; icon: React.ReactNode }[] = [
  { type: "paragraph", labelKey: "editor.slash.paragraph.label", icon: <FileText size={13} /> },
  { type: "heading1", labelKey: "editor.slash.heading1.label", icon: <Heading1 size={13} /> },
  { type: "heading2", labelKey: "editor.slash.heading2.label", icon: <Heading2 size={13} /> },
  { type: "heading3", labelKey: "editor.slash.heading3.label", icon: <Heading3 size={13} /> },
  { type: "heading4", labelKey: "editor.slash.heading4.label", icon: <Heading4 size={13} /> },
  { type: "bullet", labelKey: "editor.slash.bullet.label", icon: <List size={13} /> },
  { type: "numbered", labelKey: "editor.slash.numbered.label", icon: <ListOrdered size={13} /> },
  { type: "todo", labelKey: "editor.slash.todo.label", icon: <CheckSquare size={13} /> },
  { type: "quote", labelKey: "editor.slash.quote.label", icon: <Quote size={13} /> },
  { type: "callout", labelKey: "editor.slash.callout.label", icon: <Lightbulb size={13} /> },
  { type: "toggle", labelKey: "editor.slash.toggle.label", icon: <ChevronRight size={13} /> },
];

function getHandleTopOffset(blockType: BlockType): number {
  switch (blockType) {
    case "heading1":
      return 9;
    case "heading2":
      return 7;
    case "heading3":
      return 5;
    case "heading4":
      return 4;
    case "callout":
    case "group":
      return 11;
    case "code":
    case "table":
      return 8;
    case "toggle":
      return 9;
    case "divider":
      return 2;
    default:
      return 3;
  }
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

const InlineMentionChip: React.FC<{
  objectId: string;
  label: string;
  showInlineTypeIcons: boolean;
  onOpenObject: (id: string, opts?: { newTab?: boolean; sidePanel?: boolean }) => void;
}> = React.memo(({ objectId, label, showInlineTypeIcons, onOpenObject }) => {
  const { t } = useI18n();
  const typeMeta = mentionTypeMetaCache.get(objectId);
  return (
    <button
      type="button"
      className="inline-mention"
      title={t("editor.mentionTooltip")}
      onMouseDown={(e) => {
        // Keep clicks crisp without dragging text selection inside the chip
        e.preventDefault();
      }}
      onClick={(e) => {
        e.preventDefault();
        e.stopPropagation();
        if (objectId) {
          onOpenObject(objectId, { newTab: e.ctrlKey || e.metaKey, sidePanel: e.shiftKey });
        }
      }}
    >
      {showInlineTypeIcons &&
        (typeMeta ? (
          <StudioIcon name={typeMeta.icon} size={12.5} color={typeMeta.color} />
        ) : (
          <FileText size={12} style={{ color: "var(--text-muted)" }} />
        ))}
      <span>{label}</span>
    </button>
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

  useEffect(() => {
    return subscribeObjectUpdated((updated) => {
      if (updated.object.id === refObjectId) {
        setDetail(updated);
      }
    });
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
    <div className="embed-ref-card" onClick={openHandler}>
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
                  <span className="type-icon-pill" style={getTypeBadgeStyle(obj.typeColor)}>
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
                {stripInlineFormattingToPlainText(b.content)}
              </div>
            ))}
          </div>
        )}
      </div>
    </div>
  );
});

const TablePortalBridge: React.FC<{
  node: PMNode;
  getPos: () => number | undefined;
  tags: Tag[];
  readOnly: boolean;
  onOpenObject: (objectId: string, opts?: { newTab?: boolean; sidePanel?: boolean }) => void;
  onCommitTable: (
    getPos: () => number | undefined,
    next: {
      headers: string[];
      alignments: TableColumnAlign[];
      rows: string[][];
      colWidths: number[];
      fitMode: TableFitMode;
    },
  ) => void;
  registerFlusher: (fn: () => void) => () => void;
}> = React.memo(({ node, getPos, tags, readOnly, onOpenObject, onCommitTable, registerFlusher }) => {
  const tableProps = useMemo(() => {
    const headers = normalizeTableHeaders(node.attrs.headers);
    const alignments = normalizeTableAlignments(node.attrs.alignments, headers.length);
    const rows = normalizeTableRows(node.attrs.rows, headers.length);
    const colWidths = normalizeTableColWidths(node.attrs.colWidths, headers.length);
    const fitMode = normalizeTableFitMode(node.attrs.fitMode);
    return { headers, alignments, rows, colWidths, fitMode };
  }, [node]);

  const handleChange = useCallback(
    (next: {
      headers: string[];
      alignments: TableColumnAlign[];
      rows: string[][];
      colWidths: number[];
      fitMode: TableFitMode;
    }) => {
      onCommitTable(getPos, next);
    },
    [getPos, onCommitTable],
  );

  return (
    <TableBlockCard
      headers={tableProps.headers}
      alignments={tableProps.alignments}
      rows={tableProps.rows}
      colWidths={tableProps.colWidths}
      fitMode={tableProps.fitMode}
      tags={tags}
      readOnly={readOnly}
      onOpenObject={onOpenObject}
      onChange={handleChange}
      registerFlusher={registerFlusher}
    />
  );
});
TablePortalBridge.displayName = "TablePortalBridge";

const MARKDOWN_PASTE_HINT_RE =
  /(^#{1,6}\s|^[-*+]\s|^\d+\.\s|^\[[ xX]\]\s|^>\s|^```|^\|.+\|$|\*\*[^*\n]+\*\*|~~[^~\n]+~~|==[^=\n]+==|`[^`\n]+`|@\[\[[^|\]]+\|[^\]]+\]\]|\[[^\]\n]+\]\(https?:\/\/[^\s)]+\))/m;

function buildSortKeyMap(blocks: readonly Block[]): Map<string, string> {
  const map = new Map<string, string>();
  for (const b of blocks) {
    if (b.id && b.sortKey) {
      map.set(b.id, b.sortKey);
    }
  }
  return map;
}

function isSingleEmptyParagraphLocal(blocks: LocalBlock[]): boolean {
  if (blocks.length === 0) return true;
  if (blocks.length !== 1) return false;
  const b = blocks[0];
  if (b.blockType !== "paragraph" || b.content.trim() !== "") return false;
  const props = b.props || {};
  for (const [k, v] of Object.entries(props)) {
    if (k === "rich") continue;
    if (k === "width" && (v === "standard" || !v)) continue;
    if (k === "indent" && (!v || v === 0)) continue;
    if (v !== undefined && v !== null && v !== "" && v !== false) return false;
  }
  return true;
}

function areLocalBlocksContentEquivalent(a: LocalBlock[], b: LocalBlock[]): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    const ba = a[i];
    const bb = b[i];
    if (ba.blockType !== bb.blockType || ba.content !== bb.content) return false;
    if (JSON.stringify(ba.props || {}) !== JSON.stringify(bb.props || {})) return false;
  }
  return true;
}

function isDraftBlocksUnchanged(current: LocalBlock[], baseline: LocalBlock[]): boolean {
  if (isSingleEmptyParagraphLocal(baseline) && isSingleEmptyParagraphLocal(current)) {
    return true;
  }
  return areLocalBlocksContentEquivalent(current, baseline);
}

export const BlockEditor = forwardRef<BlockEditorHandle, BlockEditorProps>(
  (
    {
      objectId,
      spaceId,
      ownerKind = "object",
      isDraft = false,
      assetOwnerKind,
      assetOwnerId,
      readOnly = false,
      currentTypeId,
      initialBlocks,
      assetRefs = {},
      enableNativeDrop = true,
      revision,
      objectTypes,
      templates = [],
      tags = [],
      knownObjects = [],
      editorPrefs,
      onAttachTag,
      onAttachTags,
      onBootstrapRefresh,
      onFocusTitle,
      onEditorFocus,
      onSavingChange,
      onOpenAddWeblink,
      onEnsurePersisted,
      onSaved,
      onTemplateSaved,
      onCustomSaveBlocks,
      onConflict,
      onOpenObject,
      onToast,
    },
    ref,
  ) => {
    const { lang, t, typeName } = useI18n();

    // Prime mention icon/color LRU cache from known objects
    const [mentionCacheTick, setMentionCacheTick] = useState(0);
    useEffect(() => {
      let updated = false;
      for (const o of knownObjects) {
        const prev = mentionTypeMetaCache.get(o.id);
        const icon = o.icon || o.typeIcon;
        if (!prev || prev.icon !== icon || prev.color !== o.typeColor) {
          setMentionTypeMeta(o.id, { icon, color: o.typeColor });
          updated = true;
        }
      }
      if (updated) setMentionCacheTick((v) => v + 1);
    }, [knownObjects]);

    const initialLocalBlocks = useMemo<LocalBlock[]>(() => {
      const doc = parseBlocksToDoc(initialBlocks);
      return serializeDocToLocalBlocks(doc);
    }, [objectId]);

    const [blocksSnapshot, setBlocksSnapshot] = useState<LocalBlock[]>(initialLocalBlocks);
    const [focusedBlockId, setFocusedBlockId] = useState<string | null>(null);
    const [selectedIds, setSelectedIds] = useState<Set<string>>(new Set());
    const [blockMenu, setBlockMenu] = useState<null | { blockId: string; anchorEl: HTMLElement }>(null);
    const [dragState, setDragState] = useState<BlockDragState | null>(null);
    const [hoveredHandle, setHoveredHandle] = useState<HoveredHandleState | null>(null);
    const [isTypingInEditor, setIsTypingInEditor] = useState<boolean>(false);
    const [urlPastePrompt, setUrlPastePrompt] = useState<null | {
      blockId: string;
      url: string;
      converting: boolean;
    }>(null);
    const [popover, setPopover] = useState<ActivePopoverState | null>(null);
    const [mentionHits, setMentionHits] = useState<SearchHit[]>([]);
    const [reusableFiles, setReusableFiles] = useState<FileAssetSummary[]>([]);
    const [localAssetMap, setLocalAssetMap] = useState<Record<string, FileAssetSummary>>(() => ({
      ...assetRefs,
    }));
    const [externalDropBar, setExternalDropBar] = useState<null | {
      insertIndex: number;
      top: number;
      left: number;
      width: number;
    }>(null);
    const [portals, setPortals] = useState<Map<string, PortalEntry>>(() => new Map());
    const [toolbarSnap, setToolbarSnap] = useState<SelectionToolbarSnapshot | null>(null);
    const [turnIntoOpen, setTurnIntoOpen] = useState<boolean>(false);
    const [linkEditState, setLinkEditState] = useState<null | {
      url: string;
      from: number;
      to: number;
    }>(null);
    const [collapsedLinkPill, setCollapsedLinkPill] = useState<CollapsedLinkPillState | null>(null);

    const editorRootRef = useRef<HTMLDivElement | null>(null);
    const pmMountRef = useRef<HTMLDivElement | null>(null);
    const viewRef = useRef<EditorView | null>(null);
    const gripBtnRef = useRef<HTMLButtonElement | null>(null);
    const toolbarRef = useRef<HTMLDivElement | null>(null);
    const linkInputRef = useRef<HTMLInputElement | null>(null);
    const popoverRef = useRef<ActivePopoverState | null>(null);
    const urlPastePromptRef = useRef(urlPastePrompt);
    const linkEditStateRef = useRef(linkEditState);
    const toolbarSnapRef = useRef(toolbarSnap);
    const latestBlocksRef = useRef<LocalBlock[]>(initialLocalBlocks);
    const focusedBlockIdRef = useRef<string | null>(focusedBlockId);
    const selectedIdsRef = useRef<Set<string>>(selectedIds);
    const blockMenuRef = useRef(blockMenu);
    const dragStateRef = useRef<BlockDragState | null>(dragState);
    const lastSelectionAnchorIdRef = useRef<string | null>(null);
    const lastMousePosRef = useRef<{ x: number; y: number } | null>(null);
    const dragCleanupRef = useRef<(() => void) | null>(null);
    const isPointerSelectingRef = useRef<boolean>(false);
    const toolbarDismissedRangeRef = useRef<string | null>(null);
    const scrollRafRef = useRef<number | null>(null);
    const mouseupRafRef = useRef<number | null>(null);
    const nextImmediateSaveRef = useRef<boolean>(false);

    const objectIdRef = useRef<string>(objectId);
    const spaceIdRef = useRef<string>(spaceId);
    const revisionRef = useRef<number | undefined>(revision);
    const knownSortKeysRef = useRef<Map<string, string>>(buildSortKeyMap(initialBlocks));
    const mountedObjectIdRef = useRef<string>(objectId);
    const isDraftRef = useRef<boolean>(isDraft);
    const prevIsDraftRef = useRef<boolean>(isDraft);
    const draftBaselineBlocksRef = useRef<LocalBlock[]>(initialLocalBlocks);
    const dirtyTargetRef = useRef<{ objectId: string; blocks: LocalBlock[]; revision?: number } | null>(null);
    const saveTimerRef = useRef<number | null>(null);
    const inFlightSaveRef = useRef<Promise<void>>(Promise.resolve());
    const ownSavedRevisionsRef = useRef<Set<number>>(new Set());
    const tableFlushersRef = useRef<Set<() => void>>(new Set());
    const editorInstanceKeyRef = useRef<string>(`blk_ed_${Math.random().toString(36).slice(2, 8)}`);

    // Live prop refs for stable ProseMirror callbacks
    const ownerKindRef = useRef(ownerKind);
    const readOnlyRef = useRef(readOnly);
    const tagsRef = useRef<Tag[]>(tags);
    const objectTypesRef = useRef<ObjectType[]>(objectTypes);
    const editorPrefsRef = useRef<EditorPreferences | undefined>(editorPrefs);
    const onEnsurePersistedRef = useRef(onEnsurePersisted);
    const onSavedRef = useRef(onSaved);
    const onTemplateSavedRef = useRef(onTemplateSaved);
    const onCustomSaveBlocksRef = useRef(onCustomSaveBlocks);
    const onConflictRef = useRef(onConflict);
    const onToastRef = useRef(onToast);
    const onFocusTitleRef = useRef(onFocusTitle);
    const onEditorFocusRef = useRef(onEditorFocus);
    const onSavingChangeRef = useRef(onSavingChange);
    const onAttachTagRef = useRef(onAttachTag);
    const onAttachTagsRef = useRef(onAttachTags);
    const onBootstrapRefreshRef = useRef(onBootstrapRefresh);
    const onOpenAddWeblinkRef = useRef(onOpenAddWeblink);
    const langRef = useRef(lang);

    ownerKindRef.current = ownerKind;
    readOnlyRef.current = readOnly;
    tagsRef.current = tags;
    objectTypesRef.current = objectTypes;
    editorPrefsRef.current = editorPrefs;
    onEnsurePersistedRef.current = onEnsurePersisted;
    onSavedRef.current = onSaved;
    onTemplateSavedRef.current = onTemplateSaved;
    onCustomSaveBlocksRef.current = onCustomSaveBlocks;
    onConflictRef.current = onConflict;
    onToastRef.current = onToast;
    onFocusTitleRef.current = onFocusTitle;
    onEditorFocusRef.current = onEditorFocus;
    onSavingChangeRef.current = onSavingChange;
    onAttachTagRef.current = onAttachTag;
    onAttachTagsRef.current = onAttachTags;
    onBootstrapRefreshRef.current = onBootstrapRefresh;
    onOpenAddWeblinkRef.current = onOpenAddWeblink;
    langRef.current = lang;
    spaceIdRef.current = spaceId;
    popoverRef.current = popover;
    urlPastePromptRef.current = urlPastePrompt;
    linkEditStateRef.current = linkEditState;
    toolbarSnapRef.current = toolbarSnap;
    focusedBlockIdRef.current = focusedBlockId;
    selectedIdsRef.current = selectedIds;
    blockMenuRef.current = blockMenu;
    dragStateRef.current = dragState;

    const placeholders = useMemo<EditorPlaceholderStrings>(
      () => ({
        firstBlock: t("editor.placeholder.firstBlock"),
        focusedBlock: t("editor.placeholder.focusedBlock"),
        h1: t("editor.placeholder.h1"),
        h2: t("editor.placeholder.h2"),
        h3: t("editor.placeholder.h3"),
        h4: t("editor.placeholder.h4"),
        todo: t("editor.placeholder.todo"),
        list: t("editor.placeholder.list"),
        callout: t("editor.placeholder.callout"),
        quote: t("editor.placeholder.quote"),
        code: t("editor.placeholder.code"),
        toggleHeading: t("editor.placeholder.toggleHeading"),
        toggleDetails: t("editor.placeholder.toggleDetails"),
        groupContent: t("editor.placeholder.groupContent"),
      }),
      [t],
    );
    const placeholdersRef = useRef(placeholders);
    placeholdersRef.current = placeholders;

    useEffect(() => {
      if (!assetRefs) return;
      setLocalAssetMap((prev) => ({ ...prev, ...assetRefs }));
    }, [assetRefs]);

    // ---------- Persistence & Optimistic Concurrency Queue ----------
    const adoptPersistedObject = useCallback((created: ObjectDetail, prevTargetId: string) => {
      const wasSameSession =
        objectIdRef.current === prevTargetId || objectIdRef.current === created.object.id;
      if (!wasSameSession) return;
      isDraftRef.current = false;
      prevIsDraftRef.current = false;
      objectIdRef.current = created.object.id;
      mountedObjectIdRef.current = created.object.id;
      ownSavedRevisionsRef.current.add(created.object.revision);
      revisionRef.current = created.object.revision;
      knownSortKeysRef.current = buildSortKeyMap(created.blocks);
      if (created.assetRefs) {
        setLocalAssetMap((prev) => ({ ...prev, ...created.assetRefs }));
      }
      if (dirtyTargetRef.current && dirtyTargetRef.current.objectId === prevTargetId) {
        dirtyTargetRef.current = {
          ...dirtyTargetRef.current,
          objectId: created.object.id,
          revision: created.object.revision,
        };
      }
      onSavedRef.current?.(created);
    }, []);

    const resolveLiveObjectIdForAction = useCallback(async (): Promise<string | null> => {
      if (!isDraftRef.current) return objectIdRef.current;
      const ensureFn = onEnsurePersistedRef.current;
      if (!ensureFn) return null;
      const prevTargetId = objectIdRef.current;
      const payload = localBlocksToBlockInputs(latestBlocksRef.current, knownSortKeysRef.current);
      const created = await ensureFn(payload);
      if (!created) return null;
      adoptPersistedObject(created, prevTargetId);
      notifyObjectUpdated(created);
      return created.object.id;
    }, [adoptPersistedObject]);

    const executeSave = useCallback(
      (targetId: string, snapBlocks: LocalBlock[], fallbackRev?: number): Promise<void> => {
        if (readOnlyRef.current) return Promise.resolve();
        const sortMap = objectIdRef.current === targetId ? knownSortKeysRef.current : undefined;
        const payload = localBlocksToBlockInputs(snapBlocks, sortMap);
        const customSave = onCustomSaveBlocksRef.current;

        if (isDraftRef.current && ownerKindRef.current === "object" && !customSave) {
          if (isDraftBlocksUnchanged(snapBlocks, draftBaselineBlocksRef.current)) {
            return Promise.resolve();
          }
          // Avoid materializing an otherwise empty draft purely because the user typed `/` to inspect the slash menu
          if (
            popoverRef.current?.kind === "slash" &&
            isSingleEmptyParagraphLocal(draftBaselineBlocksRef.current) &&
            snapBlocks.length === 1 &&
            snapBlocks[0].blockType === "paragraph" &&
            snapBlocks[0].content.startsWith("/")
          ) {
            return Promise.resolve();
          }
          const ensureFn = onEnsurePersistedRef.current;
          if (!ensureFn) return Promise.resolve();
          const queued = enqueueObjectSave(targetId, async () => {
            // Another concurrent operation (e.g. title edit or attachment) may have already materialized this draft
            if (!isDraftRef.current && objectIdRef.current !== targetId) {
              const liveId = objectIdRef.current;
              const liveRev = revisionRef.current;
              try {
                const detail = await api.saveObjectBlocks(liveId, payload, liveRev);
                if (objectIdRef.current === liveId) {
                  ownSavedRevisionsRef.current.add(detail.object.revision);
                  revisionRef.current = detail.object.revision;
                  knownSortKeysRef.current = buildSortKeyMap(detail.blocks);
                  if (detail.assetRefs) {
                    setLocalAssetMap((prev) => ({ ...prev, ...detail.assetRefs }));
                  }
                  onSavedRef.current?.(detail);
                }
                notifyObjectUpdated(detail);
              } catch (e) {
                onToastRef.current(
                  translate(langRef.current, "editor.saveFailed", { error: extractErrorMessage(e) }),
                  "error",
                );
              }
              return;
            }
            try {
              const created = await ensureFn(payload);
              if (!created) return;
              adoptPersistedObject(created, targetId);
              notifyObjectUpdated(created);
              // If an earlier in-flight materialization (e.g. triggered by a title edit)
              // persisted older blocks before these blocks were typed, persist the newer blocks now.
              const view = viewRef.current;
              if (
                objectIdRef.current === created.object.id &&
                view &&
                blocksDifferFromDoc(view.state.doc, created.blocks)
              ) {
                const latestPayload = localBlocksToBlockInputs(
                  latestBlocksRef.current,
                  knownSortKeysRef.current,
                );
                const synced = await api.saveObjectBlocks(
                  created.object.id,
                  latestPayload,
                  created.object.revision,
                );
                if (objectIdRef.current === synced.object.id) {
                  ownSavedRevisionsRef.current.add(synced.object.revision);
                  revisionRef.current = synced.object.revision;
                  knownSortKeysRef.current = buildSortKeyMap(synced.blocks);
                  if (synced.assetRefs) {
                    setLocalAssetMap((prev) => ({ ...prev, ...synced.assetRefs }));
                  }
                  onSavedRef.current?.(synced);
                }
                notifyObjectUpdated(synced);
              }
            } catch (e) {
              if (objectIdRef.current === targetId && !dirtyTargetRef.current) {
                dirtyTargetRef.current = {
                  objectId: targetId,
                  blocks: snapBlocks,
                  revision: fallbackRev,
                };
              }
              onToastRef.current(
                translate(langRef.current, "editor.saveFailed", { error: extractErrorMessage(e) }),
                "error",
              );
            }
          });
          inFlightSaveRef.current = queued;
          return queued;
        }

        if (ownerKindRef.current === "template" && !customSave) {
          const queued = enqueueObjectSave(`tpl:${targetId}`, async () => {
            onSavingChangeRef.current?.(true);
            try {
              const savedTpl = await api.saveTemplateBlocks(targetId, payload);
              if (objectIdRef.current === targetId) {
                if (savedTpl.assetRefs) {
                  setLocalAssetMap((prev) => ({ ...prev, ...savedTpl.assetRefs }));
                }
                onTemplateSavedRef.current?.(savedTpl);
              }
            } catch (e) {
              if (objectIdRef.current === targetId && !dirtyTargetRef.current) {
                dirtyTargetRef.current = {
                  objectId: targetId,
                  blocks: snapBlocks,
                  revision: fallbackRev,
                };
              }
              onToastRef.current(
                translate(langRef.current, "editor.saveFailed", { error: extractErrorMessage(e) }),
                "error",
              );
            } finally {
              onSavingChangeRef.current?.(false);
            }
          });
          inFlightSaveRef.current = queued;
          return queued;
        }

        if (customSave) {
          const queued = enqueueObjectSave(`tpl:${targetId}`, async () => {
            onSavingChangeRef.current?.(true);
            try {
              const nextAssets = await customSave(payload);
              if (objectIdRef.current === targetId && nextAssets) {
                setLocalAssetMap((prev) => ({ ...prev, ...nextAssets }));
              }
            } catch (e) {
              if (objectIdRef.current === targetId && !dirtyTargetRef.current) {
                dirtyTargetRef.current = {
                  objectId: targetId,
                  blocks: snapBlocks,
                  revision: fallbackRev,
                };
              }
              onToastRef.current(
                translate(langRef.current, "editor.saveFailed", { error: extractErrorMessage(e) }),
                "error",
              );
            } finally {
              onSavingChangeRef.current?.(false);
            }
          });
          inFlightSaveRef.current = queued;
          return queued;
        }

        const queued = enqueueObjectSave(targetId, async () => {
          const liveRev = objectIdRef.current === targetId ? revisionRef.current : fallbackRev;
          try {
            const detail = await api.saveObjectBlocks(targetId, payload, liveRev);
            if (objectIdRef.current === targetId) {
              ownSavedRevisionsRef.current.add(detail.object.revision);
              revisionRef.current = detail.object.revision;
              knownSortKeysRef.current = buildSortKeyMap(detail.blocks);
              if (detail.assetRefs) {
                setLocalAssetMap((prev) => ({ ...prev, ...detail.assetRefs }));
              }
              onSavedRef.current?.(detail);
            }
            notifyObjectUpdated(detail);
          } catch (e) {
            if (extractErrorCode(e) === "CONFLICT") {
              if (objectIdRef.current === targetId) {
                onToastRef.current(extractErrorMessage(e), "error");
                onConflictRef.current?.();
              }
            } else {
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
      [adoptPersistedObject],
    );

    const registerTableFlusher = useCallback((fn: () => void) => {
      tableFlushersRef.current.add(fn);
      return () => {
        tableFlushersRef.current.delete(fn);
      };
    }, []);

    const handleCommitTable = useCallback(
      (
        getPos: () => number | undefined,
        next: {
          headers: string[];
          alignments: TableColumnAlign[];
          rows: string[][];
          colWidths: number[];
          fitMode: TableFitMode;
        },
      ) => {
        const view = viewRef.current;
        const pos = getPos();
        if (!view || pos === undefined) return;
        const cur = view.state.doc.nodeAt(pos);
        if (!cur || cur.type.name !== "table") return;
        view.dispatch(
          view.state.tr.setNodeMarkup(pos, undefined, {
            ...cur.attrs,
            headers: next.headers,
            alignments: next.alignments,
            rows: next.rows,
            colWidths: next.colWidths,
            fitMode: next.fitMode,
          }),
        );
      },
      [],
    );

    const flushPending = useCallback(async (): Promise<void> => {
      for (const flusher of tableFlushersRef.current) {
        try {
          flusher();
        } catch {
          // ignore unmounted table flusher
        }
      }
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

    const runImmediateStructuralAction = useCallback((fn: (view: EditorView) => void) => {
      const view = viewRef.current;
      if (!view) return;
      nextImmediateSaveRef.current = true;
      try {
        fn(view);
      } finally {
        nextImmediateSaveRef.current = false;
      }
    }, []);

    // ---------- Synchronize Selection Toolbar / Popovers / Link Pill from ProseMirror ----------
    const syncUiFromView = useCallback((view: EditorView) => {
      const { state } = view;
      const { selection } = state;
      const topBlock = findTopLevelBlockByPos(state.doc, selection.from);
      const nextFocusedId = view.hasFocus() && topBlock ? topBlock.id : null;
      if (focusedBlockIdRef.current !== nextFocusedId) {
        focusedBlockIdRef.current = nextFocusedId;
        setFocusedBlockId(nextFocusedId);
      }

      if (view.composing || readOnlyRef.current) {
        setPopover(null);
        setToolbarSnap(null);
        setCollapsedLinkPill(null);
        return;
      }

      // 1. Popover trigger detection (/, +, @, [[, #, and {{ in Template Studio)
      const trigger = detectPopoverTrigger(state, {
        enableTemplateVars: ownerKindRef.current === "template",
      });
      if (trigger && view.hasFocus()) {
        let coords = { left: 100, top: 100, bottom: 120 };
        try {
          const c = view.coordsAtPos(trigger.from);
          coords = { left: c.left, top: c.top, bottom: c.bottom };
        } catch {
          // ignore unmounted pos
        }
        setPopover((prev) => {
          const sameTrigger =
            prev &&
            prev.kind === trigger.kind &&
            prev.blockId === trigger.blockId &&
            prev.from === trigger.from &&
            prev.query === trigger.query;
          return {
            kind: trigger.kind,
            blockId: trigger.blockId,
            from: trigger.from,
            to: trigger.to,
            query: trigger.query,
            index: sameTrigger ? prev.index : 0,
            mode: "inline",
            trigger: trigger.trigger || "@",
            coords,
          };
        });
        setToolbarSnap(null);
        setCollapsedLinkPill(null);
        return;
      } else {
        // Keep card-mode mention or file_reuse popover open when explicitly launched via slash menu
        setPopover((prev) =>
          prev && ((prev.kind === "mention" && prev.mode === "card") || prev.kind === "file_reuse")
            ? prev
            : null,
        );
      }

      // 2. Floating WYSIWYG selection toolbar (when non-empty TextSelection outside code blocks)
      const isNonEmptyTextSel =
        selection instanceof TextSelection &&
        !selection.empty &&
        !selection.$from.parent.type.spec.code &&
        topBlock !== null;

      if (isNonEmptyTextSel && !isPointerSelectingRef.current) {
        const rangeKey = `${selection.from}:${selection.to}`;
        if (toolbarDismissedRangeRef.current !== rangeKey) {
          toolbarDismissedRangeRef.current = null;
          const activeLink = getActiveLinkRange(state);
          setToolbarSnap({
            visible: true,
            from: selection.from,
            to: selection.to,
            blockId: topBlock.id,
            blockType: topBlock.blockType,
            formats: {
              bold: isMarkActive(state, "bold"),
              italic: isMarkActive(state, "italic"),
              underline: isMarkActive(state, "underline"),
              strike: isMarkActive(state, "strike"),
              code: isMarkActive(state, "code"),
              highlight: isMarkActive(state, "highlight"),
              link: Boolean(activeLink) || isMarkActive(state, "link"),
            },
            linkHref: activeLink?.href ?? null,
          });
          setCollapsedLinkPill(null);
          return;
        }
      } else {
        toolbarDismissedRangeRef.current = null;
        if (!linkEditStateRef.current) {
          setToolbarSnap(null);
          setTurnIntoOpen(false);
        }
      }

      // 3. Collapsed caret inside a link -> show quick Open / Edit / Unlink pill
      if (selection instanceof TextSelection && selection.empty && view.hasFocus()) {
        const activeLink = getActiveLinkRange(state);
        if (activeLink) {
          try {
            const cFrom = view.coordsAtPos(activeLink.from);
            const cTo = view.coordsAtPos(activeLink.to);
            setCollapsedLinkPill({
              href: activeLink.href,
              from: activeLink.from,
              to: activeLink.to,
              rect: {
                left: Math.min(cFrom.left, cTo.left),
                right: Math.max(cFrom.right, cTo.right),
                top: Math.min(cFrom.top, cTo.top),
                bottom: Math.max(cFrom.bottom, cTo.bottom),
              },
            });
            return;
          } catch {
            // fallback
          }
        }
      }
      setCollapsedLinkPill(null);
    }, []);

    // ---------- Image, File Attachment & Weblink Helpers ----------
    const insertAssetsAsBlocks = useCallback(
      (
        assets: FileAssetSummary[],
        opts?: { replaceBlockId?: string; afterBlockId?: string; atIndex?: number },
      ) => {
        if (assets.length === 0) return;
        setLocalAssetMap((prev) => {
          const next = { ...prev };
          for (const a of assets) next[a.id] = a;
          return next;
        });

        const pmNodes = assets.map((asset) =>
          asset.previewKind === "image"
            ? gapacitiesSchema.nodes.image.create({
                id: makeBlockId(),
                mediaId: asset.id,
                caption: "",
                width: "standard",
              })
            : gapacitiesSchema.nodes.attachment.create({
                id: makeBlockId(),
                assetId: asset.id,
                caption: "",
                width: "standard",
              }),
        );

        runImmediateStructuralAction((view) => {
          const entries = listTopLevelBlocks(view.state.doc);
          const nextChildren = entries.map((e) => e.node);
          const trailingParaId = makeBlockId();
          const trailingPara = gapacitiesSchema.nodes.paragraph.create({
            id: trailingParaId,
            width: "standard",
          });

          if (opts?.atIndex !== undefined) {
            const clamped = Math.max(0, Math.min(nextChildren.length, opts.atIndex));
            nextChildren.splice(clamped, 0, ...pmNodes);
            if (clamped + pmNodes.length === nextChildren.length) {
              nextChildren.push(trailingPara);
            }
          } else if (opts?.replaceBlockId) {
            const idx = entries.findIndex((e) => e.id === opts.replaceBlockId);
            if (idx >= 0) {
              nextChildren.splice(idx, 1, ...pmNodes, trailingPara);
            } else {
              nextChildren.push(...pmNodes, trailingPara);
            }
          } else {
            const targetId = opts?.afterBlockId || "";
            const idx = entries.findIndex((e) => e.id === targetId);
            const insertAt = idx >= 0 ? idx : Math.max(0, entries.length - 1);
            const cur = entries[insertAt];
            if (cur && cur.blockType === "paragraph" && cur.node.content.size === 0) {
              nextChildren.splice(insertAt, 1, ...pmNodes, trailingPara);
            } else {
              nextChildren.splice(insertAt + 1, 0, ...pmNodes, trailingPara);
            }
          }

          const tr = view.state.tr.replaceWith(
            0,
            view.state.doc.content.size,
            Fragment.fromArray(nextChildren),
          );
          const focusTarget = findTopLevelBlockById(tr.doc, trailingParaId);
          if (focusTarget) {
            tr.setSelection(TextSelection.create(tr.doc, focusTarget.pos + 1));
          }
          view.dispatch(tr.scrollIntoView());
          view.focus();
        });
      },
      [runImmediateStructuralAction],
    );

    const insertImageFile = useCallback(
      async (blockId: string, file: File) => {
        const initialId = objectIdRef.current;
        try {
          const targetId =
            ownerKindRef.current === "object" && isDraftRef.current
              ? await resolveLiveObjectIdForAction()
              : initialId;
          if (!targetId) return;
          const b64 = await fileToBase64(file);
          const filename = file.name || `clipboard_${Date.now()}.png`;
          const summary = await api.storeClipboardImage(
            spaceIdRef.current,
            targetId,
            b64,
            filename,
          );
          const scopeKey = buildScopedImageCacheKey(
            {
              spaceId: spaceIdRef.current,
              ownerKind: ownerKindRef.current,
              ownerId: targetId,
              assetId: summary.id,
            },
            "view2048",
          );
          primeImageAssetFromBlob(
            {
              id: summary.id,
              filename: summary.displayName,
              mimeType: summary.mimeHint,
              sizeBytes: summary.sizeBytes,
              sha256: summary.id,
            },
            file,
            scopeKey,
          );
          if (objectIdRef.current !== targetId) return;

          insertAssetsAsBlocks([summary], { afterBlockId: blockId });
          onToastRef.current(translate(langRef.current, "editor.toast.imageSavedClipboard"), "success");
        } catch (err) {
          onToastRef.current(extractErrorMessage(err), "error");
        }
      },
      [insertAssetsAsBlocks, resolveLiveObjectIdForAction],
    );

    // Register Native Tauri File Drop Target when active in main editor sheet
    useEffect(() => {
      if (!enableNativeDrop) return;
      const computeDropGeometry = (logicalY: number) => {
        const mountEl = pmMountRef.current;
        if (!mountEl) return null;
        const rows = mountEl.querySelectorAll<HTMLElement>(
          ".pm-editor-content > .block-row[data-block-id]",
        );
        const rects: BlockRectEntry[] = [];
        for (let i = 0; i < rows.length; i++) {
          const id = rows[i].getAttribute("data-block-id");
          if (!id) continue;
          const r = rows[i].getBoundingClientRect();
          rects.push({ id, top: r.top, bottom: r.bottom, left: r.left, right: r.right });
        }
        return computeBlockDropTarget(logicalY, rects, new Set());
      };

      return registerEditorFileDropHandler({
        isInsideEditor: (logicalX: number, logicalY: number) => {
          const root = editorRootRef.current;
          if (!root || !root.isConnected) return false;
          const scrollParent = findScrollContainer(root) || root;
          const r = scrollParent.getBoundingClientRect();
          return (
            r.width > 0 &&
            r.height > 0 &&
            logicalX >= r.left &&
            logicalX <= r.right &&
            logicalY >= r.top &&
            logicalY <= r.bottom
          );
        },
        onDragHover: (_logicalX: number, logicalY: number, active: boolean) => {
          if (!active) {
            setExternalDropBar(null);
            return;
          }
          const target = computeDropGeometry(logicalY);
          if (target) {
            setExternalDropBar({
              insertIndex: target.insertIndex,
              top: target.indicatorY,
              left: target.indicatorLeft,
              width: target.indicatorWidth,
            });
          }
        },
        onDropFiles: async (payload: FileDropTicketPayload) => {
          setExternalDropBar(null);
          const initialObjId = objectIdRef.current;
          const targetSpaceId = spaceIdRef.current;
          const dropGeo = computeDropGeometry(payload.logicalY);
          try {
            const targetObjId =
              ownerKindRef.current === "object" && isDraftRef.current
                ? await resolveLiveObjectIdForAction()
                : initialObjId;
            if (!targetObjId) return true;
            const ingested = await api.ingestDroppedFiles(
              payload.ticketId,
              targetSpaceId,
              targetObjId,
              false,
            );
            if (ingested.length === 0) return true;
            if (objectIdRef.current === targetObjId) {
              insertAssetsAsBlocks(
                ingested.map((r) => r.asset),
                dropGeo ? { atIndex: dropGeo.insertIndex } : undefined,
              );
              onToastRef.current(
                translate(langRef.current, "editor.toast.filesAttached", {
                  count: ingested.length,
                }),
                "success",
              );
            }
            return true;
          } catch (err) {
            onToastRef.current(extractErrorMessage(err, langRef.current), "error");
            return true;
          }
        },
      });
    }, [enableNativeDrop, insertAssetsAsBlocks, resolveLiveObjectIdForAction]);

    const handleConvertPastedUrlToWeblink = useCallback(async () => {
      const prompt = urlPastePromptRef.current;
      if (!prompt || prompt.converting) return;
      const targetId = objectIdRef.current;
      const { blockId, url } = prompt;
      const weblinkType = objectTypesRef.current.find((ot) => ot.slug === "weblink");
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
                spaceIdRef.current,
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
          spaceId: spaceIdRef.current,
          typeId: weblinkType.id,
          title,
          subtitle: subtitle || undefined,
          icon: "globe",
          coverColor: weblinkType.color,
          coverMediaId,
          properties: {
            url,
            source,
            readStatus: "Unread",
            ...(faviconDataUrl ? { faviconDataUrl } : {}),
          },
          initialBlocks: [{ blockType: "paragraph", content: "", props: {} }],
        });

        onBootstrapRefreshRef.current?.();
        if (objectIdRef.current !== targetId) return;

        const cardNode = gapacitiesSchema.nodes.object_ref.create({
          id: makeBlockId(),
          refObjectId: created.object.id,
          display: "wide_card",
          width: "standard",
        });

        runImmediateStructuralAction((view) => {
          const entry = findTopLevelBlockById(view.state.doc, blockId);
          if (!entry) {
            insertNodeAfterOrReplaceEmptyBlock(view, blockId, cardNode);
            return;
          }
          // Strip pasted URL from block text if present; replace block if only URL remained
          const rawText = entry.node.textContent.trim();
          if (rawText === url || rawText === "") {
            replaceBlockWithNode(view, blockId, cardNode, true);
          } else {
            // Remove the URL substring cleanly if it sits inside the block
            const tr = view.state.tr;
            if (entry.node.textContent.includes(url)) {
              let offset = 0;
              let deleted = false;
              entry.node.forEach((child) => {
                if (!deleted && child.isText && child.text) {
                  const found = child.text.indexOf(url);
                  if (found >= 0) {
                    const delFrom = entry.pos + 1 + offset + found;
                    tr.delete(delFrom, delFrom + url.length);
                    deleted = true;
                  }
                }
                offset += child.nodeSize;
              });
              if (deleted) {
                view.dispatch(tr);
              }
            }
            insertNodeAfterOrReplaceEmptyBlock(view, blockId, cardNode);
          }
        });

        onToastRef.current(translate(langRef.current, "editor.toast.weblinkEmbedded", { title }), "success");
        setUrlPastePrompt(null);
      } catch (err) {
        onToastRef.current(extractErrorMessage(err), "error");
        setUrlPastePrompt(null);
      }
    }, [runImmediateStructuralAction]);

    // ---------- Popover Filtering & Actions ----------
    const slashOptions = useMemo(
      () =>
        SLASH_OPTION_DEFS.map((opt) => ({
          ...opt,
          label: t(opt.labelKey),
          desc: t(opt.descKey),
        })),
      [t],
    );

    const filteredSlash = useMemo(() => {
      if (!popover || popover.kind !== "slash") return [];
      const q = popover.query;
      return slashOptions.filter(
        (o) =>
          o.label.toLowerCase().includes(q) ||
          o.desc.toLowerCase().includes(q) ||
          o.keywords.toLowerCase().includes(q),
      );
    }, [popover, slashOptions]);

    const filteredSlashTypes = useMemo(() => {
      if (!popover || popover.kind !== "slash" || ownerKind === "template") return [];
      const q = popover.query;
      return objectTypes
        .filter((ot) => ot.slug !== "daily_note")
        .filter(
          (ot) =>
            !q ||
            typeName(ot).toLowerCase().includes(q) ||
            ot.name.toLowerCase().includes(q) ||
            ot.slug.toLowerCase().includes(q),
        );
    }, [popover, ownerKind, objectTypes, typeName]);

    const filteredSlashTemplates = useMemo(() => {
      if (!popover || popover.kind !== "slash" || ownerKind === "template" || templates.length === 0) {
        return [];
      }
      const q = popover.query.trim().toLowerCase();
      const matched = templates.filter((tpl) => {
        if (!q) return currentTypeId ? tpl.typeId === currentTypeId : true;
        const ot = objectTypes.find((x) => x.id === tpl.typeId);
        const otLabel = ot ? typeName(ot).toLowerCase() : "";
        return (
          tpl.name.toLowerCase().includes(q) ||
          tpl.description.toLowerCase().includes(q) ||
          otLabel.includes(q) ||
          "template".includes(q) ||
          "テンプレート".includes(q)
        );
      });
      return [...matched]
        .sort((a, b) => {
          const aSame = currentTypeId && a.typeId === currentTypeId ? 0 : 1;
          const bSame = currentTypeId && b.typeId === currentTypeId ? 0 : 1;
          if (aSame !== bSame) return aSame - bSame;
          return a.sortOrder - b.sortOrder;
        })
        .slice(0, 8);
    }, [popover, ownerKind, templates, currentTypeId, objectTypes, typeName]);

    const filteredSlashTemplateVars = useMemo(() => {
      if (!popover || popover.kind !== "slash" || ownerKind !== "template") return [];
      const q = popover.query.trim().toLowerCase();
      return TEMPLATE_VARIABLE_PRESETS.filter((v) => {
        if (!q) return true;
        return (
          v.token.toLowerCase().includes(q) ||
          v.labelJa.toLowerCase().includes(q) ||
          v.labelEn.toLowerCase().includes(q) ||
          v.keywords.toLowerCase().includes(q) ||
          "variable".includes(q) ||
          "変数".includes(q)
        );
      });
    }, [popover, ownerKind]);

    const filteredTemplateVars = useMemo(() => {
      if (!popover || popover.kind !== "template_var") return [];
      const q = popover.query.trim().toLowerCase();
      return TEMPLATE_VARIABLE_PRESETS.filter((v) => {
        if (!q) return true;
        return (
          v.token.toLowerCase().includes(q) ||
          v.labelJa.toLowerCase().includes(q) ||
          v.labelEn.toLowerCase().includes(q) ||
          v.keywords.toLowerCase().includes(q)
        );
      });
    }, [popover]);

    const applyTemplateVariablePick = useCallback(
      (pop: ActivePopoverState, token: string) => {
        setPopover(null);
        runImmediateStructuralAction((v) => {
          replaceRangeWithPlainText(v, pop.from, pop.to, token);
        });
      },
      [runImmediateStructuralAction],
    );

    const filteredQuickTypes = useMemo(() => {
      if (!popover || popover.kind !== "quick_create") return [];
      const q = popover.query;
      return objectTypes
        .filter((ot) => ot.slug !== "daily_note")
        .filter(
          (ot) =>
            !q ||
            typeName(ot).toLowerCase().includes(q) ||
            ot.name.toLowerCase().includes(q) ||
            ot.slug.toLowerCase().includes(q),
        );
    }, [popover, objectTypes, typeName]);

    const inlineCreateTypes = useMemo(() => {
      if (!popover || popover.kind !== "mention" || !popover.query.trim()) return [];
      return objectTypes.filter((ot) => ot.slug !== "daily_note").slice(0, 5);
    }, [popover, objectTypes]);

    const filteredInlineTags = useMemo(() => {
      if (!popover || popover.kind !== "tag") return [];
      const q = popover.query.toLowerCase();
      return tags.filter((tg) => tg.name.toLowerCase().includes(q)).slice(0, 8);
    }, [popover, tags]);

    const exactInlineTagMatch = useMemo(() => {
      if (!popover || popover.kind !== "tag") return false;
      const q = popover.query.trim().toLowerCase();
      return tags.some((tg) => tg.name.toLowerCase() === q);
    }, [popover, tags]);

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

    // Fetch reusable non-confidential files in Space when `file_reuse` popover is open
    useEffect(() => {
      if (!popover || popover.kind !== "file_reuse") return;
      let alive = true;
      api
        .searchReusableFileAssets(spaceId, popover.query, 20)
        .then((items) => {
          if (alive) setReusableFiles(items);
        })
        .catch(() => {
          if (alive) setReusableFiles([]);
        });
      return () => {
        alive = false;
      };
    }, [popover?.kind === "file_reuse" ? popover.query : null, spaceId]);

    const applySlashAction = useCallback(
      async (
        pop: ActivePopoverState,
        action: BlockType | "insert_image" | "insert_file" | "reuse_file" | "insert_object_ref",
      ) => {
        const view = viewRef.current;
        if (!view) return;
        setPopover(null);

        if (action === "insert_object_ref") {
          // Clear `/...` text then open card-embed object picker
          runImmediateStructuralAction((v) => {
            v.dispatch(v.state.tr.delete(pop.from, pop.to));
          });
          setPopover({
            kind: "mention",
            blockId: pop.blockId,
            from: pop.from,
            to: pop.from,
            query: "",
            index: 0,
            mode: "card",
            trigger: "@",
            coords: pop.coords,
          });
          return;
        }

        if (action === "reuse_file") {
          runImmediateStructuralAction((v) => {
            v.dispatch(v.state.tr.delete(pop.from, pop.to));
          });
          setPopover({
            kind: "file_reuse",
            blockId: pop.blockId,
            from: pop.from,
            to: pop.from,
            query: "",
            index: 0,
            mode: "card",
            trigger: "@",
            coords: pop.coords,
          });
          return;
        }

        if (action === "insert_file") {
          runImmediateStructuralAction((v) => {
            v.dispatch(v.state.tr.delete(pop.from, pop.to));
          });
          const initialId = objectIdRef.current;
          const wasDraftAtStart = ownerKindRef.current === "object" && isDraftRef.current;
          try {
            const ingested = await api.pickAndIngestFiles(
              spaceIdRef.current,
              wasDraftAtStart ? null : initialId,
              false,
            );
            if (ingested.length === 0) return;
            if (wasDraftAtStart && isDraftRef.current) {
              if (objectIdRef.current !== initialId) return;
              const liveId = await resolveLiveObjectIdForAction();
              if (!liveId || objectIdRef.current !== liveId) return;
            } else if (objectIdRef.current !== initialId) {
              return;
            }
            insertAssetsAsBlocks(
              ingested.map((r) => r.asset),
              { replaceBlockId: pop.blockId },
            );
            onToastRef.current(
              translate(langRef.current, "editor.toast.filesAttached", { count: ingested.length }),
              "success",
            );
          } catch (e) {
            onToastRef.current(extractErrorMessage(e), "error");
          }
          return;
        }

        if (action === "insert_image") {
          runImmediateStructuralAction((v) => {
            v.dispatch(v.state.tr.delete(pop.from, pop.to));
          });
          const initialId = objectIdRef.current;
          const wasDraftAtStart = ownerKindRef.current === "object" && isDraftRef.current;
          try {
            const ingested = await api.pickAndIngestFiles(
              spaceIdRef.current,
              wasDraftAtStart ? null : initialId,
              false,
            );
            if (ingested.length === 0) return;
            if (wasDraftAtStart && isDraftRef.current) {
              if (objectIdRef.current !== initialId) return;
              const liveId = await resolveLiveObjectIdForAction();
              if (!liveId || objectIdRef.current !== liveId) return;
            } else if (objectIdRef.current !== initialId) {
              return;
            }
            insertAssetsAsBlocks(
              ingested.map((r) => r.asset),
              { replaceBlockId: pop.blockId },
            );
            const first = ingested[0].asset;
            onToastRef.current(
              first.previewKind === "image"
                ? translate(langRef.current, "editor.toast.imageSavedLocal", {
                    filename: first.displayName,
                  })
                : translate(langRef.current, "editor.toast.filesAttached", {
                    count: ingested.length,
                  }),
              "success",
            );
          } catch (e) {
            onToastRef.current(extractErrorMessage(e), "error");
          }
          return;
        }

        if (action === "divider") {
          const divNode = gapacitiesSchema.nodes.divider.create({
            id: makeBlockId(),
            width: "standard",
          });
          runImmediateStructuralAction((v) => {
            replaceBlockWithNode(v, pop.blockId, divNode, true);
          });
          return;
        }

        runImmediateStructuralAction((v) => {
          v.dispatch(v.state.tr.delete(pop.from, pop.to));
          turnBlocksInto(
            v,
            new Set([pop.blockId]),
            action,
            translate(langRef.current, "editor.blockGroupDefault"),
            pop.blockId,
          );
          if (action === "code") {
            const entry = findTopLevelBlockById(v.state.doc, pop.blockId);
            if (entry) {
              v.dispatch(v.state.tr.setNodeMarkup(entry.pos, undefined, { ...entry.node.attrs, language: "rust" }));
            }
          }
          focusBlockById(v, pop.blockId, "start");
        });
      },
      [insertAssetsAsBlocks, resolveLiveObjectIdForAction, runImmediateStructuralAction],
    );

    const applyMentionPick = useCallback(
      (pop: ActivePopoverState, hit: SearchHit) => {
        setPopover(null);
        setMentionTypeMeta(hit.objectId, { icon: hit.typeIcon, color: hit.typeColor });
        setMentionCacheTick((v) => v + 1);
        if (pop.mode === "card") {
          const cardNode = gapacitiesSchema.nodes.object_ref.create({
            id: makeBlockId(),
            refObjectId: hit.objectId,
            display: "wide_card",
            width: "standard",
          });
          runImmediateStructuralAction((v) => {
            replaceBlockWithNode(v, pop.blockId, cardNode, true);
          });
          return;
        }
        runImmediateStructuralAction((v) => {
          replaceRangeWithMention(v, pop.from, pop.to, hit.objectId, hit.title);
        });
      },
      [runImmediateStructuralAction],
    );

    const applyInlineCreateFromMention = useCallback(
      async (pop: ActivePopoverState, ot: ObjectType) => {
        setPopover(null);
        const targetId = objectIdRef.current;
        try {
          const created = await api.createObject({
            spaceId: spaceIdRef.current,
            typeId: ot.id,
            title: pop.query.trim() || translate(langRef.current, "editor.newObjectTitle", { name: typeName(ot) }),
          });
          setMentionTypeMeta(created.object.id, { icon: ot.icon, color: ot.color });
          setMentionCacheTick((v) => v + 1);
          onBootstrapRefreshRef.current?.();
          if (objectIdRef.current !== targetId) return;

          if (pop.mode === "card") {
            const cardNode = gapacitiesSchema.nodes.object_ref.create({
              id: makeBlockId(),
              refObjectId: created.object.id,
              display: "wide_card",
              width: "standard",
            });
            runImmediateStructuralAction((v) => {
              replaceBlockWithNode(v, pop.blockId, cardNode, true);
            });
          } else {
            runImmediateStructuralAction((v) => {
              replaceRangeWithMention(v, pop.from, pop.to, created.object.id, created.object.title);
            });
          }
          onToastRef.current(
            translate(langRef.current, "editor.toast.createdAndLinked", {
              type: typeName(ot),
              title: created.object.title,
            }),
            "success",
          );
        } catch (e) {
          onToastRef.current(extractErrorMessage(e), "error");
        }
      },
      [runImmediateStructuralAction, typeName],
    );

    const applyInlineTagPick = useCallback(
      async (pop: ActivePopoverState, existingTag: Tag | null, rawName: string) => {
        setPopover(null);
        const cleanName = existingTag ? existingTag.name : rawName.trim().replace(/^#/, "");
        if (!cleanName) return;
        const targetId = objectIdRef.current;

        let tagId = existingTag?.id;
        if (!tagId) {
          try {
            const color = CURATED_COLORS[tagsRef.current.length % CURATED_COLORS.length];
            const created = await api.createTag({
              spaceId: spaceIdRef.current,
              name: cleanName,
              color,
              description: "",
            });
            tagId = created.id;
            onBootstrapRefreshRef.current?.();
          } catch (e) {
            onToastRef.current(extractErrorMessage(e), "error");
            return;
          }
        }

        if (objectIdRef.current !== targetId) return;
        if (tagId && onAttachTagRef.current) {
          onAttachTagRef.current(tagId);
        }

        runImmediateStructuralAction((v) => {
          replaceRangeWithTag(v, pop.from, pop.to, cleanName, tagId || "");
        });
      },
      [runImmediateStructuralAction],
    );

    const applyQuickCreate = useCallback(
      async (pop: ActivePopoverState, ot: ObjectType) => {
        if (ot.slug === "weblink" && onOpenAddWeblinkRef.current) {
          setPopover(null);
          runImmediateStructuralAction((v) => {
            v.dispatch(v.state.tr.delete(pop.from, pop.to));
          });
          onOpenAddWeblinkRef.current();
          return;
        }
        const targetId = objectIdRef.current;
        const typedTitle = pop.kind === "quick_create" ? pop.query.trim() : "";
        const title = typedTitle || translate(langRef.current, "editor.newObjectTitle", { name: typeName(ot) });
        setPopover(null);
        try {
          const created = await api.createObject({
            spaceId: spaceIdRef.current,
            typeId: ot.id,
            title,
          });
          setMentionTypeMeta(created.object.id, { icon: ot.icon, color: ot.color });
          setMentionCacheTick((v) => v + 1);
          onBootstrapRefreshRef.current?.();
          if (objectIdRef.current !== targetId) return;

          const cardNode = gapacitiesSchema.nodes.object_ref.create({
            id: makeBlockId(),
            refObjectId: created.object.id,
            display: "wide_card",
            width: "standard",
          });
          runImmediateStructuralAction((v) => {
            replaceBlockWithNode(v, pop.blockId, cardNode, true);
          });
          onToastRef.current(
            translate(langRef.current, "editor.toast.createdAndEmbedded", {
              type: typeName(ot),
              title: created.object.title,
            }),
            "success",
          );
        } catch (e) {
          onToastRef.current(extractErrorMessage(e), "error");
        }
      },
      [runImmediateStructuralAction, typeName],
    );

    // Keep latest popover navigation/selection handler in a ref for ProseMirror `handleKeyDown`
    const applySlashInsertTemplate = useCallback(
      async (pop: ActivePopoverState, tpl: ObjectTemplateSummary) => {
        const view = viewRef.current;
        if (!view) return;
        setPopover(null);
        runImmediateStructuralAction((v) => {
          v.dispatch(v.state.tr.delete(pop.from, pop.to));
        });

        const targetId = objectIdRef.current;
        try {
          const expanded = await api.expandTemplateForEditor(
            tpl.id,
            isDraftRef.current ? null : targetId,
          );
          if (objectIdRef.current !== targetId) return;
          if (expanded.assetRefs && Object.keys(expanded.assetRefs).length > 0) {
            setLocalAssetMap((prev) => ({ ...prev, ...expanded.assetRefs }));
          }
          if (expanded.tagIds.length > 0) {
            if (onAttachTagsRef.current) {
              onAttachTagsRef.current(expanded.tagIds);
            } else if (onAttachTagRef.current) {
              for (const tid of expanded.tagIds) onAttachTagRef.current(tid);
            }
          }

          const nowIso = new Date().toISOString();
          const tempBlocks: Block[] = expanded.blocks.map((b, idx) => ({
            id: makeBlockId(),
            objectId: targetId,
            position: idx,
            blockType: b.blockType,
            content: b.content,
            props: b.props || {},
            createdAt: nowIso,
            updatedAt: nowIso,
          }));
          const parsedDoc = parseBlocksToDoc(tempBlocks);
          const insertedNodes: ReturnType<typeof parsedDoc.child>[] = [];
          parsedDoc.forEach((n) => insertedNodes.push(n));
          if (insertedNodes.length === 0) return;

          runImmediateStructuralAction((v) => {
            const entries = listTopLevelBlocks(v.state.doc);
            const nextChildren = entries.map((e) => e.node);
            const idx = entries.findIndex((e) => e.id === pop.blockId);
            const cur = idx >= 0 ? entries[idx] : undefined;
            const replaceEmpty =
              cur && cur.blockType === "paragraph" && cur.node.content.size === 0;

            const lastNode = insertedNodes[insertedNodes.length - 1];
            const needsTrailingPara = NON_TEXT_BLOCK_TYPES.has(lastNode.type.name as BlockType);
            const trailingId = makeBlockId();
            const nodesToSplice = needsTrailingPara
              ? [
                  ...insertedNodes,
                  gapacitiesSchema.nodes.paragraph.create({ id: trailingId, width: "standard" }),
                ]
              : insertedNodes;
            const focusTargetId = needsTrailingPara
              ? trailingId
              : String(lastNode.attrs.id || "");

            if (idx >= 0) {
              if (replaceEmpty) {
                nextChildren.splice(idx, 1, ...nodesToSplice);
              } else {
                nextChildren.splice(idx + 1, 0, ...nodesToSplice);
              }
            } else {
              nextChildren.push(...nodesToSplice);
            }

            const tr = v.state.tr.replaceWith(
              0,
              v.state.doc.content.size,
              Fragment.fromArray(nextChildren),
            );
            const focusBlock = focusTargetId ? findTopLevelBlockById(tr.doc, focusTargetId) : null;
            if (focusBlock && focusBlock.node.isTextblock) {
              tr.setSelection(
                TextSelection.create(tr.doc, focusBlock.pos + focusBlock.node.nodeSize - 1),
              );
            }
            v.dispatch(tr.scrollIntoView());
            v.focus();
          });

          onToastRef.current(
            translate(langRef.current, "editor.toast.templateInserted", { name: tpl.name }),
            "success",
          );
        } catch (err) {
          onToastRef.current(extractErrorMessage(err, langRef.current), "error");
        }
      },
      [runImmediateStructuralAction],
    );

    const popoverKeyHandlerRef = useRef<(e: KeyboardEvent) => boolean>(() => false);
    popoverKeyHandlerRef.current = (e: KeyboardEvent) => {
      const pop = popoverRef.current;
      if (!pop) return false;
      const count =
        pop.kind === "slash"
          ? filteredSlash.length +
            filteredSlashTemplateVars.length +
            filteredSlashTemplates.length +
            filteredSlashTypes.length
          : pop.kind === "template_var"
            ? filteredTemplateVars.length
            : pop.kind === "mention"
              ? mentionHits.length + inlineCreateTypes.length
              : pop.kind === "tag"
                ? filteredInlineTags.length + (pop.query.trim() && !exactInlineTagMatch ? 1 : 0)
                : pop.kind === "file_reuse"
                  ? reusableFiles.length
                  : filteredQuickTypes.length;

      if (e.key === "ArrowDown" && count > 0) {
        e.preventDefault();
        setPopover({ ...pop, index: (pop.index + 1) % count });
        return true;
      }
      if (e.key === "ArrowUp" && count > 0) {
        e.preventDefault();
        setPopover({ ...pop, index: (pop.index - 1 + count) % count });
        return true;
      }
      if (e.key === "Escape") {
        e.preventDefault();
        setPopover(null);
        return true;
      }
      if (e.key === "Enter" && count > 0) {
        e.preventDefault();
        if (pop.kind === "slash") {
          const varEnd = filteredSlash.length + filteredSlashTemplateVars.length;
          const tplEnd = varEnd + filteredSlashTemplates.length;
          if (pop.index < filteredSlash.length) {
            void applySlashAction(pop, filteredSlash[pop.index].type);
          } else if (pop.index < varEnd) {
            const vPreset = filteredSlashTemplateVars[pop.index - filteredSlash.length];
            if (vPreset) applyTemplateVariablePick(pop, vPreset.token);
          } else if (pop.index < tplEnd) {
            const tpl = filteredSlashTemplates[pop.index - varEnd];
            if (tpl) void applySlashInsertTemplate(pop, tpl);
          } else {
            const ot = filteredSlashTypes[pop.index - tplEnd];
            if (ot) void applyQuickCreate(pop, ot);
          }
        } else if (pop.kind === "template_var") {
          const vPreset = filteredTemplateVars[pop.index];
          if (vPreset) applyTemplateVariablePick(pop, vPreset.token);
        } else if (pop.kind === "mention") {
          if (pop.index < mentionHits.length) {
            applyMentionPick(pop, mentionHits[pop.index]);
          } else {
            const ot = inlineCreateTypes[pop.index - mentionHits.length];
            if (ot) void applyInlineCreateFromMention(pop, ot);
          }
        } else if (pop.kind === "tag") {
          if (pop.index < filteredInlineTags.length) {
            void applyInlineTagPick(pop, filteredInlineTags[pop.index], filteredInlineTags[pop.index].name);
          } else {
            void applyInlineTagPick(pop, null, pop.query);
          }
        } else if (pop.kind === "file_reuse") {
          const picked = reusableFiles[pop.index];
          if (picked) {
            setPopover(null);
            insertAssetsAsBlocks([picked], { replaceBlockId: pop.blockId });
          }
        } else if (pop.kind === "quick_create") {
          const ot = filteredQuickTypes[pop.index];
          if (ot) void applyQuickCreate(pop, ot);
        }
        return true;
      }
      return false;
    };

    // ---------- Block Structural Actions ----------
    const applyTurnBlocksInto = useCallback(
      (targetIds: ReadonlySet<string>, nextType: BlockType) => {
        runImmediateStructuralAction((v) => {
          turnBlocksInto(
            v,
            targetIds,
            nextType,
            translate(langRef.current, "editor.blockGroupDefault"),
          );
        });
      },
      [runImmediateStructuralAction],
    );

    const applyToggleBlockType = useCallback(
      (targetIds: ReadonlySet<string>, kind: "todo" | "quote" | "toggle") => {
        runImmediateStructuralAction((v) => {
          toggleBlocksKind(v, targetIds, kind);
        });
      },
      [runImmediateStructuralAction],
    );

    const applySetBlocksWidth = useCallback(
      (targetIds: ReadonlySet<string>, width: BlockWidthMode) => {
        runImmediateStructuralAction((v) => {
          setBlocksWidth(v, targetIds, width);
        });
      },
      [runImmediateStructuralAction],
    );

    const applyMoveBlocks = useCallback(
      (targetIds: ReadonlySet<string>, delta: -1 | 1) => {
        runImmediateStructuralAction((v) => {
          moveBlocksByDelta(v, targetIds, delta);
        });
      },
      [runImmediateStructuralAction],
    );

    const applyIndentBlocks = useCallback(
      (targetIds: ReadonlySet<string>, delta: -1 | 1) => {
        runImmediateStructuralAction((v) => {
          indentBlocks(v, targetIds, delta);
        });
      },
      [runImmediateStructuralAction],
    );

    const applyDuplicateBlocks = useCallback(
      (targetIds: ReadonlySet<string>) => {
        let clonedIds: string[] = [];
        runImmediateStructuralAction((v) => {
          clonedIds = duplicateBlocksInView(v, targetIds);
        });
        if (clonedIds.length > 0) {
          setSelectedIds(new Set(clonedIds));
          lastSelectionAnchorIdRef.current = clonedIds[0];
        }
      },
      [runImmediateStructuralAction],
    );

    const applyDeleteBlocks = useCallback(
      (targetIds: ReadonlySet<string>) => {
        setBlockMenu(null);
        setSelectedIds(new Set());
        runImmediateStructuralAction((v) => {
          deleteBlocksInView(v, targetIds);
        });
      },
      [runImmediateStructuralAction],
    );

    const applyGroupBlocks = useCallback(
      (targetIds: ReadonlySet<string>) => {
        if (targetIds.size === 0) return;
        let createdGroupId: string | null = null;
        const label =
          targetIds.size === 1
            ? translate(langRef.current, "editor.blockGroupDefault")
            : translate(langRef.current, "editor.groupedLabel", { count: targetIds.size });
        runImmediateStructuralAction((v) => {
          createdGroupId = groupBlocksInView(v, targetIds, label);
        });
        setBlockMenu(null);
        setSelectedIds(createdGroupId ? new Set([createdGroupId]) : new Set());
        onToastRef.current(translate(langRef.current, "editor.toast.grouped"), "info");
      },
      [runImmediateStructuralAction],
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
              translate(
                langRef.current,
                format === "markdown" ? "editor.toast.copiedMarkdown" : "editor.toast.copiedText",
              ),
              "success",
            );
          })
          .catch(() => {
            onToastRef.current(translate(langRef.current, "object.toast.clipboardCopyFailed"), "error");
          });
      },
      [],
    );

    const insertAdjacentBlock = useCallback(
      (blockId: string, position: "above" | "below") => {
        setBlockMenu(null);
        setSelectedIds(new Set());
        runImmediateStructuralAction((v) => {
          insertAdjacentParagraph(v, blockId, position);
        });
      },
      [runImmediateStructuralAction],
    );

    // ---------- Open Link Editor inside Selection Toolbar ----------
    const openLinkEditor = useCallback(() => {
      const view = viewRef.current;
      if (!view) return;
      const { state } = view;
      const { from, to, empty } = state.selection;
      const existing = getActiveLinkRange(state);
      if (empty && !existing) return;

      const targetFrom = empty && existing ? existing.from : from;
      const targetTo = empty && existing ? existing.to : to;
      if (empty && existing) {
        view.dispatch(state.tr.setSelection(TextSelection.create(state.doc, existing.from, existing.to)));
      }
      setTurnIntoOpen(false);
      setCollapsedLinkPill(null);
      setLinkEditState({
        url: existing?.href || "https://",
        from: targetFrom,
        to: targetTo,
      });
      requestAnimationFrame(() => {
        linkInputRef.current?.focus();
        linkInputRef.current?.select();
      });
    }, []);

    const commitLinkEditor = useCallback(() => {
      const view = viewRef.current;
      const edit = linkEditStateRef.current;
      if (!view || !edit) return;
      const trimmed = edit.url.trim();
      if (!trimmed) {
        runImmediateStructuralAction((v) => {
          v.dispatch(
            v.state.tr.setSelection(
              TextSelection.create(
                v.state.doc,
                Math.min(edit.from, v.state.doc.content.size),
                Math.min(edit.to, v.state.doc.content.size),
              ),
            ),
          );
          removeLink(v);
        });
        setLinkEditState(null);
        view.focus();
        return;
      }
      const normalized = /^https?:\/\//i.test(trimmed) || /^mailto:/i.test(trimmed) ? trimmed : `https://${trimmed}`;
      if (!sanitizeLinkHref(normalized)) {
        onToastRef.current(translate(langRef.current, "editor.link.invalidUrl"), "error");
        return;
      }
      runImmediateStructuralAction((v) => {
        v.dispatch(
          v.state.tr.setSelection(
            TextSelection.create(
              v.state.doc,
              Math.min(edit.from, v.state.doc.content.size),
              Math.min(edit.to, v.state.doc.content.size),
            ),
          ),
        );
        setOrUpdateLink(v, normalized);
      });
      setLinkEditState(null);
      view.focus();
    }, [runImmediateStructuralAction]);

    // ---------- Build ProseMirror Plugins ----------
    const createEditorPlugins = useCallback(() => {
      return [
        history({ depth: 150, newGroupDelay: 450 }),
        buildGapacitiesInputRulesPlugin(() => editorPrefsRef.current),
        ...buildGapacitiesKeymapPlugins({
          onFocusTitle: () => onFocusTitleRef.current?.(),
          onRequestLinkEdit: openLinkEditor,
          defaultGroupLabel: () => translate(langRef.current, "editor.blockGroupDefault"),
        }),
        gapCursor(),
        createUniqueBlockIdPlugin(),
        createBlockDecorationsPlugin(placeholdersRef.current),
      ];
    }, [openLinkEditor]);

    // ---------- Mount Unified ProseMirror EditorView ----------
    useEffect(() => {
      const mountEl = pmMountRef.current;
      if (!mountEl) return;

      const initialDoc = parseBlocksToDoc(latestBlocksRef.current);
      const state = EditorState.create({
        doc: initialDoc,
        plugins: createEditorPlugins(),
      });

      const nodeViews = createGapacitiesNodeViews({
        getTags: () => tagsRef.current,
        getTranslation: (key) => translate(langRef.current, key as TranslationKey),
        mountPortal: (entry) => {
          setPortals((prev) => {
            const next = new Map(prev);
            next.set(entry.key, entry);
            return next;
          });
        },
        updatePortal: (key, node) => {
          setPortals((prev) => {
            const cur = prev.get(key);
            if (!cur) return prev;
            const next = new Map(prev);
            next.set(key, { ...cur, node });
            return next;
          });
        },
        unmountPortal: (key) => {
          setPortals((prev) => {
            if (!prev.has(key)) return prev;
            const next = new Map(prev);
            next.delete(key);
            return next;
          });
        },
      });

      const view = new EditorView(mountEl, {
        state,
        nodeViews,
        editable: () => !readOnlyRef.current,
        attributes: () => ({
          class: "pm-editor-content",
          spellcheck: editorPrefsRef.current?.disableSpellcheck ? "false" : "true",
        }),
        dispatchTransaction(tr: Transaction) {
          const nextState = view.state.apply(tr);
          view.updateState(nextState);

          if (tr.docChanged) {
            setIsTypingInEditor(true);
            const serialized = serializeDocToLocalBlocks(nextState.doc);
            latestBlocksRef.current = serialized;
            setBlocksSnapshot(serialized);

            const prompt = urlPastePromptRef.current;
            if (prompt) {
              const blk = serialized.find((b) => b.id === prompt.blockId);
              if (!blk || !blk.content.includes(prompt.url)) {
                setUrlPastePrompt(null);
              }
            }

            if (!view.composing) {
              scheduleSave(serialized, nextImmediateSaveRef.current);
            }
          }

          syncUiFromView(view);
        },
        handleKeyDown(v, event) {
          // CRITICAL: Japanese IME composition safety on Windows WebView2!
          if (event.isComposing || event.keyCode === 229 || v.composing) {
            return false;
          }

          if (event.key === "Escape" && urlPastePromptRef.current) {
            event.preventDefault();
            setUrlPastePrompt(null);
            return true;
          }

          if (popoverRef.current && popoverKeyHandlerRef.current(event)) {
            return true;
          }

          if (event.key === "Escape") {
            if (linkEditStateRef.current) {
              event.preventDefault();
              setLinkEditState(null);
              return true;
            }
            if (toolbarSnapRef.current?.visible) {
              event.preventDefault();
              toolbarDismissedRangeRef.current = `${v.state.selection.from}:${v.state.selection.to}`;
              setToolbarSnap(null);
              setTurnIntoOpen(false);
              return true;
            }
          }

          // Ctrl+G groups multi-selected blocks
          if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "g" && selectedIdsRef.current.size >= 2) {
            event.preventDefault();
            applyGroupBlocks(selectedIdsRef.current);
            return true;
          }

          return false;
        },
        handlePaste(v, event) {
          const clipboard = event.clipboardData;
          if (!clipboard) return false;

          const topBlock = findTopLevelBlockByPos(v.state.doc, v.state.selection.from);
          const activeBlockId = topBlock?.id || latestBlocksRef.current[latestBlocksRef.current.length - 1]?.id || "";

          // 1. Image paste (screenshots / copied images)
          if (clipboard.items) {
            for (let i = 0; i < clipboard.items.length; i++) {
              const item = clipboard.items[i];
              if (item.type.startsWith("image/")) {
                const file = item.getAsFile();
                if (file) {
                  event.preventDefault();
                  void insertImageFile(activeBlockId, file);
                  return true;
                }
              }
            }
          }

          const plain = clipboard.getData("text/plain") || "";
          const html = clipboard.getData("text/html") || "";
          const trimmed = plain.trim();
          const inCodeBlock = v.state.selection.$from.parent.type.spec.code;

          // 2. Strict HTTP(S) URL paste -> link selected text OR insert linked URL + Weblink card banner
          if (!inCodeBlock && looksLikeStrictHttpUrl(trimmed)) {
            const safeHref = sanitizeLinkHref(trimmed);
            if (safeHref) {
              event.preventDefault();
              if (!v.state.selection.empty) {
                nextImmediateSaveRef.current = true;
                try {
                  setOrUpdateLink(v, safeHref);
                } finally {
                  nextImmediateSaveRef.current = false;
                }
                return true;
              }
              const linkMark = gapacitiesSchema.marks.link.create({ href: safeHref });
              const tr = v.state.tr.replaceSelectionWith(gapacitiesSchema.text(trimmed, [linkMark]), false);
              tr.removeStoredMark(gapacitiesSchema.marks.link);
              v.dispatch(tr.scrollIntoView());
              setUrlPastePrompt({ blockId: activeBlockId, url: trimmed, converting: false });
              return true;
            }
          }

          // 3. Plain-text Markdown / multi-line paste (when no rich HTML is present and outside code block)
          if (!inCodeBlock && plain && !html && (plain.includes("\n") || MARKDOWN_PASTE_HINT_RE.test(plain))) {
            event.preventDefault();
            const allowedTagNames = new Set(tagsRef.current.map((tg) => tg.name.toLowerCase()));
            if (!plain.includes("\n") && !/^(#{1,6}\s|[-*+]\s|\d+\.\s|\[[ xX]\]\s|>\s|```|---$)/.test(plain)) {
              const inlineNodes = parseInlineMarkdownToNodes(plain, { allowedTagNames });
              if (inlineNodes.length > 0) {
                const slice = new Slice(Fragment.fromArray(inlineNodes), 0, 0);
                v.dispatch(v.state.tr.replaceSelection(slice).scrollIntoView());
                return true;
              }
            }
            const parsedBlocks = parseMarkdownTextToBlockNodes(plain, { allowedTagNames });
            if (parsedBlocks.length > 0) {
              const slice = new Slice(Fragment.fromArray(parsedBlocks), 1, 1);
              nextImmediateSaveRef.current = true;
              try {
                v.dispatch(v.state.tr.replaceSelection(slice).scrollIntoView());
              } finally {
                nextImmediateSaveRef.current = false;
              }
              return true;
            }
          }

          return false;
        },
        handleDOMEvents: {
          mousedown(_v, event) {
            if ((event.ctrlKey || event.metaKey) && event.shiftKey) {
              event.preventDefault();
              return true;
            }
            if (event.button === 0) {
              isPointerSelectingRef.current = true;
              setToolbarSnap(null);
              setTurnIntoOpen(false);
              if (!linkEditStateRef.current) {
                setCollapsedLinkPill(null);
              }
            }
            return false;
          },
          click(_v, event) {
            const target = event.target as HTMLElement | null;
            const anchor = target?.closest("a.inline-url-link") as HTMLAnchorElement | null;
            if (anchor) {
              event.preventDefault();
              const href = sanitizeLinkHref(anchor.getAttribute("href") || "");
              if (href && (event.ctrlKey || event.metaKey)) {
                event.stopPropagation();
                api.openExternalUrl(href).catch(() => {});
                return true;
              }
            }
            return false;
          },
          focus(v) {
            onEditorFocusRef.current?.();
            if (blockMenuRef.current) setBlockMenu(null);
            if (selectedIdsRef.current.size > 0) setSelectedIds(new Set());
            syncUiFromView(v);
            return false;
          },
          blur(v) {
            // Defer blur cleanup slightly so clicks on toolbar/popovers keep state intact
            requestAnimationFrame(() => {
              const active = document.activeElement;
              if (
                active &&
                (active.closest(".selection-toolbar") ||
                  active.closest(".floating-popover") ||
                  active.closest(".pm-link-pill"))
              ) {
                return;
              }
              if (!v.hasFocus()) {
                focusedBlockIdRef.current = null;
                setFocusedBlockId(null);
                setPopover(null);
                setToolbarSnap(null);
                setTurnIntoOpen(false);
                setLinkEditState(null);
                setCollapsedLinkPill(null);
              }
            });
            return false;
          },
          compositionstart(v) {
            v.dom.classList.add("is-composing");
            setPopover(null);
            setToolbarSnap(null);
            setCollapsedLinkPill(null);
            return false;
          },
          compositionend(v) {
            v.dom.classList.remove("is-composing");
            requestAnimationFrame(() => {
              if (!viewRef.current) return;
              const serialized = serializeDocToLocalBlocks(v.state.doc);
              latestBlocksRef.current = serialized;
              setBlocksSnapshot(serialized);
              scheduleSave(serialized, false);
              syncUiFromView(v);
            });
            return false;
          },
        },
      });

      viewRef.current = view;
      return () => {
        viewRef.current = null;
        view.destroy();
      };
    }, [applyGroupBlocks, createEditorPlugins, insertImageFile, scheduleSave, syncUiFromView]);

    // ---------- Push Decoration & Spellcheck Metadata to ProseMirror ----------
    useEffect(() => {
      const view = viewRef.current;
      if (!view) return;
      const draggingIds = dragState ? dragState.draggingIds : new Set<string>();
      const tr = view.state.tr.setMeta(blockDecorationsKey, {
        selectedIds,
        draggingIds,
        menuBlockId: blockMenu?.blockId ?? null,
        focusedBlockId,
        placeholders,
      });
      view.dispatch(tr);
    }, [selectedIds, dragState, blockMenu, focusedBlockId, placeholders]);

    useEffect(() => {
      const view = viewRef.current;
      if (!view) return;
      view.dom.setAttribute("spellcheck", editorPrefs?.disableSpellcheck ? "false" : "true");
    }, [editorPrefs?.disableSpellcheck]);

    // Keep inline #tag chip colors synced live when tags change
    useEffect(() => {
      const mountEl = pmMountRef.current;
      if (!mountEl) return;
      mountEl.querySelectorAll<HTMLElement>(".inline-tag-chip[data-tag-name]").forEach((el) => {
        const tagId = el.getAttribute("data-tag-id") || "";
        const name = (el.getAttribute("data-tag-name") || "").toLowerCase();
        const matched = tagId
          ? tags.find((tg) => tg.id === tagId) || tags.find((tg) => tg.name.toLowerCase() === name)
          : tags.find((tg) => tg.name.toLowerCase() === name);
        if (matched) {
          el.setAttribute("data-tag-name", matched.name);
          el.textContent = `#${matched.name}`;
          const st = getTagBadgeStyle(matched.color);
          el.style.background = String(st.background || "");
          el.style.color = String(st.color || "");
          el.style.borderColor = String(st.borderColor || "");
        } else {
          el.style.background = "";
          el.style.color = "";
          el.style.borderColor = "";
        }
      });
    }, [tags]);

    // Complete pointer drag selection on window mouseup (Capacities hides toolbar mid-drag, shows on release)
    useEffect(() => {
      const handleWindowMouseUp = () => {
        if (!isPointerSelectingRef.current) return;
        isPointerSelectingRef.current = false;
        if (mouseupRafRef.current !== null) cancelAnimationFrame(mouseupRafRef.current);
        mouseupRafRef.current = requestAnimationFrame(() => {
          mouseupRafRef.current = null;
          if (viewRef.current) {
            syncUiFromView(viewRef.current);
          }
        });
      };
      window.addEventListener("mouseup", handleWindowMouseUp, true);
      return () => {
        window.removeEventListener("mouseup", handleWindowMouseUp, true);
        if (mouseupRafRef.current !== null) {
          cancelAnimationFrame(mouseupRafRef.current);
          mouseupRafRef.current = null;
        }
      };
    }, [syncUiFromView]);

    // ---------- Imperative Handle & Global Flush Registration ----------
    const handleUndo = useCallback(() => {
      const view = viewRef.current;
      if (!view) return;
      nextImmediateSaveRef.current = true;
      try {
        undo(view.state, view.dispatch);
      } finally {
        nextImmediateSaveRef.current = false;
      }
      view.focus();
    }, []);

    const handleRedo = useCallback(() => {
      const view = viewRef.current;
      if (!view) return;
      nextImmediateSaveRef.current = true;
      try {
        redo(view.state, view.dispatch);
      } finally {
        nextImmediateSaveRef.current = false;
      }
      view.focus();
    }, []);

      useImperativeHandle(
      ref,
      () => ({
        focusFirstBlock: () => {
          const view = viewRef.current;
          if (!view) return;
          const entries = listTopLevelBlocks(view.state.doc);
          if (entries[0]) {
            focusBlockById(view, entries[0].id, "end");
          }
        },
        insertTextAtCursor: (text: string) => {
          if (!text || readOnlyRef.current) return;
          runImmediateStructuralAction((v) => {
            insertPlainTextAtSelection(v, text);
          });
        },
        getCurrentBlocks: () =>
          localBlocksToBlockInputs(latestBlocksRef.current, knownSortKeysRef.current),
        flush: flushPending,
        undo: handleUndo,
        redo: handleRedo,
      }),
      [flushPending, handleUndo, handleRedo, runImmediateStructuralAction],
    );

    useEffect(() => {
      return registerFlushHandler(editorInstanceKeyRef.current, flushPending);
    }, [flushPending]);

    useEffect(() => {
      return () => {
        dragCleanupRef.current?.();
        void flushPending();
      };
    }, [flushPending]);

    // ---------- Reset State when Switching Object ----------
    const resetDocInView = useCallback(
      (nextBlocks: Block[]) => {
        knownSortKeysRef.current = buildSortKeyMap(nextBlocks);
        const view = viewRef.current;
        const freshDoc = parseBlocksToDoc(nextBlocks);
        const serialized = serializeDocToLocalBlocks(freshDoc);
        latestBlocksRef.current = serialized;
        setBlocksSnapshot(serialized);
        if (view) {
          const nextState = EditorState.create({
            doc: freshDoc,
            plugins: createEditorPlugins(),
          });
          view.updateState(nextState);
        }
      },
      [createEditorPlugins],
    );

    useEffect(() => {
      const prevWasDraft = prevIsDraftRef.current;
      prevIsDraftRef.current = isDraft;
      isDraftRef.current = isDraft;

      if (mountedObjectIdRef.current === objectId) {
        return;
      }

      // Seamless in-place promotion from draft -> persisted object (e.g. triggered by title/meta edit):
      // keep the live ProseMirror EditorView, caret, IME composition, and undo stack completely intact!
      if (prevWasDraft && !isDraft) {
        const prevId = mountedObjectIdRef.current;
        mountedObjectIdRef.current = objectId;
        objectIdRef.current = objectId;
        revisionRef.current = revision;
        knownSortKeysRef.current = buildSortKeyMap(initialBlocks);
        if (revision !== undefined) {
          ownSavedRevisionsRef.current.add(revision);
        }
        if (dirtyTargetRef.current && dirtyTargetRef.current.objectId === prevId) {
          dirtyTargetRef.current = {
            ...dirtyTargetRef.current,
            objectId,
            revision,
          };
        }
        setLocalAssetMap((prev) => ({ ...prev, ...assetRefs }));
        return;
      }

      mountedObjectIdRef.current = objectId;
      dragCleanupRef.current?.();
      void flushPending();
      objectIdRef.current = objectId;
      revisionRef.current = revision;
      ownSavedRevisionsRef.current.clear();
      setLocalAssetMap({ ...assetRefs });
      resetDocInView(initialBlocks);
      draftBaselineBlocksRef.current = latestBlocksRef.current;
      setFocusedBlockId(null);
      setSelectedIds(new Set());
      setPopover(null);
      setBlockMenu(null);
      setDragState(null);
      setHoveredHandle(null);
      setIsTypingInEditor(false);
      setUrlPastePrompt(null);
      setToolbarSnap(null);
      setLinkEditState(null);
      setCollapsedLinkPill(null);
    }, [objectId, isDraft, revision, initialBlocks, assetRefs, flushPending, resetDocInView]);

    // Sync external updates (revision restore, SidePanel edit, TasksView toggle)
    useEffect(() => {
      return subscribeObjectUpdated((updated) => {
        if (updated.object.id !== objectIdRef.current) return;
        const incomingRev = updated.object.revision;
        if (revisionRef.current !== undefined && incomingRev < revisionRef.current) return;
        revisionRef.current = incomingRev;
        if (updated.assetRefs) {
          setLocalAssetMap((prev) => ({ ...prev, ...updated.assetRefs }));
        }
        if (ownSavedRevisionsRef.current.delete(incomingRev)) return;

        const view = viewRef.current;
        if (!dirtyTargetRef.current && view && !view.composing && blocksDifferFromDoc(view.state.doc, updated.blocks)) {
          resetDocInView(updated.blocks);
        }
      });
    }, [resetDocInView]);

    useEffect(() => {
      if (revision === undefined) return;
      if (objectIdRef.current !== objectId) return;
      if (revisionRef.current !== undefined && revision <= revisionRef.current) return;
      revisionRef.current = revision;
      if (ownSavedRevisionsRef.current.delete(revision)) return;

      const view = viewRef.current;
      if (!dirtyTargetRef.current && view && !view.composing && blocksDifferFromDoc(view.state.doc, initialBlocks)) {
        resetDocInView(initialBlocks);
      }
    }, [revision, initialBlocks, objectId, resetDocInView]);

    // Clear block multi-selection when clicking outside handles / menu / selection rail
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

    // ---------- Floating Selection Toolbar Positioning ----------
    const showSelectionToolbar = Boolean(
      (toolbarSnap?.visible || linkEditState) && !popover && !dragState,
    );

    const repositionSelectionToolbar = useCallback(() => {
      const toolbarEl = toolbarRef.current;
      const view = viewRef.current;
      if (!toolbarEl || !view) return;

      let fallbackCoords: {
        from: { left: number; right: number; top: number; bottom: number };
        to: { left: number; right: number; top: number; bottom: number };
      } | null = null;

      const targetFrom = linkEditStateRef.current?.from ?? toolbarSnapRef.current?.from ?? view.state.selection.from;
      const targetTo = linkEditStateRef.current?.to ?? toolbarSnapRef.current?.to ?? view.state.selection.to;

      try {
        fallbackCoords = {
          from: view.coordsAtPos(Math.min(targetFrom, view.state.doc.content.size)),
          to: view.coordsAtPos(Math.min(targetTo, view.state.doc.content.size)),
        };
      } catch {
        fallbackCoords = null;
      }

      const lineRects = measureDomSelectionRects(view.dom, fallbackCoords);
      const tbRect = toolbarEl.getBoundingClientRect();
      const scrollContainer = findScrollContainer(editorRootRef.current);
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
    }, []);

    useLayoutEffect(() => {
      if (!showSelectionToolbar) return;
      repositionSelectionToolbar();
    }, [showSelectionToolbar, toolbarSnap, linkEditState, turnIntoOpen, repositionSelectionToolbar]);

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

    // ---------- Floating Gutter Handles & Block Menu / DnD ----------
    const resolveHoveredHandleForY = useCallback((clientY: number) => {
      const rootEl = editorRootRef.current;
      const mountEl = pmMountRef.current;
      if (!rootEl || !mountEl) return;
      const rows = mountEl.querySelectorAll<HTMLElement>(".pm-editor-content > .block-row[data-block-id]");
      let matchedRow: HTMLElement | null = null;
      for (let i = 0; i < rows.length; i++) {
        const r = rows[i].getBoundingClientRect();
        if (clientY >= r.top - 4 && clientY <= r.bottom + 4) {
          matchedRow = rows[i];
          break;
        }
      }
      if (!matchedRow) return;
      const id = matchedRow.getAttribute("data-block-id");
      if (!id) return;
      const view = viewRef.current;
      const entry = view ? findTopLevelBlockById(view.state.doc, id) : null;
      const blockType = entry ? entry.blockType : "paragraph";
      const rootRect = rootEl.getBoundingClientRect();
      const rowRect = matchedRow.getBoundingClientRect();
      const top = Math.round(rowRect.top - rootRect.top + getHandleTopOffset(blockType));
      const left = Math.round(rowRect.left - rootRect.left);
      setHoveredHandle((prev) =>
        prev && prev.blockId === id && prev.top === top && prev.left === left && prev.blockType === blockType
          ? prev
          : { blockId: id, blockType, top, left },
      );
    }, []);

    const activeHandleState: HoveredHandleState | null = useMemo(() => {
      if (blockMenu) {
        const rootEl = editorRootRef.current;
        const rowEl = pmMountRef.current?.querySelector<HTMLElement>(
          `.block-row[data-block-id="${CSS.escape(blockMenu.blockId)}"]`,
        );
        const blk = blocksSnapshot.find((b) => b.id === blockMenu.blockId);
        if (rootEl && rowEl && blk) {
          const rootRect = rootEl.getBoundingClientRect();
          const rowRect = rowEl.getBoundingClientRect();
          const top = Math.round(rowRect.top - rootRect.top + getHandleTopOffset(blk.blockType));
          const left = Math.round(rowRect.left - rootRect.left);
          return { blockId: blk.id, blockType: blk.blockType, top, left };
        }
      }
      return hoveredHandle;
    }, [blockMenu, hoveredHandle, blocksSnapshot]);

    const openMenuForBlockHandle = useCallback(
      (blockId: string, anchorEl: HTMLElement, opts?: { shiftKey?: boolean; ctrlKey?: boolean }) => {
        setPopover(null);
        setToolbarSnap(null);
        setTurnIntoOpen(false);
        setLinkEditState(null);
        setCollapsedLinkPill(null);

        const activeEl = document.activeElement;
        if (activeEl instanceof HTMLElement && activeEl.isContentEditable) {
          activeEl.blur();
        }

        const currentSelected = selectedIdsRef.current;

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

        if (opts?.ctrlKey) {
          const nextSel = new Set(currentSelected);
          if (nextSel.has(blockId)) nextSel.delete(blockId);
          else nextSel.add(blockId);
          lastSelectionAnchorIdRef.current = blockId;
          setSelectedIds(nextSel);
          setBlockMenu(null);
          return;
        }

        if (blockMenuRef.current?.blockId === blockId) {
          setBlockMenu(null);
          return;
        }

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

    const handleGripPointerDown = useCallback(
      (blockId: string, e: React.PointerEvent<HTMLButtonElement>) => {
        if (e.button !== 0) return;
        e.preventDefault();
        e.stopPropagation();

        dragCleanupRef.current?.();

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
          const mountEl = pmMountRef.current;
          if (!mountEl) return;
          const rows = mountEl.querySelectorAll<HTMLElement>(".pm-editor-content > .block-row[data-block-id]");
          const rects: BlockRectEntry[] = [];
          for (let i = 0; i < rows.length; i++) {
            const id = rows[i].getAttribute("data-block-id");
            if (!id) continue;
            const r = rows[i].getBoundingClientRect();
            rects.push({ id, top: r.top, bottom: r.bottom, left: r.left, right: r.right });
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
            if (Math.hypot(me.clientX - startX, me.clientY - startY) < 4) return;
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
              const rawText = blk ? stripInlineFormattingToPlainText(blk.content).trim() : "";
              previewLabel =
                rawText.length > 48
                  ? `${rawText.slice(0, 48)}…`
                  : rawText || translate(langRef.current, "editor.drag.emptyBlock");
            }

            isPointerSelectingRef.current = false;
            setToolbarSnap(null);
            setPopover(null);
            setBlockMenu(null);
            const activeEl = document.activeElement;
            if (activeEl instanceof HTMLElement && activeEl.isContentEditable) {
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
              runImmediateStructuralAction((v) => {
                reorderBlocksInView(v, finalDrag.draggingIds, finalDrag.insertIndex);
              });
            }
            return;
          }

          openMenuForBlockHandle(blockId, anchorEl, {
            shiftKey: ue.shiftKey || shiftKey,
            ctrlKey: ue.ctrlKey || ue.metaKey || ctrlKey,
          });
        };

        const onCancel = () => cancelDrag();

        dragCleanupRef.current = cleanup;
        window.addEventListener("pointermove", onPointerMove, true);
        window.addEventListener("pointerup", onPointerUp, true);
        window.addEventListener("pointercancel", onCancel, true);
        window.addEventListener("blur", onCancel);
        window.addEventListener("keydown", onKeyDown, true);
      },
      [openMenuForBlockHandle, runImmediateStructuralAction],
    );

    // Keyboard shortcuts when blocks are selected outside text editing
    useEffect(() => {
      if (selectedIds.size === 0 && !blockMenu) return;
      const onKeyDown = (e: KeyboardEvent) => {
        if (e.isComposing || e.keyCode === 229) return;
        if (dragStateRef.current) return;
        if (document.querySelector(".modal-backdrop")) return;

        const active = document.activeElement;
        const isEditingField =
          active instanceof HTMLInputElement ||
          active instanceof HTMLTextAreaElement ||
          active instanceof HTMLSelectElement ||
          (active instanceof HTMLElement && active.isContentEditable);

        if (e.key === "Escape") {
          e.preventDefault();
          if (blockMenuRef.current) setBlockMenu(null);
          else setSelectedIds(new Set());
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
        } else if (ctrl && !e.altKey && k === "z" && !e.shiftKey) {
          e.preventDefault();
          handleUndo();
        } else if (ctrl && !e.altKey && ((k === "z" && e.shiftKey) || k === "y")) {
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

    const handleTailClick = useCallback(() => {
      const view = viewRef.current;
      if (!view) return;
      const entries = listTopLevelBlocks(view.state.doc);
      const last = entries[entries.length - 1];
      if (last && last.blockType === "paragraph") {
        focusBlockById(view, last.id, "end");
        return;
      }
      runImmediateStructuralAction((v) => {
        const newId = makeBlockId();
        const newPara = gapacitiesSchema.nodes.paragraph.create({ id: newId, width: "standard" });
        const tr = v.state.tr.insert(v.state.doc.content.size, newPara);
        tr.setSelection(TextSelection.create(tr.doc, tr.doc.content.size - 1));
        v.dispatch(tr.scrollIntoView());
        v.focus();
      });
    }, [runImmediateStructuralAction]);

    const applyToolbarMark = useCallback((markName: Exclude<InlineMarkName, "link">) => {
      const view = viewRef.current;
      if (!view) return;
      nextImmediateSaveRef.current = true;
      try {
        createToggleMarkCommand(markName)(view.state, view.dispatch);
      } finally {
        nextImmediateSaveRef.current = false;
      }
      view.focus();
    }, []);

    // ---------- Derived Block Menu / Selection Flags ----------
    const showInlineIcons = editorPrefs?.showInlineTypeIcons ?? true;
    const selectedBlocksList =
      selectedIds.size > 0 ? blocksSnapshot.filter((b) => selectedIds.has(b.id)) : [];
    const activeMenuPrimaryBlock = blockMenu
      ? blocksSnapshot.find((b) => b.id === blockMenu.blockId) ?? null
      : null;
    const menuTargetIds: Set<string> = blockMenu
      ? selectedIds.size > 1 && selectedIds.has(blockMenu.blockId)
        ? selectedIds
        : new Set([blockMenu.blockId])
      : selectedIds;
    const menuTargetBlocks =
      menuTargetIds.size > 0 ? blocksSnapshot.filter((b) => menuTargetIds.has(b.id)) : [];

    const computeMoveAndIndentFlags = (ids: ReadonlySet<string>) => {
      let firstIdx = -1;
      let lastIdx = -1;
      let canIndent = false;
      let canOutdent = false;
      for (let i = 0; i < blocksSnapshot.length; i++) {
        const b = blocksSnapshot[i];
        if (!ids.has(b.id)) continue;
        if (firstIdx === -1) firstIdx = i;
        lastIdx = i;
        const ind = normalizeIndent(b.props.indent);
        if (ind < 4) canIndent = true;
        if (ind > 0) canOutdent = true;
      }
      return {
        canMoveUp: firstIdx > 0,
        canMoveDown: lastIdx >= 0 && lastIdx < blocksSnapshot.length - 1,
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

    // Popover viewport-clamped position
    const popoverStyle = useMemo<React.CSSProperties | undefined>(() => {
      if (!popover || typeof window === "undefined") return undefined;
      const popWidth = 296;
      const maxHeight = 320;
      const left = Math.max(12, Math.min(window.innerWidth - popWidth - 12, popover.coords.left));
      const spaceBelow = window.innerHeight - popover.coords.bottom - 12;
      if (spaceBelow >= 190 || spaceBelow >= popover.coords.top) {
        return {
          position: "fixed",
          left: Math.round(left),
          top: Math.round(popover.coords.bottom + 6),
          maxHeight: Math.min(maxHeight, Math.max(160, spaceBelow)),
        };
      }
      return {
        position: "fixed",
        left: Math.round(left),
        bottom: Math.round(window.innerHeight - popover.coords.top + 6),
        maxHeight: Math.min(maxHeight, Math.max(160, popover.coords.top - 14)),
      };
    }, [popover]);

    const currentTurnIntoDef =
      TURN_INTO_TOOLBAR_TYPES.find((item) => item.type === toolbarSnap?.blockType) ??
      TURN_INTO_TOOLBAR_TYPES[0];

    const canTurnIntoSelection = Boolean(
      toolbarSnap && !NON_TEXT_BLOCK_TYPES.has(toolbarSnap.blockType),
    );

    // ---------- Render React Portals for Image, ObjectRef, and Mention NodeViews ----------
    const portalElements: React.ReactNode[] = [];
    portals.forEach((entry) => {
      if (!entry.container.isConnected) return;
      if (entry.kind === "mention") {
        portalElements.push(
          createPortal(
            <InlineMentionChip
              key={`${entry.key}_${mentionCacheTick}`}
              objectId={String(entry.node.attrs.objectId || "")}
              label={String(entry.node.attrs.label || "")}
              showInlineTypeIcons={showInlineIcons}
              onOpenObject={onOpenObject}
            />,
            entry.container,
            entry.key,
          ),
        );
      } else if (entry.kind === "image") {
        const mediaId = String(entry.node.attrs.mediaId || "");
        const effectiveAssetOwnerKind = assetOwnerKind ?? ownerKind;
        const effectiveAssetOwnerId = assetOwnerId ?? objectId;
        portalElements.push(
          createPortal(
            <ScopedImageBlock
              key={entry.key}
              spaceId={spaceId}
              ownerKind={effectiveAssetOwnerKind}
              objectId={effectiveAssetOwnerId}
              mediaId={mediaId}
              summary={localAssetMap[mediaId] ?? null}
              caption={String(entry.node.attrs.caption || "")}
              refObjectId={String(entry.node.attrs.refObjectId || "")}
              refObjectTitle={String(entry.node.attrs.refObjectTitle || "")}
              onCaptionChange={(cap) => {
                const view = viewRef.current;
                const pos = entry.getPos();
                if (!view || pos === undefined) return;
                const cur = view.state.doc.nodeAt(pos);
                if (!cur || cur.type.name !== "image") return;
                view.dispatch(view.state.tr.setNodeMarkup(pos, undefined, { ...cur.attrs, caption: cap }));
              }}
              onOpenObject={onOpenObject}
              onBootstrapRefresh={onBootstrapRefresh}
              onToast={onToast}
            />,
            entry.container,
            entry.key,
          ),
        );
      } else if (entry.kind === "attachment") {
        const assetId = String(entry.node.attrs.assetId || "");
        const effectiveAssetOwnerKind = assetOwnerKind ?? ownerKind;
        const effectiveAssetOwnerId = assetOwnerId ?? objectId;
        portalElements.push(
          createPortal(
            <FileAttachmentCard
              key={entry.key}
              spaceId={spaceId}
              ownerKind={effectiveAssetOwnerKind}
              ownerId={effectiveAssetOwnerId}
              assetId={assetId}
              summary={localAssetMap[assetId] ?? null}
              caption={String(entry.node.attrs.caption || "")}
              refObjectId={String(entry.node.attrs.refObjectId || "")}
              refObjectTitle={String(entry.node.attrs.refObjectTitle || "")}
              onCaptionChange={(cap) => {
                const view = viewRef.current;
                const pos = entry.getPos();
                if (!view || pos === undefined) return;
                const cur = view.state.doc.nodeAt(pos);
                if (!cur || cur.type.name !== "attachment") return;
                view.dispatch(
                  view.state.tr.setNodeMarkup(pos, undefined, { ...cur.attrs, caption: cap }),
                );
              }}
              onSummaryUpdated={(updated) => {
                setLocalAssetMap((prev) => ({ ...prev, [updated.id]: updated }));
              }}
              onOpenObject={onOpenObject}
              onBootstrapRefresh={onBootstrapRefresh}
              onToast={onToast}
            />,
            entry.container,
            entry.key,
          ),
        );
      } else if (entry.kind === "table") {
        portalElements.push(
          createPortal(
            <TablePortalBridge
              key={entry.key}
              node={entry.node}
              getPos={entry.getPos}
              tags={tags}
              readOnly={readOnly}
              onOpenObject={onOpenObject}
              onCommitTable={handleCommitTable}
              registerFlusher={registerTableFlusher}
            />,
            entry.container,
            entry.key,
          ),
        );
      } else if (entry.kind === "object_ref") {
        portalElements.push(
          createPortal(
            <EmbeddedObjectCard
              key={entry.key}
              refObjectId={String(entry.node.attrs.refObjectId || "")}
              display={normalizeEmbedDisplay(entry.node.attrs.display)}
              onChangeDisplay={(d) => {
                runImmediateStructuralAction((v) => {
                  const pos = entry.getPos();
                  if (pos === undefined) return;
                  const cur = v.state.doc.nodeAt(pos);
                  if (!cur || cur.type.name !== "object_ref") return;
                  v.dispatch(v.state.tr.setNodeMarkup(pos, undefined, { ...cur.attrs, display: d }));
                });
              }}
              onOpen={onOpenObject}
            />,
            entry.container,
            entry.key,
          ),
        );
      }
    });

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
          if (!dragStateRef.current) {
            resolveHoveredHandleForY(e.clientY);
          }
        }}
        onMouseLeave={() => {
          if (!blockMenuRef.current && !dragStateRef.current) {
            setHoveredHandle(null);
          }
        }}
        onClick={(e) => {
          if ((e.ctrlKey || e.metaKey) && e.shiftKey) {
            const row = (e.target as HTMLElement | null)?.closest<HTMLElement>(".block-row[data-block-id]");
            const blockId = row?.getAttribute("data-block-id");
            if (blockId) {
              e.preventDefault();
              setBlockMenu(null);
              lastSelectionAnchorIdRef.current = blockId;
              setSelectedIds((prev) => {
                const next = new Set(prev);
                if (next.has(blockId)) next.delete(blockId);
                else next.add(blockId);
                return next;
              });
            }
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
            const targetId =
              focusedBlockIdRef.current || latestBlocksRef.current[latestBlocksRef.current.length - 1]?.id;
            if (targetId) void insertImageFile(targetId, file);
          }
        }}
      >
        {/* Unified Floating Left Gutter Handles (+ insert above/below, 6-dot drag/options) */}
        {activeHandleState && !dragState && (
          <div
            className={`block-controls block-controls-floating ${
              blockMenu?.blockId === activeHandleState.blockId ? "visible-pinned" : ""
            }`}
            style={{ top: activeHandleState.top, left: activeHandleState.left }}
          >
            <button
              type="button"
              className="block-handle-btn block-handle-plus"
              aria-label={t("editor.addBlockBelow")}
              onMouseDown={(e) => {
                e.preventDefault();
                e.stopPropagation();
              }}
              onClick={(e) => {
                e.stopPropagation();
                insertAdjacentBlock(activeHandleState.blockId, e.shiftKey ? "above" : "below");
              }}
            >
              <CapacitiesPlusIcon size={15} />
            </button>
            <button
              ref={gripBtnRef}
              type="button"
              className={`block-handle-btn block-handle-grip ${
                blockMenu?.blockId === activeHandleState.blockId ? "active" : ""
              }`}
              aria-label={t("editor.dragOrMenu")}
              aria-haspopup="menu"
              aria-expanded={blockMenu?.blockId === activeHandleState.blockId}
              onPointerDown={(e) => handleGripPointerDown(activeHandleState.blockId, e)}
              onClick={(e) => e.stopPropagation()}
              onKeyDown={(e) => {
                if (e.key === "Enter" || e.key === " ") {
                  e.preventDefault();
                  e.stopPropagation();
                  openMenuForBlockHandle(activeHandleState.blockId, e.currentTarget);
                }
              }}
            >
              <CapacitiesSixDotsIcon size={15} />
            </button>
          </div>
        )}

        {/* Unified ProseMirror WYSIWYG Document Surface */}
        <div ref={pmMountRef} className="pm-editor-host" />

        {/* React Portals mounted into ProseMirror Image, ObjectRef, and Mention NodeViews */}
        {portalElements}

        {/* Capacities Smart URL Paste Action Bar */}
        {urlPastePrompt && (
          <div className="paste-url-bar" style={{ marginTop: 8 }}>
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

        {/* Capacities Floating WYSIWYG Selection Formatting Toolbar */}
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
                if ((e.target as HTMLElement).tagName !== "INPUT") {
                  e.preventDefault();
                }
              }}
            >
              {linkEditState ? (
                <div className="selection-toolbar-link-editor">
                  <Link2 size={13} style={{ color: "var(--text-muted)", flexShrink: 0 }} />
                  <input
                    ref={linkInputRef}
                    type="text"
                    className="selection-toolbar-link-input"
                    value={linkEditState.url}
                    placeholder={t("editor.link.placeholder")}
                    onChange={(e) => setLinkEditState({ ...linkEditState, url: e.target.value })}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") {
                        e.preventDefault();
                        commitLinkEditor();
                      } else if (e.key === "Escape") {
                        e.preventDefault();
                        setLinkEditState(null);
                        viewRef.current?.focus();
                      }
                    }}
                  />
                  <button
                    type="button"
                    className="selection-toolbar-btn active"
                    title={t("editor.link.apply")}
                    onMouseDown={(e) => {
                      e.preventDefault();
                      commitLinkEditor();
                    }}
                  >
                    <Check size={13} />
                  </button>
                  {toolbarSnap?.formats.link && (
                    <button
                      type="button"
                      className="selection-toolbar-btn"
                      title={t("editor.link.remove")}
                      onMouseDown={(e) => {
                        e.preventDefault();
                        runImmediateStructuralAction((v) => {
                          v.dispatch(
                            v.state.tr.setSelection(
                              TextSelection.create(
                                v.state.doc,
                                Math.min(linkEditState.from, v.state.doc.content.size),
                                Math.min(linkEditState.to, v.state.doc.content.size),
                              ),
                            ),
                          );
                          removeLink(v);
                        });
                        setLinkEditState(null);
                        viewRef.current?.focus();
                      }}
                    >
                      <Unlink size={13} />
                    </button>
                  )}
                </div>
              ) : (
                <>
                  {canTurnIntoSelection && toolbarSnap && (
                    <>
                      <div className="selection-toolbar-turninto-wrap">
                        <button
                          type="button"
                          className={`selection-toolbar-turninto-btn ${turnIntoOpen ? "active" : ""}`}
                          title={t("editor.format.turnInto")}
                          onMouseDown={(e) => {
                            e.preventDefault();
                            setTurnIntoOpen((o) => !o);
                          }}
                        >
                          {currentTurnIntoDef.icon}
                          <span>{t(currentTurnIntoDef.labelKey)}</span>
                          <ChevronDown size={11} />
                        </button>
                        {turnIntoOpen && (
                          <div className="selection-toolbar-turninto-menu">
                            {TURN_INTO_TOOLBAR_TYPES.map((opt) => (
                              <button
                                key={opt.type}
                                type="button"
                                className={`selection-toolbar-turninto-item ${
                                  toolbarSnap.blockType === opt.type ? "active" : ""
                                }`}
                                onMouseDown={(e) => {
                                  e.preventDefault();
                                  setTurnIntoOpen(false);
                                  const v = viewRef.current;
                                  if (!v) return;
                                  // Collect all blocks touched by selection
                                  const ids = new Set<string>();
                                  const entries = listTopLevelBlocks(v.state.doc);
                                  for (const entry of entries) {
                                    if (entry.endPos > toolbarSnap.from && entry.pos < toolbarSnap.to) {
                                      ids.add(entry.id);
                                    }
                                  }
                                  if (ids.size === 0) ids.add(toolbarSnap.blockId);
                                  applyTurnBlocksInto(ids, opt.type);
                                }}
                              >
                                {opt.icon}
                                <span>{t(opt.labelKey)}</span>
                              </button>
                            ))}
                          </div>
                        )}
                      </div>
                      <div className="selection-toolbar-divider" aria-hidden="true" />
                    </>
                  )}

                  <div className="selection-toolbar-group">
                    <button
                      type="button"
                      className={`selection-toolbar-btn ${toolbarSnap?.formats.bold ? "active" : ""}`}
                      aria-pressed={Boolean(toolbarSnap?.formats.bold)}
                      title={t("editor.format.bold")}
                      onMouseDown={(e) => {
                        e.preventDefault();
                        applyToolbarMark("bold");
                      }}
                    >
                      <Bold size={14} />
                    </button>
                    <button
                      type="button"
                      className={`selection-toolbar-btn ${toolbarSnap?.formats.italic ? "active" : ""}`}
                      aria-pressed={Boolean(toolbarSnap?.formats.italic)}
                      title={t("editor.format.italic")}
                      onMouseDown={(e) => {
                        e.preventDefault();
                        applyToolbarMark("italic");
                      }}
                    >
                      <Italic size={14} />
                    </button>
                    <button
                      type="button"
                      className={`selection-toolbar-btn ${toolbarSnap?.formats.underline ? "active" : ""}`}
                      aria-pressed={Boolean(toolbarSnap?.formats.underline)}
                      title={t("editor.format.underline")}
                      onMouseDown={(e) => {
                        e.preventDefault();
                        applyToolbarMark("underline");
                      }}
                    >
                      <Underline size={14} />
                    </button>
                    <button
                      type="button"
                      className={`selection-toolbar-btn ${toolbarSnap?.formats.strike ? "active" : ""}`}
                      aria-pressed={Boolean(toolbarSnap?.formats.strike)}
                      title={t("editor.format.strike")}
                      onMouseDown={(e) => {
                        e.preventDefault();
                        applyToolbarMark("strike");
                      }}
                    >
                      <Strikethrough size={14} />
                    </button>
                  </div>

                  <div className="selection-toolbar-divider" aria-hidden="true" />

                  <div className="selection-toolbar-group">
                    <button
                      type="button"
                      className={`selection-toolbar-btn ${toolbarSnap?.formats.code ? "active" : ""}`}
                      aria-pressed={Boolean(toolbarSnap?.formats.code)}
                      title={t("editor.format.code")}
                      onMouseDown={(e) => {
                        e.preventDefault();
                        applyToolbarMark("code");
                      }}
                    >
                      <Code size={14} />
                    </button>
                    <button
                      type="button"
                      className={`selection-toolbar-btn ${toolbarSnap?.formats.highlight ? "active" : ""}`}
                      aria-pressed={Boolean(toolbarSnap?.formats.highlight)}
                      title={t("editor.format.highlight")}
                      onMouseDown={(e) => {
                        e.preventDefault();
                        applyToolbarMark("highlight");
                      }}
                    >
                      <Highlighter size={14} />
                    </button>
                    <button
                      type="button"
                      className={`selection-toolbar-btn ${toolbarSnap?.formats.link ? "active" : ""}`}
                      aria-pressed={Boolean(toolbarSnap?.formats.link)}
                      title={t("editor.format.link")}
                      onMouseDown={(e) => {
                        e.preventDefault();
                        openLinkEditor();
                      }}
                    >
                      <Link2 size={14} />
                    </button>
                  </div>
                </>
              )}
            </div>,
            document.body,
          )}

        {/* Collapsed-Caret Link Action Pill (Open / Edit / Unlink) */}
        {collapsedLinkPill &&
          !showSelectionToolbar &&
          !popover &&
          typeof document !== "undefined" &&
          createPortal(
            <div
              className="pm-link-pill"
              style={{
                left: Math.max(12, Math.min(window.innerWidth - 260, Math.round(collapsedLinkPill.rect.left))),
                top: Math.round(collapsedLinkPill.rect.bottom + 6),
              }}
              onMouseDown={(e) => e.preventDefault()}
            >
              <a
                className="pm-link-pill-url"
                title={collapsedLinkPill.href}
                onClick={(e) => {
                  e.preventDefault();
                  api.openExternalUrl(collapsedLinkPill.href).catch(() => {});
                }}
              >
                <ExternalLink size={12} />
                <span>{extractHostname(collapsedLinkPill.href) || collapsedLinkPill.href}</span>
              </a>
              <div className="selection-toolbar-divider" aria-hidden="true" />
              <button
                type="button"
                className="pm-link-pill-btn"
                title={t("editor.format.link")}
                onClick={() => openLinkEditor()}
              >
                <Link2 size={12} />
              </button>
              <button
                type="button"
                className="pm-link-pill-btn"
                title={t("editor.link.remove")}
                onClick={() => {
                  runImmediateStructuralAction((v) => {
                    removeLink(v);
                  });
                  setCollapsedLinkPill(null);
                  viewRef.current?.focus();
                }}
              >
                <Unlink size={12} />
              </button>
            </div>,
            document.body,
          )}

        {/* Caret-Anchored Floating Popovers (/, @, [[, #, +) */}
        {popover &&
          popoverStyle &&
          typeof document !== "undefined" &&
          createPortal(
            <div
              className="floating-popover pm-floating-popover"
              style={popoverStyle}
              onMouseDown={(e) => e.preventDefault()}
            >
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
                            void applySlashAction(popover, opt.type);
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

                  {filteredSlashTemplateVars.length > 0 && (
                    <>
                      {filteredSlash.length > 0 && <div className="popover-sep" />}
                      <div className="popover-heading">{t("editor.popover.insertVariable")}</div>
                      {filteredSlashTemplateVars.map((vPreset, vi) => {
                        const flatIdx = filteredSlash.length + vi;
                        const preview = resolveTemplateVariables(vPreset.token, lang);
                        return (
                          <button
                            key={vPreset.token}
                            className={`popover-item ${popover.index === flatIdx ? "active" : ""}`}
                            onMouseDown={(e) => {
                              e.preventDefault();
                              applyTemplateVariablePick(popover, vPreset.token);
                            }}
                          >
                            <Sparkles size={13} style={{ color: "var(--accent)", flexShrink: 0 }} />
                            <div style={{ flex: 1, minWidth: 0 }}>
                              <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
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
                              </div>
                              <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                                {lang === "ja" ? vPreset.labelJa : vPreset.labelEn} · {preview}
                              </div>
                            </div>
                          </button>
                        );
                      })}
                    </>
                  )}

                  {filteredSlashTemplates.length > 0 && (
                    <>
                      {(filteredSlash.length > 0 || filteredSlashTemplateVars.length > 0) && (
                        <div className="popover-sep" />
                      )}
                      <div className="popover-heading">{t("editor.popover.insertTemplate")}</div>
                      {filteredSlashTemplates.map((tpl, ti) => {
                        const flatIdx =
                          filteredSlash.length + filteredSlashTemplateVars.length + ti;
                        const ot = objectTypes.find((x) => x.id === tpl.typeId);
                        const badgeColor = tpl.coverColor || ot?.color || "#6366F1";
                        return (
                          <button
                            key={tpl.id}
                            className={`popover-item ${popover.index === flatIdx ? "active" : ""}`}
                            onMouseDown={(e) => {
                              e.preventDefault();
                              void applySlashInsertTemplate(popover, tpl);
                            }}
                          >
                            <span className="type-icon-pill" style={getTypeBadgeStyle(badgeColor)}>
                              <StudioIcon name={tpl.icon || ot?.icon || "sparkles"} size={12} color={badgeColor} />
                            </span>
                            <div style={{ flex: 1, minWidth: 0 }}>
                              <div style={{ fontWeight: 500 }}>{tpl.name}</div>
                              <div
                                style={{
                                  fontSize: 11,
                                  color: "var(--text-muted)",
                                  overflow: "hidden",
                                  textOverflow: "ellipsis",
                                  whiteSpace: "nowrap",
                                }}
                              >
                                {tpl.description ||
                                  t("editor.popover.insertTemplateDesc", {
                                    type: ot ? typeName(ot) : "",
                                  })}
                              </div>
                            </div>
                          </button>
                        );
                      })}
                    </>
                  )}

                  {filteredSlashTypes.length > 0 && (
                    <>
                      {(filteredSlash.length > 0 ||
                        filteredSlashTemplateVars.length > 0 ||
                        filteredSlashTemplates.length > 0) && <div className="popover-sep" />}
                      <div className="popover-heading">{t("editor.popover.createObject")}</div>
                      {filteredSlashTypes.map((ot, oi) => {
                        const flatIdx =
                          filteredSlash.length +
                          filteredSlashTemplateVars.length +
                          filteredSlashTemplates.length +
                          oi;
                        return (
                          <button
                            key={ot.id}
                            className={`popover-item ${popover.index === flatIdx ? "active" : ""}`}
                            onMouseDown={(e) => {
                              e.preventDefault();
                              void applyQuickCreate(popover, ot);
                            }}
                          >
                            <span className="type-icon-pill" style={getTypeBadgeStyle(ot.color)}>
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

                  {filteredSlash.length === 0 &&
                    filteredSlashTemplateVars.length === 0 &&
                    filteredSlashTemplates.length === 0 &&
                    filteredSlashTypes.length === 0 && (
                      <div style={{ padding: 10, fontSize: 12.5, color: "var(--text-muted)" }}>
                        {t("editor.popover.noMatchingCmd")}
                      </div>
                    )}
                </>
              )}

              {popover.kind === "template_var" && (
                <>
                  <div className="popover-heading">{t("editor.popover.insertVariable")}</div>
                  {filteredTemplateVars.length === 0 ? (
                    <div style={{ padding: 10, fontSize: 12.5, color: "var(--text-muted)" }}>
                      {t("editor.popover.noMatchingVar")}
                    </div>
                  ) : (
                    filteredTemplateVars.map((vPreset, vi) => {
                      const preview = resolveTemplateVariables(vPreset.token, lang);
                      return (
                        <button
                          key={vPreset.token}
                          className={`popover-item ${popover.index === vi ? "active" : ""}`}
                          onMouseDown={(e) => {
                            e.preventDefault();
                            applyTemplateVariablePick(popover, vPreset.token);
                          }}
                        >
                          <Sparkles size={13} style={{ color: "var(--accent)", flexShrink: 0 }} />
                          <div style={{ flex: 1, minWidth: 0 }}>
                            <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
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
                                  flexShrink: 0,
                                }}
                              >
                                {preview}
                              </span>
                            </div>
                            <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                              {lang === "ja" ? vPreset.labelJa : vPreset.labelEn}
                            </div>
                          </div>
                        </button>
                      );
                    })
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
                        applyMentionPick(popover, hit);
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
                              void applyInlineCreateFromMention(popover, ot);
                            }}
                          >
                            <span className="type-icon-pill" style={getTypeBadgeStyle(ot.color)}>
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
                        void applyInlineTagPick(popover, tg, tg.name);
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
                        className={`popover-item ${popover.index === filteredInlineTags.length ? "active" : ""}`}
                        onMouseDown={(e) => {
                          e.preventDefault();
                          void applyInlineTagPick(popover, null, popover.query);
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

              {popover.kind === "file_reuse" && (
                <>
                  <div className="popover-heading">{t("editor.popover.reuseFileHeading")}</div>
                  <div className="popover-search-box" onMouseDown={(e) => e.stopPropagation()}>
                    <Search size={12} style={{ color: "var(--text-muted)" }} />
                    <input
                      autoFocus
                      value={popover.query}
                      placeholder={t("file.card.renamePlaceholder")}
                      onChange={(e) =>
                        setPopover((cur) =>
                          cur && cur.kind === "file_reuse"
                            ? { ...cur, query: e.target.value, index: 0 }
                            : cur,
                        )
                      }
                      onKeyDown={(e) => {
                        if (e.key === "ArrowDown" && reusableFiles.length > 0) {
                          e.preventDefault();
                          setPopover((cur) =>
                            cur && cur.kind === "file_reuse"
                              ? { ...cur, index: (cur.index + 1) % reusableFiles.length }
                              : cur,
                          );
                        } else if (e.key === "ArrowUp" && reusableFiles.length > 0) {
                          e.preventDefault();
                          setPopover((cur) =>
                            cur && cur.kind === "file_reuse"
                              ? {
                                  ...cur,
                                  index: (cur.index - 1 + reusableFiles.length) % reusableFiles.length,
                                }
                              : cur,
                          );
                        } else if (e.key === "Enter" && reusableFiles[popover.index]) {
                          e.preventDefault();
                          const picked = reusableFiles[popover.index];
                          setPopover(null);
                          insertAssetsAsBlocks([picked], { replaceBlockId: popover.blockId });
                        } else if (e.key === "Escape") {
                          e.preventDefault();
                          setPopover(null);
                          viewRef.current?.focus();
                        }
                      }}
                    />
                  </div>
                  {reusableFiles.length === 0 ? (
                    <div style={{ padding: 10, fontSize: 12.5, color: "var(--text-muted)" }}>
                      {t("editor.popover.noReusableFiles")}
                    </div>
                  ) : (
                    reusableFiles.map((item, idx) => (
                      <button
                        key={item.id}
                        className={`popover-item ${popover.index === idx ? "active" : ""}`}
                        onMouseDown={(e) => {
                          e.preventDefault();
                          setPopover(null);
                          insertAssetsAsBlocks([item], { replaceBlockId: popover.blockId });
                        }}
                      >
                        <Paperclip size={13.5} style={{ color: "var(--text-muted)", flexShrink: 0 }} />
                        <div style={{ flex: 1, minWidth: 0 }}>
                          <div
                            style={{
                              fontWeight: 500,
                              overflow: "hidden",
                              textOverflow: "ellipsis",
                              whiteSpace: "nowrap",
                            }}
                          >
                            {item.displayName}
                          </div>
                          <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                            {(item.originalExt || "file").toUpperCase()} · {formatFileBytes(item.sizeBytes)}
                          </div>
                        </div>
                      </button>
                    ))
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
                        void applyQuickCreate(popover, ot);
                      }}
                    >
                      <span className="type-icon-pill" style={getTypeBadgeStyle(ot.color)}>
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

              <div className="popover-footer">
                <span>{t("common.popoverNav")}</span>
                <span>{t("common.popoverEsc")}</span>
                <span>{t("common.popoverSelect")}</span>
              </div>
            </div>,
            document.body,
          )}

        {/* Authentic Capacities Block Context Menu */}
        {blockMenu && activeMenuPrimaryBlock && menuTargetBlocks.length > 0 && (
          <BlockContextMenu
            anchorEl={gripBtnRef.current ?? blockMenu.anchorEl}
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

        {/* Native OS File Drag Horizontal Insertion Line */}
        {externalDropBar &&
          typeof document !== "undefined" &&
          createPortal(
            <div
              className="editor-file-drop-indicator"
              aria-hidden="true"
              style={{
                left: externalDropBar.left,
                top: externalDropBar.top,
                width: externalDropBar.width,
              }}
            />,
            document.body,
          )}

        {/* Click anywhere below blocks to continue typing effortlessly */}
        <div className="editor-tail-catcher" onClick={handleTailClick} />
      </div>
    );
  },
);
BlockEditor.displayName = "BlockEditor";
