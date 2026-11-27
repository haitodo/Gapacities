import React, { useCallback, useEffect, useMemo, useState } from "react";
import { createPortal } from "react-dom";
import {
  AlertTriangle,
  Archive,
  Check,
  Code2,
  Copy,
  Download,
  Eye,
  EyeOff,
  File as FileIcon,
  FileSpreadsheet,
  FileText,
  Film,
  Image as ImageIcon,
  Link2,
  Loader2,
  Lock,
  Maximize2,
  Music,
  Paperclip,
  Pencil,
  ShieldAlert,
  Sparkles,
  WrapText,
  X,
} from "lucide-react";
import { api, extractErrorMessage } from "../api/client";
import { useI18n } from "../i18n";
import type {
  AssetOwnerScope,
  CachedMediaAsset,
  FileAssetSummary,
  ObjectDetail,
  TextPreviewPayload,
} from "../types/models";
import {
  getCachedImageAsset,
  getCachedScopedImage,
  loadImageAssetCached,
  loadScopedImageCached,
} from "../utils/mediaCache";

export function formatFileBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

function pickFileKindIcon(ext: string, previewKind: string): React.ReactNode {
  const e = ext.toLowerCase();
  if (previewKind === "image") return <ImageIcon size={16} />;
  if (previewKind === "text") {
    if (["rs", "ts", "tsx", "js", "jsx", "py", "sql", "json", "toml", "yaml", "yml", "sh", "ps1"].includes(e)) {
      return <Code2 size={16} />;
    }
    return <FileText size={16} />;
  }
  if (["zip", "7z", "rar", "tar", "gz", "tgz", "xz", "zst"].includes(e)) return <Archive size={16} />;
  if (["csv", "tsv", "xls", "xlsx", "ods"].includes(e)) return <FileSpreadsheet size={16} />;
  if (["mp4", "mkv", "webm", "mov", "avi"].includes(e)) return <Film size={16} />;
  if (["mp3", "wav", "flac", "ogg", "m4a"].includes(e)) return <Music size={16} />;
  return <FileIcon size={16} />;
}

interface PendingConfirmModalState {
  confirmToken: string;
  reason: string;
}

const ImageLightboxModal: React.FC<{
  scope: AssetOwnerScope;
  displayName: string;
  initialAsset?: CachedMediaAsset | null;
  onSaveAs: () => void;
  onClose: () => void;
}> = ({ scope, displayName, initialAsset, onSaveAs, onClose }) => {
  const { t } = useI18n();
  const [fullAsset, setFullAsset] = useState<CachedMediaAsset | null>(
    () => getCachedScopedImage(scope, "view2048") ?? initialAsset ?? null,
  );

  useEffect(() => {
    let alive = true;
    loadScopedImageCached(scope, "view2048")
      .then((loaded) => {
        if (alive) setFullAsset(loaded);
      })
      .catch(() => {});
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => {
      alive = false;
      window.removeEventListener("keydown", onKey);
    };
  }, [scope, onClose]);

  if (typeof document === "undefined") return null;

  return createPortal(
    <div className="image-lightbox-backdrop" onClick={onClose}>
      <div className="image-lightbox-bar" onClick={(e) => e.stopPropagation()}>
        <div className="image-lightbox-title">
          <span>{displayName}</span>
          {fullAsset?.width && fullAsset?.height ? (
            <span className="image-lightbox-dims">
              {fullAsset.width} × {fullAsset.height}
            </span>
          ) : null}
          {fullAsset?.isAnimatedSource && (
            <span className="file-badge-pill subtle">{t("file.card.animatedStaticBadge")}</span>
          )}
        </div>
        <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
          <button type="button" className="btn btn-sm" onClick={onSaveAs}>
            <Download size={13} /> {t("file.card.saveAs")}
          </button>
          <button type="button" className="icon-btn" onClick={onClose} title={t("common.closeEsc")}>
            <X size={16} />
          </button>
        </div>
      </div>
      <div className="image-lightbox-stage" onClick={onClose}>
        {fullAsset ? (
          <img
            src={fullAsset.objectUrl}
            alt={displayName}
            className="image-lightbox-img"
            onClick={(e) => e.stopPropagation()}
          />
        ) : (
          <Loader2 size={24} className="spin" style={{ color: "#fff" }} />
        )}
      </div>
    </div>,
    document.body,
  );
};

export interface FileAttachmentCardProps {
  spaceId: string;
  ownerKind: "object" | "revision" | "template" | "picker";
  ownerId: string | null;
  assetId: string;
  summary?: FileAssetSummary | null;
  caption?: string;
  refObjectId?: string;
  refObjectTitle?: string;
  onCaptionChange?: (next: string) => void;
  isHero?: boolean;
  onSummaryUpdated?: (updated: FileAssetSummary) => void;
  onOpenObject?: (objectId: string, opts?: { newTab?: boolean; sidePanel?: boolean }) => void;
  onBootstrapRefresh?: () => void;
  onToast: (msg: string, kind?: "info" | "success" | "error") => void;
}

const INITIAL_VISIBLE_LINES = 200;

export const FileAttachmentCard: React.FC<FileAttachmentCardProps> = React.memo(({
  spaceId,
  ownerKind,
  ownerId,
  assetId,
  summary,
  caption,
  refObjectId,
  refObjectTitle,
  onCaptionChange,
  isHero = false,
  onSummaryUpdated,
  onOpenObject,
  onBootstrapRefresh,
  onToast,
}) => {
  const { lang, t } = useI18n();
  const [localSummary, setLocalSummary] = useState<FileAssetSummary | null>(summary ?? null);
  useEffect(() => {
    if (summary) setLocalSummary(summary);
  }, [summary]);

  const scope = useMemo<AssetOwnerScope>(
    () => ({ spaceId, ownerKind, ownerId, assetId }),
    [spaceId, ownerKind, ownerId, assetId],
  );

  const effectiveName = localSummary?.displayName || `${assetId.slice(0, 12)}…`;
  const extUpper = (localSummary?.originalExt || "").toUpperCase() || "FILE";
  const previewKind = localSummary?.previewKind || "card";
  const storeAvailable = localSummary ? localSummary.storeAvailable : true;

  // Image preview state
  const targetImageSize = isHero ? "view2048" : "thumb384";
  const [imgAsset, setImgAsset] = useState<CachedMediaAsset | null>(
    () => (previewKind === "image" ? getCachedScopedImage(scope, targetImageSize) ?? null : null),
  );
  const [imgError, setImgError] = useState<string | null>(null);
  const [lightboxOpen, setLightboxOpen] = useState(false);

  // Text preview state
  const [textOpen, setTextOpen] = useState<boolean>(Boolean(isHero && previewKind === "text"));
  const [textPayload, setTextPayload] = useState<TextPreviewPayload | null>(null);
  const [textLoading, setTextLoading] = useState(false);
  const [wrapLines, setWrapLines] = useState(true);
  const [showAllLines, setShowAllLines] = useState(false);
  const [copiedText, setCopiedText] = useState(false);

  // Rename state
  const [renaming, setRenaming] = useState(false);
  const [renameDraft, setRenameDraft] = useState("");
  const [busyAction, setBusyAction] = useState(false);

  // Export security confirmation modal
  const [pendingConfirm, setPendingConfirm] = useState<PendingConfirmModalState | null>(null);

  useEffect(() => {
    if (isHero && previewKind === "text") {
      setTextOpen(true);
    }
  }, [isHero, previewKind]);

  useEffect(() => {
    if (previewKind !== "image" || !storeAvailable) {
      setImgAsset(null);
      return;
    }
    const cached = getCachedScopedImage(scope, targetImageSize);
    if (cached) {
      setImgAsset(cached);
      setImgError(null);
      return;
    }
    let alive = true;
    setImgError(null);
    loadScopedImageCached(scope, targetImageSize)
      .then((loaded) => {
        if (alive) setImgAsset(loaded);
      })
      .catch((e) => {
        if (alive) setImgError(extractErrorMessage(e, lang));
      });
    return () => {
      alive = false;
    };
  }, [scope, previewKind, storeAvailable, targetImageSize, lang]);

  useEffect(() => {
    if (!textOpen || previewKind !== "text" || !storeAvailable || textPayload) return;
    let alive = true;
    setTextLoading(true);
    api
      .getTextFilePreview(scope)
      .then((res) => {
        if (alive) setTextPayload(res);
      })
      .catch((e) => {
        if (alive) {
          setTextPayload({
            assetId,
            displayName: effectiveName,
            originalExt: localSummary?.originalExt || "",
            sizeBytes: localSummary?.sizeBytes || 0,
            totalLines: 0,
            text: "",
            previewable: false,
            fallbackReason: extractErrorMessage(e, lang),
          });
        }
      })
      .finally(() => {
        if (alive) setTextLoading(false);
      });
    return () => {
      alive = false;
    };
  }, [textOpen, previewKind, storeAvailable, textPayload, scope, assetId, effectiveName, localSummary, lang]);

  const handleSaveAs = useCallback(
    async (allowWarned = false, confirmToken?: string | null) => {
      setBusyAction(true);
      try {
        const outcome = await api.exportFileAssetDialog(scope, allowWarned, confirmToken ?? null);
        if (outcome.status === "saved" && outcome.savedPath) {
          setPendingConfirm(null);
          onToast(t("file.toast.savedAs", { path: outcome.savedPath }), "success");
        } else if (outcome.status === "needs_confirm" && outcome.suggestedPath) {
          setPendingConfirm({
            confirmToken: outcome.suggestedPath,
            reason: outcome.confirmReason || "",
          });
        }
      } catch (e) {
        setPendingConfirm(null);
        onToast(extractErrorMessage(e, lang), "error");
      } finally {
        setBusyAction(false);
      }
    },
    [scope, onToast, t, lang],
  );

  const handleCommitRename = async (e?: React.FormEvent) => {
    e?.preventDefault();
    const trimmed = renameDraft.trim();
    if (!trimmed || trimmed === effectiveName) {
      setRenaming(false);
      return;
    }
    setBusyAction(true);
    try {
      const updated = await api.renameFileAsset(spaceId, assetId, trimmed);
      setLocalSummary(updated);
      onSummaryUpdated?.(updated);
      setRenaming(false);
      onToast(t("file.toast.renamed", { name: updated.displayName }), "success");
    } catch (err) {
      onToast(extractErrorMessage(err, lang), "error");
    } finally {
      setBusyAction(false);
    }
  };

  const handlePromoteToFileObject = async () => {
    setBusyAction(true);
    try {
      const created: ObjectDetail = await api.promoteAssetToFileObject(scope);
      onBootstrapRefresh?.();
      onToast(t("file.toast.promoted", { title: created.object.title }), "success");
      onOpenObject?.(created.object.id);
    } catch (err) {
      onToast(extractErrorMessage(err, lang), "error");
    } finally {
      setBusyAction(false);
    }
  };

  const visibleTextInfo = useMemo(() => {
    if (!textPayload || !textPayload.previewable) {
      return { content: "", truncated: false };
    }
    if (showAllLines || textPayload.totalLines <= INITIAL_VISIBLE_LINES) {
      return { content: textPayload.text, truncated: false };
    }
    const lines = textPayload.text.split("\n");
    if (lines.length <= INITIAL_VISIBLE_LINES) {
      return { content: textPayload.text, truncated: false };
    }
    return {
      content: lines.slice(0, INITIAL_VISIBLE_LINES).join("\n"),
      truncated: true,
    };
  }, [textPayload, showAllLines]);

  return (
    <div className={`file-attachment-card ${isHero ? "is-hero" : ""}`}>
      {/* Header Row */}
      <div className="file-attachment-header">
        <div className="file-attachment-icon">
          {pickFileKindIcon(localSummary?.originalExt || "", previewKind)}
        </div>

        <div className="file-attachment-meta">
          {renaming ? (
            <form onSubmit={handleCommitRename} className="file-rename-form">
              <input
                autoFocus
                type="text"
                className="form-input"
                style={{ height: 26, fontSize: 12.5, padding: "0 8px" }}
                value={renameDraft}
                placeholder={t("file.card.renamePlaceholder")}
                onChange={(e) => setRenameDraft(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Escape") {
                    e.preventDefault();
                    setRenaming(false);
                  }
                }}
              />
              <button type="submit" className="btn btn-sm btn-primary" disabled={busyAction}>
                <Check size={12} />
              </button>
              <button type="button" className="btn btn-sm btn-ghost" onClick={() => setRenaming(false)}>
                <X size={12} />
              </button>
            </form>
          ) : (
            <div className="file-attachment-title-row">
              <span className="file-attachment-name" title={effectiveName}>
                {effectiveName}
              </span>
              <span className="file-ext-badge">{extUpper}</span>
              {localSummary && (
                <span className="file-size-label">{formatFileBytes(localSummary.sizeBytes)}</span>
              )}
              {localSummary?.protection === 1 && (
                <span className="file-badge-pill confidential">
                  <Lock size={10.5} /> AES-GCM / XChaCha20
                </span>
              )}
              {localSummary?.isExecutable && (
                <span className="file-badge-pill warning">
                  <ShieldAlert size={11} /> {t("file.card.executableBadge")}
                </span>
              )}
              {imgAsset?.isAnimatedSource && (
                <span className="file-badge-pill subtle">{t("file.card.animatedStaticBadge")}</span>
              )}
            </div>
          )}

          {!storeAvailable ? (
            <div className="file-attachment-sub danger">
              <AlertTriangle size={12} /> {t("file.card.missingBlob")}
            </div>
          ) : previewKind === "card" ? (
            <div className="file-attachment-sub">
              {localSummary?.previewReason || t("file.card.noPreviewHint")}
            </div>
          ) : null}
        </div>

        {/* Action Toolbar */}
        <div className="file-attachment-actions">
          {storeAvailable && previewKind === "text" && (
            <button
              type="button"
              className={`btn btn-sm ${textOpen ? "btn-subtle" : "btn-ghost"}`}
              onClick={() => setTextOpen((v) => !v)}
            >
              {textOpen ? <EyeOff size={12.5} /> : <Eye size={12.5} />}
              <span>{textOpen ? t("file.card.hidePreview") : t("file.card.previewText")}</span>
            </button>
          )}

          {storeAvailable && previewKind === "image" && imgAsset && (
            <button
              type="button"
              className="btn btn-sm btn-ghost"
              onClick={() => setLightboxOpen(true)}
              title={t("file.card.zoomImage")}
            >
              <Maximize2 size={12.5} />
              <span>{t("file.card.zoomImage")}</span>
            </button>
          )}

          {storeAvailable && (
            <button
              type="button"
              className="btn btn-sm"
              disabled={busyAction}
              onClick={() => void handleSaveAs(false, null)}
            >
              <Download size={12.5} />
              <span>{t("file.card.saveAs")}</span>
            </button>
          )}

          {!renaming && (
            <button
              type="button"
              className="icon-btn"
              title={t("file.card.rename")}
              onClick={() => {
                setRenameDraft(effectiveName);
                setRenaming(true);
              }}
            >
              <Pencil size={13} />
            </button>
          )}

          {!isHero && refObjectId && onOpenObject ? (
            <button
              type="button"
              className="btn btn-sm btn-ghost"
              title={refObjectTitle || t("file.card.openLinkedNote")}
              onClick={(e) =>
                onOpenObject(refObjectId, {
                  newTab: e.ctrlKey || e.metaKey,
                  sidePanel: e.shiftKey,
                })
              }
            >
              <Link2 size={12.5} />
              <span>{t("file.card.openLinkedNote")}</span>
            </button>
          ) : !isHero && ownerKind === "object" && onOpenObject ? (
            <button
              type="button"
              className="icon-btn"
              disabled={busyAction}
              title={t("file.card.promoteToFile")}
              onClick={() => void handlePromoteToFileObject()}
            >
              <Sparkles size={13} />
            </button>
          ) : null}
        </div>
      </div>

      {/* Safe Sanitized Image Preview */}
      {storeAvailable && previewKind === "image" && (
        <div className="file-image-preview-stage">
          {imgError ? (
            <div className="file-attachment-sub danger" style={{ padding: "8px 12px" }}>
              <AlertTriangle size={13} /> {imgError}
            </div>
          ) : imgAsset ? (
            <img
              src={imgAsset.objectUrl}
              alt={effectiveName}
              className="file-image-preview-img"
              onClick={() => setLightboxOpen(true)}
            />
          ) : (
            <div className="skeleton-box" style={{ height: 160, width: "100%", borderRadius: 8 }} />
          )}
        </div>
      )}

      {/* Safe Read-Only UTF-8 Text / Code Viewer (Strictly React Text Nodes — Zero HTML Injection) */}
      {storeAvailable && previewKind === "text" && textOpen && (
        <div className="file-text-preview-box">
          {textLoading ? (
            <div className="file-text-preview-loading">
              <Loader2 size={14} className="spin" /> {t("common.loading")}
            </div>
          ) : textPayload && !textPayload.previewable ? (
            <div className="file-attachment-sub" style={{ padding: "10px 14px" }}>
              {textPayload.fallbackReason || t("file.card.noPreviewHint")}
            </div>
          ) : textPayload ? (
            <>
              <div className="file-text-preview-toolbar">
                <span className="file-text-preview-stats">
                  UTF-8 · {t("file.card.linesCount", { count: textPayload.totalLines })}
                </span>
                <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                  <button
                    type="button"
                    className={`btn btn-sm ${wrapLines ? "btn-subtle" : "btn-ghost"}`}
                    style={{ height: 22, fontSize: 11, padding: "0 7px" }}
                    onClick={() => setWrapLines((w) => !w)}
                  >
                    <WrapText size={11.5} /> {t("file.card.wrapLines")}
                  </button>
                  <button
                    type="button"
                    className="btn btn-sm btn-ghost"
                    style={{ height: 22, fontSize: 11, padding: "0 7px" }}
                    onClick={() => {
                      navigator.clipboard?.writeText(textPayload.text).catch(() => {});
                      setCopiedText(true);
                      window.setTimeout(() => setCopiedText(false), 1500);
                    }}
                  >
                    {copiedText ? <Check size={11.5} /> : <Copy size={11.5} />}
                    <span>{copiedText ? t("common.copied") : t("common.copy")}</span>
                  </button>
                </div>
              </div>
              <pre className={`file-text-preview-pre ${wrapLines ? "wrap" : ""}`}>
                <code>{visibleTextInfo.content}</code>
              </pre>
              {visibleTextInfo.truncated && (
                <div className="file-text-preview-more">
                  <button
                    type="button"
                    className="btn btn-sm btn-ghost"
                    onClick={() => setShowAllLines(true)}
                  >
                    {t("file.card.showAllLines", { count: textPayload.totalLines })}
                  </button>
                </div>
              )}
            </>
          ) : null}
        </div>
      )}

      {/* Optional Block Caption */}
      {onCaptionChange && (
        <input
          type="text"
          className="file-attachment-caption"
          value={caption || ""}
          onChange={(e) => onCaptionChange(e.target.value)}
          placeholder={t("file.card.captionPlaceholder", { filename: effectiveName })}
        />
      )}

      {/* Lightbox Modal */}
      {lightboxOpen && previewKind === "image" && (
        <ImageLightboxModal
          scope={scope}
          displayName={effectiveName}
          initialAsset={imgAsset}
          onSaveAs={() => void handleSaveAs(false, null)}
          onClose={() => setLightboxOpen(false)}
        />
      )}

      {/* Security Warning Confirmation Modal for Save As */}
      {pendingConfirm &&
        typeof document !== "undefined" &&
        createPortal(
          <div className="modal-backdrop" onClick={() => setPendingConfirm(null)}>
            <div className="modal-card" style={{ width: 460 }} onClick={(e) => e.stopPropagation()}>
              <div
                style={{
                  padding: "14px 18px",
                  borderBottom: "1px solid var(--border-subtle)",
                  display: "flex",
                  justifyContent: "space-between",
                  alignItems: "center",
                }}
              >
                <span
                  style={{
                    fontWeight: 700,
                    fontSize: 14.5,
                    display: "inline-flex",
                    alignItems: "center",
                    gap: 8,
                    color: "var(--warning)",
                  }}
                >
                  <ShieldAlert size={16} /> {t("file.card.saveConfirmTitle")}
                </span>
                <button className="icon-btn" onClick={() => setPendingConfirm(null)}>
                  <X size={15} />
                </button>
              </div>
              <div style={{ padding: 18 }}>
                <p
                  style={{
                    margin: "0 0 14px",
                    fontSize: 13,
                    lineHeight: 1.6,
                    whiteSpace: "pre-line",
                    color: "var(--text-primary)",
                  }}
                >
                  {pendingConfirm.reason}
                </p>
                <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
                  <button
                    type="button"
                    className="btn btn-sm"
                    disabled={busyAction}
                    onClick={() => setPendingConfirm(null)}
                  >
                    {t("common.cancel")}
                  </button>
                  <button
                    type="button"
                    className="btn btn-sm btn-primary"
                    disabled={busyAction}
                    onClick={() => void handleSaveAs(true, pendingConfirm.confirmToken)}
                  >
                    <Download size={13} /> {t("file.card.saveConfirmBtn")}
                  </button>
                </div>
              </div>
            </div>
          </div>,
          document.body,
        )}
    </div>
  );
});

/**
 * Scoped CDR-backed Image Block inside ProseMirror (`blockType === "image"`).
 * Supports confidential notes, animated source badge, Lightbox zoom, Save As, and 1-click File Object promotion.
 */
export const ScopedImageBlock: React.FC<{
  spaceId: string;
  ownerKind?: "object" | "template";
  objectId: string;
  mediaId: string;
  summary?: FileAssetSummary | null;
  caption: string;
  refObjectId?: string;
  refObjectTitle?: string;
  onCaptionChange: (v: string) => void;
  onOpenObject?: (objectId: string, opts?: { newTab?: boolean; sidePanel?: boolean }) => void;
  onBootstrapRefresh?: () => void;
  onToast: (msg: string, kind?: "info" | "success" | "error") => void;
}> = React.memo(({
  spaceId,
  ownerKind = "object",
  objectId,
  mediaId,
  summary,
  caption,
  refObjectId,
  refObjectTitle,
  onCaptionChange,
  onOpenObject,
  onBootstrapRefresh,
  onToast,
}) => {
  const { lang, t } = useI18n();
  const scope = useMemo<AssetOwnerScope>(
    () => ({ spaceId, ownerKind, ownerId: objectId, assetId: mediaId }),
    [spaceId, ownerKind, objectId, mediaId],
  );
  const [asset, setAsset] = useState<CachedMediaAsset | null>(
    () => getCachedScopedImage(scope, "view2048") ?? getCachedImageAsset(mediaId) ?? null,
  );
  const [error, setError] = useState<string | null>(null);
  const [lightboxOpen, setLightboxOpen] = useState(false);

  useEffect(() => {
    if (!mediaId) return;
    let alive = true;
    setError(null);
    const cached = getCachedScopedImage(scope, "view2048") ?? getCachedImageAsset(mediaId);
    if (cached) {
      setAsset(cached);
      return;
    }
    loadScopedImageCached(scope, "view2048")
      .catch(() => loadImageAssetCached(mediaId))
      .then((loaded) => {
        if (alive) setAsset(loaded);
      })
      .catch((e) => {
        if (alive) setError(extractErrorMessage(e, lang));
      });
    return () => {
      alive = false;
    };
  }, [scope, mediaId, lang]);

  const handleQuickSaveAs = async () => {
    try {
      const outcome = await api.exportFileAssetDialog(scope, false, null);
      if (outcome.status === "saved" && outcome.savedPath) {
        onToast(t("file.toast.savedAs", { path: outcome.savedPath }), "success");
      } else if (outcome.status === "needs_confirm" && outcome.suggestedPath) {
        if (window.confirm(outcome.confirmReason || t("file.card.saveConfirmTitle"))) {
          const confirmed = await api.exportFileAssetDialog(scope, true, outcome.suggestedPath);
          if (confirmed.status === "saved" && confirmed.savedPath) {
            onToast(t("file.toast.savedAs", { path: confirmed.savedPath }), "success");
          }
        }
      }
    } catch (e) {
      onToast(extractErrorMessage(e, lang), "error");
    }
  };

  const handlePromote = async () => {
    try {
      const created = await api.promoteAssetToFileObject(scope);
      onBootstrapRefresh?.();
      onToast(t("file.toast.promoted", { title: created.object.title }), "success");
      onOpenObject?.(created.object.id);
    } catch (e) {
      onToast(extractErrorMessage(e, lang), "error");
    }
  };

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

  const displayName = summary?.displayName || asset.filename;

  return (
    <figure className="scoped-image-figure">
      <div className="scoped-image-stage">
        <img
          src={asset.objectUrl}
          alt={caption || displayName}
          className="scoped-image-el"
          onClick={() => setLightboxOpen(true)}
        />
        {asset.isAnimatedSource && (
          <span className="scoped-image-badge">{t("file.card.animatedStaticBadge")}</span>
        )}
        <div className="scoped-image-overlay-actions">
          <button
            type="button"
            className="cover-overlay-btn"
            onClick={() => setLightboxOpen(true)}
            title={t("file.card.zoomImage")}
          >
            <Maximize2 size={11.5} /> {t("file.card.zoomImage")}
          </button>
          <button
            type="button"
            className="cover-overlay-btn"
            onClick={() => void handleQuickSaveAs()}
            title={t("file.card.saveAs")}
          >
            <Download size={11.5} /> {t("file.card.saveAs")}
          </button>
          {refObjectId && onOpenObject ? (
            <button
              type="button"
              className="cover-overlay-btn"
              onClick={(e) =>
                onOpenObject(refObjectId, {
                  newTab: e.ctrlKey || e.metaKey,
                  sidePanel: e.shiftKey,
                })
              }
              title={refObjectTitle || t("file.card.openLinkedNote")}
            >
              <Link2 size={11.5} /> {t("file.card.openLinkedNote")}
            </button>
          ) : onOpenObject ? (
            <button
              type="button"
              className="cover-overlay-btn"
              onClick={() => void handlePromote()}
              title={t("file.card.promoteToFile")}
            >
              <Paperclip size={11.5} />
            </button>
          ) : null}
        </div>
      </div>
      <input
        type="text"
        value={caption}
        onChange={(e) => onCaptionChange(e.target.value)}
        placeholder={t("editor.imageCaptionPlaceholder", { filename: displayName })}
        className="file-attachment-caption"
      />
      {lightboxOpen && (
        <ImageLightboxModal
          scope={scope}
          displayName={displayName}
          initialAsset={asset}
          onSaveAs={() => void handleQuickSaveAs()}
          onClose={() => setLightboxOpen(false)}
        />
      )}
    </figure>
  );
});
