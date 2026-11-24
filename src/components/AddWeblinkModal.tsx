import React, { useEffect, useMemo, useRef, useState } from "react";
import {
  AlertCircle,
  Check,
  ClipboardPaste,
  ExternalLink,
  Globe,
  ImagePlus,
  Loader2,
  Plus,
  RefreshCw,
  Sparkles,
  Trash2,
  X,
} from "lucide-react";
import { api, extractErrorMessage } from "../api/client";
import { useI18n } from "../i18n";
import type { ObjectDetail, ObjectSummary, SpaceBootstrap, WeblinkMetadata } from "../types/models";
import { CURATED_COLORS, StudioIcon } from "./Icon";
import { loadImageAssetCached } from "../utils/mediaCache";
import { getTagBadgeStyle, getTypeBadgeStyle } from "../utils/palette";
import {
  extractHostname,
  isWeblinkAutoFetchEnabled,
  looksLikeUrl,
  normalizeDisplayUrl,
} from "../utils/url";

function canonicalCompareUrl(raw: string): string {
  const norm = normalizeDisplayUrl(raw).trim();
  if (!norm) return "";
  try {
    const u = new URL(norm);
    const path = u.pathname.replace(/\/+$/, "");
    return `${u.hostname.toLowerCase()}${path}${u.search}`;
  } catch {
    return norm.toLowerCase().replace(/\/+$/, "");
  }
}

interface AddWeblinkModalProps {
  bootstrap: SpaceBootstrap;
  initialUrl?: string;
  onClose: () => void;
  onCreated: (detail: ObjectDetail, openAfter: boolean) => void;
  onOpenExisting?: (objectId: string) => void;
  onBootstrapRefresh: () => void;
  onToast: (msg: string, kind?: "info" | "success" | "error") => void;
}

export const AddWeblinkModal: React.FC<AddWeblinkModalProps> = ({
  bootstrap,
  initialUrl = "",
  onClose,
  onCreated,
  onOpenExisting,
  onBootstrapRefresh,
  onToast,
}) => {
  const { t, optLabel } = useI18n();
  const [urlInput, setUrlInput] = useState(initialUrl);
  const [analyzing, setAnalyzing] = useState(false);
  const [saving, setSaving] = useState(false);
  const [meta, setMeta] = useState<WeblinkMetadata | null>(null);
  const [existingWeblinks, setExistingWeblinks] = useState<ObjectSummary[]>([]);

  // Editable fields populated automatically from background analysis
  const [title, setTitle] = useState("");
  const [description, setDescription] = useState("");
  const [siteName, setSiteName] = useState("");
  const [readStatus, setReadStatus] = useState<"Unread" | "Reading" | "Read">("Unread");
  const [selectedTagIds, setSelectedTagIds] = useState<string[]>([]);
  const [selectedCollectionIds, setSelectedCollectionIds] = useState<string[]>([]);
  const [newTagInput, setNewTagInput] = useState("");

  // Thumbnail state (either auto-fetched preview or user-picked local override)
  const [thumbPreviewUrl, setThumbPreviewUrl] = useState<string | null>(null);
  const [thumbBase64, setThumbBase64] = useState<string | null>(null);
  const [thumbFilename, setThumbFilename] = useState<string>("weblink_cover.png");
  const [overrideMediaId, setOverrideMediaId] = useState<string | null>(null);
  const [faviconDataUrl, setFaviconDataUrl] = useState<string | null>(null);

  const reqGenRef = useRef(0);
  const debounceRef = useRef<number | null>(null);
  const urlInputRef = useRef<HTMLInputElement | null>(null);
  const lastAnalyzedUrlRef = useRef<string>("");

  // Close on Escape
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        onClose();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  const runAnalyze = async (rawUrl: string, force = false) => {
    const normalized = normalizeDisplayUrl(rawUrl);
    if (!looksLikeUrl(normalized)) return;
    if (!force && normalized === lastAnalyzedUrlRef.current && meta) return;

    lastAnalyzedUrlRef.current = normalized;
    const gen = ++reqGenRef.current;

    if (!isWeblinkAutoFetchEnabled() && !force) {
      const host = extractHostname(normalized);
      setMeta({
        url: normalized,
        canonicalUrl: normalized,
        title: host,
        description: "",
        siteName: host,
        author: null,
        imageUrl: null,
        faviconUrl: null,
        thumbnailMime: null,
        thumbnailBase64: null,
        thumbnailFilename: null,
        faviconDataUrl: null,
        fetched: false,
        errorHint: t("weblink.autoFetchDisabledHint"),
      });
      setTitle((prev) => prev || host);
      setSiteName(host);
      return;
    }

    setAnalyzing(true);
    try {
      const result = await api.fetchUrlMetadata(normalized);
      if (reqGenRef.current !== gen) return;
      setMeta(result);
      setTitle(result.title || extractHostname(normalized));
      setDescription(result.description || "");
      setSiteName(result.siteName || extractHostname(normalized));
      setFaviconDataUrl(result.faviconDataUrl);
      if (result.thumbnailMime && result.thumbnailBase64) {
        setThumbPreviewUrl(`data:${result.thumbnailMime};base64,${result.thumbnailBase64}`);
        setThumbBase64(result.thumbnailBase64);
        setThumbFilename(result.thumbnailFilename || "weblink_cover.png");
        setOverrideMediaId(null);
      } else {
        setThumbPreviewUrl(null);
        setThumbBase64(null);
      }
    } catch (err) {
      if (reqGenRef.current !== gen) return;
      const host = extractHostname(normalized);
      setSiteName(host);
      setTitle((prev) => prev || host);
      setMeta({
        url: normalized,
        canonicalUrl: normalized,
        title: host,
        description: "",
        siteName: host,
        author: null,
        imageUrl: null,
        faviconUrl: null,
        thumbnailMime: null,
        thumbnailBase64: null,
        thumbnailFilename: null,
        faviconDataUrl: null,
        fetched: false,
        errorHint: extractErrorMessage(err),
      });
    } finally {
      if (reqGenRef.current === gen) {
        setAnalyzing(false);
      }
    }
  };

  // Load existing weblinks once per space/typeId and index canonical URLs in O(1) Map
  const weblinkTypeId = useMemo(
    () => bootstrap.objectTypes.find((ot) => ot.slug === "weblink")?.id ?? null,
    [bootstrap.objectTypes],
  );
  useEffect(() => {
    if (!weblinkTypeId) return;
    let alive = true;
    api
      .listObjects({ spaceId: bootstrap.activeSpace.id, typeId: weblinkTypeId, limit: 500 })
      .then((list) => {
        if (alive) setExistingWeblinks(list);
      })
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, [bootstrap.activeSpace.id, weblinkTypeId]);

  const existingWeblinkMap = useMemo(() => {
    const m = new Map<string, ObjectSummary>();
    for (const item of existingWeblinks) {
      const u = typeof item.properties?.url === "string" ? item.properties.url : "";
      if (!u) continue;
      const key = canonicalCompareUrl(u);
      if (key && !m.has(key)) m.set(key, item);
    }
    return m;
  }, [existingWeblinks]);

  const duplicateWeblink = useMemo(() => {
    if (!looksLikeUrl(urlInput) || existingWeblinkMap.size === 0) return null;
    const target = canonicalCompareUrl(urlInput);
    return target ? existingWeblinkMap.get(target) ?? null : null;
  }, [urlInput, existingWeblinkMap]);

  // Auto-analyze initial URL if provided (e.g. from Command Palette or Paste)
  useEffect(() => {
    if (initialUrl && looksLikeUrl(initialUrl)) {
      runAnalyze(initialUrl, true);
    }
    return () => {
      if (debounceRef.current !== null) window.clearTimeout(debounceRef.current);
    };
  }, []);

  const handleUrlChange = (val: string) => {
    setUrlInput(val);
    if (debounceRef.current !== null) {
      window.clearTimeout(debounceRef.current);
      debounceRef.current = null;
    }
    if (looksLikeUrl(val)) {
      debounceRef.current = window.setTimeout(() => {
        runAnalyze(val);
      }, 360);
    }
  };

  const handlePaste = (e: React.ClipboardEvent<HTMLInputElement>) => {
    const pasted = e.clipboardData.getData("text").trim();
    if (looksLikeUrl(pasted)) {
      e.preventDefault();
      setUrlInput(pasted);
      if (debounceRef.current !== null) {
        window.clearTimeout(debounceRef.current);
        debounceRef.current = null;
      }
      // Instant background analysis on paste — Capacities style!
      runAnalyze(pasted, true);
    }
  };

  const handleClipboardButton = async () => {
    try {
      const text = (await navigator.clipboard.readText()).trim();
      if (!text) {
        onToast(t("weblink.toast.clipboardEmpty"), "info");
        return;
      }
      setUrlInput(text);
      if (looksLikeUrl(text)) {
        runAnalyze(text, true);
      } else {
        urlInputRef.current?.focus();
      }
    } catch {
      urlInputRef.current?.focus();
      onToast(t("weblink.toast.pasteWithShortcut"), "info");
    }
  };

  const handlePickLocalThumbnail = async () => {
    try {
      const asset = await api.pickAndStoreImage(bootstrap.activeSpace.id);
      if (!asset) return;
      const cached = await loadImageAssetCached(asset.id);
      setOverrideMediaId(asset.id);
      setThumbPreviewUrl(cached.objectUrl);
      setThumbBase64(null);
    } catch (err) {
      onToast(extractErrorMessage(err), "error");
    }
  };

  const handleQuickCreateTag = async () => {
    const clean = newTagInput.trim().replace(/^#/, "");
    if (!clean) return;
    const existing = bootstrap.tags.find((t) => t.name.toLowerCase() === clean.toLowerCase());
    if (existing) {
      if (!selectedTagIds.includes(existing.id)) {
        setSelectedTagIds((prev) => [...prev, existing.id]);
      }
      setNewTagInput("");
      return;
    }
    try {
      const color = CURATED_COLORS[bootstrap.tags.length % CURATED_COLORS.length];
      const created = await api.createTag({
        spaceId: bootstrap.activeSpace.id,
        name: clean,
        color,
        description: "",
      });
      onBootstrapRefresh();
      setSelectedTagIds((prev) => [...prev, created.id]);
      setNewTagInput("");
    } catch (err) {
      onToast(extractErrorMessage(err), "error");
    }
  };

  const handleSave = async (keepOpen: boolean) => {
    const normalized = normalizeDisplayUrl(urlInput);
    if (!looksLikeUrl(normalized)) {
      onToast(t("weblink.toast.invalidUrl"), "error");
      urlInputRef.current?.focus();
      return;
    }
    const weblinkType = bootstrap.objectTypes.find((t) => t.slug === "weblink");
    if (!weblinkType) {
      onToast(t("weblink.toast.typeNotFound"), "error");
      return;
    }

    setSaving(true);
    try {
      // Persist fetched thumbnail to local verified media vault if present
      let coverMediaId: string | undefined = overrideMediaId ?? undefined;
      if (!coverMediaId && thumbBase64) {
        try {
          const stored = await api.storeImageBytes(
            bootstrap.activeSpace.id,
            thumbFilename,
            thumbBase64,
          );
          coverMediaId = stored.id;
        } catch {
          // Non-fatal: still create weblink without cover thumbnail
        }
      }

      const finalTitle = title.trim() || meta?.title || extractHostname(normalized);
      const finalDesc = description.trim();
      const finalSite = siteName.trim() || extractHostname(normalized);

      const detail = await api.createObject({
        spaceId: bootstrap.activeSpace.id,
        typeId: weblinkType.id,
        title: finalTitle,
        subtitle: finalDesc || undefined,
        icon: "globe",
        coverColor: weblinkType.color,
        coverMediaId,
        layout: "index_card",
        properties: {
          url: normalized,
          source: finalSite,
          readStatus,
          ...(faviconDataUrl ? { faviconDataUrl } : {}),
          ...(meta?.author ? { author: meta.author } : {}),
        },
        tagIds: selectedTagIds,
        collectionIds: selectedCollectionIds,
        initialBlocks: [
          {
            blockType: "paragraph",
            content: "",
            props: {},
          },
        ],
      });

      onBootstrapRefresh();
      onToast(t("weblink.toast.added", { title: finalTitle }), "success");

      if (keepOpen) {
        onCreated(detail, false);
        // Reset for continuous bookmarking
        reqGenRef.current += 1;
        lastAnalyzedUrlRef.current = "";
        setUrlInput("");
        setMeta(null);
        setTitle("");
        setDescription("");
        setSiteName("");
        setThumbPreviewUrl(null);
        setThumbBase64(null);
        setOverrideMediaId(null);
        setFaviconDataUrl(null);
        requestAnimationFrame(() => urlInputRef.current?.focus());
      } else {
        onCreated(detail, true);
        onClose();
      }
    } catch (err) {
      onToast(extractErrorMessage(err), "error");
    } finally {
      setSaving(false);
    }
  };

  const validUrl = looksLikeUrl(urlInput);
  const weblinkType = bootstrap.objectTypes.find((t) => t.slug === "weblink");
  const accentColor = weblinkType?.color || "#DB2777";

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div
        className="modal-card"
        style={{ width: 610 }}
        onClick={(e) => e.stopPropagation()}
        onKeyDown={(e) => {
          if ((e.ctrlKey || e.metaKey) && e.key === "Enter" && validUrl && !saving) {
            e.preventDefault();
            handleSave(false);
          }
        }}
      >
        {/* Header */}
        <div
          style={{
            padding: "14px 18px",
            borderBottom: "1px solid var(--border-subtle)",
            display: "flex",
            justifyContent: "space-between",
            alignItems: "center",
          }}
        >
          <div style={{ display: "flex", alignItems: "center", gap: 9 }}>
            <span
              className="type-icon-pill"
              style={{
                ...getTypeBadgeStyle(accentColor),
                width: 26,
                height: 26,
                borderRadius: 7,
              }}
            >
              <Globe size={14} />
            </span>
            <div>
              <div style={{ fontWeight: 700, fontSize: 14.5, lineHeight: 1.2 }}>{t("weblink.title")}</div>
              <div style={{ fontSize: 11.5, color: "var(--text-muted)" }}>
                {t("weblink.subtitle")}
              </div>
            </div>
          </div>
          <button className="icon-btn" onClick={onClose} title={t("common.closeEsc")}>
            <X size={15} />
          </button>
        </div>

        {/* Body */}
        <div style={{ padding: "16px 18px", overflowY: "auto", flex: 1 }}>
          {/* URL Input Row */}
          <div className="weblink-url-input-wrap">
            {analyzing ? (
              <Loader2 size={16} className="spin" style={{ color: "var(--text-primary)", flexShrink: 0 }} />
            ) : (
              <Globe size={16} style={{ color: validUrl ? accentColor : "var(--text-muted)", flexShrink: 0 }} />
            )}
            <input
              ref={urlInputRef}
              autoFocus
              type="text"
              value={urlInput}
              onChange={(e) => handleUrlChange(e.target.value)}
              onPaste={handlePaste}
              onKeyDown={(e) => {
                if (e.nativeEvent.isComposing) return;
                if (e.key === "Enter") {
                  e.preventDefault();
                  if (!meta && validUrl && !analyzing) {
                    runAnalyze(urlInput, true);
                  } else if (validUrl && !saving) {
                    handleSave(false);
                  }
                }
              }}
              placeholder={t("weblink.urlPlaceholder")}
            />
            {!urlInput ? (
              <button
                type="button"
                className="btn btn-sm btn-subtle"
                onClick={handleClipboardButton}
                title={t("weblink.pasteTooltip")}
              >
                <ClipboardPaste size={12} /> {t("weblink.pasteBtn")}
              </button>
            ) : (
              <div style={{ display: "flex", alignItems: "center", gap: 4 }}>
                {validUrl && (
                  <button
                    type="button"
                    className="icon-btn"
                    style={{ width: 24, height: 24 }}
                    onClick={() => runAnalyze(urlInput, true)}
                    disabled={analyzing}
                    title={t("weblink.refetchTooltip")}
                  >
                    <RefreshCw size={13} className={analyzing ? "spin" : ""} />
                  </button>
                )}
                <button
                  type="button"
                  className="icon-btn"
                  style={{ width: 24, height: 24 }}
                  onClick={() => {
                    setUrlInput("");
                    setMeta(null);
                    setTitle("");
                    setDescription("");
                    setSiteName("");
                    setThumbPreviewUrl(null);
                    setThumbBase64(null);
                    setFaviconDataUrl(null);
                    lastAnalyzedUrlRef.current = "";
                    urlInputRef.current?.focus();
                  }}
                  title={t("common.clear")}
                >
                  <X size={13} />
                </button>
              </div>
            )}
          </div>

          {/* Duplicate URL Detection Notice */}
          {duplicateWeblink && (
            <div
              style={{
                marginTop: 10,
                padding: "9px 12px",
                borderRadius: "var(--radius-md)",
                border: "1px solid var(--border-el)",
                background: "var(--bg-el-subtle)",
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                gap: 10,
              }}
            >
              <div style={{ display: "flex", alignItems: "center", gap: 8, minWidth: 0, fontSize: 12.5 }}>
                <AlertCircle size={14} style={{ color: "var(--warning)", flexShrink: 0 }} />
                <span style={{ color: "var(--text-secondary)", overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                  {t("weblink.duplicateBefore")}
                  <strong style={{ color: "var(--text-primary)" }}>{duplicateWeblink.title}</strong>
                  {t("weblink.duplicateAfter")}
                </span>
              </div>
              {onOpenExisting && (
                <button
                  type="button"
                  className="btn btn-sm"
                  style={{ height: 24, fontSize: 11.5 }}
                  onClick={() => {
                    onOpenExisting(duplicateWeblink.id);
                    onClose();
                  }}
                >
                  {t("weblink.openExisting")}
                </button>
              )}
            </div>
          )}

          {/* Live Shimmer Loading Preview */}
          {analyzing && (
            <div className="weblink-preview-card">
              <div className="skeleton-box" style={{ height: 156, borderRadius: 0 }} />
              <div className="weblink-preview-fields">
                <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                  <div className="skeleton-box" style={{ width: 16, height: 16, borderRadius: 4 }} />
                  <div className="skeleton-box" style={{ width: 120, height: 12 }} />
                </div>
                <div className="skeleton-box" style={{ width: "78%", height: 18 }} />
                <div className="skeleton-box" style={{ width: "95%", height: 13 }} />
                <div className="skeleton-box" style={{ width: "64%", height: 13 }} />
              </div>
            </div>
          )}

          {/* Populated Rich Capacities Weblink Preview Card */}
          {!analyzing && validUrl && (meta || title) && (
            <div className="weblink-preview-card">
              {/* Auto-fetched Cover Thumbnail */}
              {thumbPreviewUrl ? (
                <div className="weblink-preview-thumb">
                  <img src={thumbPreviewUrl} alt={title || "Weblink thumbnail"} />
                  <div
                    style={{
                      position: "absolute",
                      right: 10,
                      bottom: 10,
                      display: "flex",
                      gap: 6,
                    }}
                  >
                    <button
                      type="button"
                      className="cover-overlay-btn"
                      onClick={handlePickLocalThumbnail}
                    >
                      <ImagePlus size={12} /> {t("common.change")}
                    </button>
                    <button
                      type="button"
                      className="cover-overlay-btn"
                      onClick={() => {
                        setThumbPreviewUrl(null);
                        setThumbBase64(null);
                        setOverrideMediaId(null);
                      }}
                    >
                      <Trash2 size={12} /> {t("common.remove")}
                    </button>
                  </div>
                </div>
              ) : (
                <div
                  style={{
                    height: 52,
                    padding: "0 16px",
                    background: `linear-gradient(135deg, ${accentColor}16, var(--bg-canvas-subtle))`,
                    borderBottom: "1px solid var(--border-subtle)",
                    display: "flex",
                    alignItems: "center",
                    justifyContent: "space-between",
                  }}
                >
                  <span style={{ fontSize: 12, color: "var(--text-muted)", display: "inline-flex", alignItems: "center", gap: 6 }}>
                    <Sparkles size={13} style={{ color: accentColor }} />
                    {t("weblink.noThumbnail")}
                  </span>
                  <button
                    type="button"
                    className="btn btn-sm btn-ghost"
                    onClick={handlePickLocalThumbnail}
                  >
                    <ImagePlus size={12} /> {t("weblink.pickThumbnail")}
                  </button>
                </div>
              )}

              <div className="weblink-preview-fields">
                {/* Domain + Favicon + Open link */}
                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                  <div className="weblink-domain-row">
                    {faviconDataUrl ? (
                      <img src={faviconDataUrl} alt="" className="weblink-favicon" />
                    ) : (
                      <Globe size={13} style={{ color: accentColor }} />
                    )}
                    <input
                      type="text"
                      value={siteName}
                      onChange={(e) => setSiteName(e.target.value)}
                      placeholder={extractHostname(urlInput)}
                      style={{
                        border: "none",
                        outline: "none",
                        background: "transparent",
                        fontSize: 12,
                        fontWeight: 600,
                        color: "var(--text-secondary)",
                        width: 180,
                      }}
                    />
                  </div>
                  <button
                    type="button"
                    className="btn btn-sm btn-ghost"
                    style={{ height: 22, fontSize: 11 }}
                    onClick={() => api.openExternalUrl(normalizeDisplayUrl(urlInput)).catch(() => {})}
                  >
                    <ExternalLink size={11} /> {t("common.open")}
                  </button>
                </div>

                {/* Auto-filled Editable Title */}
                <input
                  type="text"
                  className="weblink-inline-title"
                  value={title}
                  onChange={(e) => setTitle(e.target.value)}
                  placeholder={t("weblink.titlePlaceholder")}
                />

                {/* Auto-filled Editable Description */}
                <textarea
                  rows={2}
                  className="weblink-inline-desc"
                  value={description}
                  onChange={(e) => setDescription(e.target.value)}
                  placeholder={t("weblink.descPlaceholder")}
                />

                {meta?.errorHint && (
                  <div style={{ fontSize: 11.5, color: "var(--warning)", marginTop: 2 }}>
                    ※ {meta.errorHint}
                  </div>
                )}
              </div>
            </div>
          )}

          {/* Empty state hint before pasting */}
          {!analyzing && !validUrl && (
            <div
              style={{
                marginTop: 14,
                padding: "22px 18px",
                borderRadius: 12,
                border: "1px dashed var(--border-default)",
                background: "var(--bg-canvas-subtle)",
                textAlign: "center",
                color: "var(--text-muted)",
                fontSize: 12.5,
              }}
            >
              {t("weblink.emptyHintLine1")}
              <br />
              {t("weblink.emptyHintLine2")}
              <strong style={{ color: "var(--text-secondary)" }}>{t("weblink.emptyHintStrong")}</strong>
              {t("weblink.emptyHintLine2Suffix")}
            </div>
          )}

          {/* Quick Metadata Row: Status + Tags + Collection */}
          {validUrl && (
            <div style={{ marginTop: 14, display: "flex", flexDirection: "column", gap: 11 }}>
              {/* Read Status Pills */}
              <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                <span style={{ fontSize: 12, fontWeight: 600, color: "var(--text-muted)", width: 72 }}>
                  {t("weblink.status")}
                </span>
                <div className="segmented">
                  {(["Unread", "Reading", "Read"] as const).map((st) => (
                    <button
                      key={st}
                      type="button"
                      className={`seg-btn ${readStatus === st ? "active" : ""}`}
                      onClick={() => setReadStatus(st)}
                    >
                      {optLabel(st)}
                    </button>
                  ))}
                </div>
              </div>

              {/* Quick Tags (with inline creation!) */}
              <div style={{ display: "flex", alignItems: "flex-start", gap: 8 }}>
                <span style={{ fontSize: 12, fontWeight: 600, color: "var(--text-muted)", width: 72, paddingTop: 4 }}>
                  {t("weblink.tags")}
                </span>
                <div style={{ flex: 1, display: "flex", flexWrap: "wrap", alignItems: "center", gap: 5 }}>
                  {bootstrap.tags.map((tg) => {
                    const active = selectedTagIds.includes(tg.id);
                    return (
                      <button
                        key={tg.id}
                        type="button"
                        onClick={() =>
                          setSelectedTagIds((prev) =>
                            prev.includes(tg.id) ? prev.filter((id) => id !== tg.id) : [...prev, tg.id],
                          )
                        }
                        className="tag-chip"
                        style={
                          active
                            ? {
                                ...getTagBadgeStyle(tg.color),
                                borderColor: "currentColor",
                              }
                            : {
                                background: "var(--bg-el-subtle)",
                                color: "var(--text-secondary)",
                                borderColor: "transparent",
                              }
                        }
                      >
                        {active && <Check size={11} />}
                        {tg.name}
                      </button>
                    );
                  })}
                  <input
                    type="text"
                    value={newTagInput}
                    onChange={(e) => setNewTagInput(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.nativeEvent.isComposing) return;
                      if (e.key === "Enter") {
                        e.preventDefault();
                        handleQuickCreateTag();
                      }
                    }}
                    placeholder={t("weblink.newTagPlaceholder")}
                    style={{
                      height: 22,
                      width: 126,
                      padding: "0 7px",
                      borderRadius: 5,
                      border: "1px dashed var(--border-el)",
                      background: "transparent",
                      fontSize: 11.5,
                      color: "var(--text-primary)",
                      outline: "none",
                    }}
                  />
                </div>
              </div>

              {/* Optional Collection */}
              {bootstrap.collections.length > 0 && (
                <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                  <span style={{ fontSize: 12, fontWeight: 600, color: "var(--text-muted)", width: 72 }}>
                    {t("weblink.collection")}
                  </span>
                  <div style={{ display: "flex", flexWrap: "wrap", gap: 5 }}>
                    {bootstrap.collections.map((col) => {
                      const active = selectedCollectionIds.includes(col.id);
                      return (
                        <button
                          key={col.id}
                          type="button"
                          onClick={() =>
                            setSelectedCollectionIds((prev) =>
                              prev.includes(col.id) ? prev.filter((id) => id !== col.id) : [...prev, col.id],
                            )
                          }
                          className="tag-chip"
                          style={{
                            background: active ? "var(--bg-el)" : "var(--bg-el-subtle)",
                            color: active ? "var(--text-primary)" : "var(--text-secondary)",
                            borderColor: active ? "var(--border-el-hover)" : "transparent",
                          }}
                        >
                          <StudioIcon name={col.icon} size={11} color={col.color} />
                          {col.name}
                        </button>
                      );
                    })}
                  </div>
                </div>
              )}
            </div>
          )}
        </div>

        {/* Footer */}
        <div
          style={{
            padding: "12px 18px",
            borderTop: "1px solid var(--border-subtle)",
            background: "var(--bg-canvas-subtle)",
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            gap: 8,
          }}
        >
          <span style={{ fontSize: 11.5, color: "var(--text-muted)" }}>
            <span className="kbd">Ctrl+Enter</span> {t("weblink.footerSave")} · <span className="kbd">Esc</span> {t("weblink.footerClose")}
          </span>
          <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
            <button
              type="button"
              className="btn btn-sm"
              disabled={!validUrl || saving}
              onClick={() => handleSave(true)}
            >
              {t("weblink.saveAndAddAnother")}
            </button>
            <button
              type="button"
              className="btn btn-sm btn-primary"
              disabled={!validUrl || saving}
              onClick={() => handleSave(false)}
            >
              {saving ? <Loader2 size={13} className="spin" /> : <Plus size={14} />}
              <span>{t("weblink.addButton")}</span>
            </button>
          </div>
        </div>
      </div>
    </div>
  );
};
