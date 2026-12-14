import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertCircle,
  Calendar,
  Camera,
  Check,
  ChevronDown,
  ChevronUp,
  ExternalLink,
  Globe,
  Image as ImageIcon,
  Link2,
  Loader2,
  Lock,
  Play,
  Quote,
  RefreshCw,
  Star,
  Trash2,
  X,
} from "lucide-react";
import {
  captureVisibleTabPng,
  clearDraftSession,
  ClipperNativeError,
  consumePendingContext,
  extractPageSnapshot,
  loadDraftSession,
  nativeApi,
  resolveActiveTab,
  saveDraftSession,
} from "../nativeClient";
import type {
  ClipperMode,
  ExistingWeblinkSummary,
  HighlightColor,
  LinkTargetItem,
  PageContextResponse,
  PageSnapshot,
  ReadStatus,
} from "../types";

type ConnectionState =
  | { kind: "loading" }
  | { kind: "ready" }
  | { kind: "not_running" }
  | { kind: "locked" }
  | { kind: "not_registered"; detail: string }
  | { kind: "unsupported"; reason: string }
  | { kind: "error"; message: string };

type SelectedCover =
  | { kind: "keep" }
  | { kind: "none" }
  | { kind: "url"; url: string }
  | { kind: "screenshot"; dataUrl: string };

const HIGHLIGHT_COLORS: Array<{ id: HighlightColor; hex: string }> = [
  { id: "Yellow", hex: "#EAB308" },
  { id: "Green", hex: "#10B981" },
  { id: "Blue", hex: "#3B82F6" },
  { id: "Pink", hex: "#EC4899" },
  { id: "Gray", hex: "#64748B" },
];

function highlightHex(color: HighlightColor | null | undefined): string {
  return HIGHLIGHT_COLORS.find((c) => c.id === color)?.hex ?? "#EAB308";
}

export const PopupApp: React.FC = () => {
  const [conn, setConn] = useState<ConnectionState>({ kind: "loading" });
  const [lang, setLang] = useState<"ja" | "en">("ja");
  const [tab, setTab] = useState<chrome.tabs.Tab | null>(null);
  const [snapshot, setSnapshot] = useState<PageSnapshot | null>(null);
  const [ctx, setCtx] = useState<PageContextResponse | null>(null);

  // Mode & Target
  const [mode, setMode] = useState<ClipperMode>("weblink");
  const [spaceId, setSpaceId] = useState<string>("");
  const [selectedExistingId, setSelectedExistingId] = useState<string | null>(null);

  // Shared Form State
  const [title, setTitle] = useState("");
  const [description, setDescription] = useState("");
  const [urlValue, setUrlValue] = useState("");
  const [readStatus, setReadStatus] = useState<ReadStatus>("Unread");
  const [pinned, setPinned] = useState(false);
  const [collectionId, setCollectionId] = useState("");
  const [tagIds, setTagIds] = useState<string[]>([]);
  const [tagInput, setTagInput] = useState("");
  const [relatedObjects, setRelatedObjects] = useState<LinkTargetItem[]>([]);
  const [linkToTodayDaily, setLinkToTodayDaily] = useState(false);

  // Link-to Search
  const [linkQuery, setLinkQuery] = useState("");
  const [linkDropdownOpen, setLinkDropdownOpen] = useState(false);
  const [linkResults, setLinkResults] = useState<LinkTargetItem[]>([]);
  const [searchingLinks, setSearchingLinks] = useState(false);
  const linkPickerRef = useRef<HTMLDivElement | null>(null);

  // Weblink Thumbnail State (Raindrop-style switcher)
  const [cover, setCover] = useState<SelectedCover>({ kind: "none" });
  const [thumbPickerOpen, setThumbPickerOpen] = useState(false);
  const thumbWrapRef = useRef<HTMLDivElement | null>(null);

  // Highlight State
  const [quoteText, setQuoteText] = useState("");
  const [note, setNote] = useState("");
  const [highlightColor, setHighlightColor] = useState<HighlightColor>("Yellow");

  // Image Clip State
  const [clipImageUrl, setClipImageUrl] = useState<string | null>(null);
  const [clipImageDataUrl, setClipImageDataUrl] = useState<string | null>(null);
  const [imageTitle, setImageTitle] = useState("");

  // Existing Highlights Accordion
  const [highlightsExpanded, setHighlightsExpanded] = useState(false);

  // Action Status
  const [saving, setSaving] = useState(false);
  const [launching, setLaunching] = useState(false);
  const [feedback, setFeedback] = useState<
    | null
    | { kind: "success"; message: string; objectId?: string; spaceId?: string }
    | { kind: "error"; message: string }
  >(null);

  const ja = lang === "ja";

  const applyExistingWeblink = useCallback(
    (wl: ExistingWeblinkSummary, relatedMeta: LinkTargetItem[]) => {
      setSelectedExistingId(wl.id);
      setTitle(wl.title);
      setDescription(wl.subtitle || "");
      setUrlValue(wl.url);
      setReadStatus(wl.readStatus || "Unread");
      setPinned(Boolean(wl.pinned));
      setCollectionId(wl.collectionIds[0] || "");
      setTagIds(wl.tagIds || []);
      setCover(wl.hasCover ? { kind: "keep" } : { kind: "none" });
      const metaMap = new Map(relatedMeta.map((m) => [m.id, m]));
      setRelatedObjects(
        (wl.relatedObjectIds || [])
          .map((id) => metaMap.get(id))
          .filter((x): x is LinkTargetItem => Boolean(x)),
      );
    },
    [],
  );

  const loadContext = useCallback(
    async (
      targetUrl: string,
      snap: PageSnapshot,
      requestedSpaceId?: string | null,
      preserveUserEdits = false,
      forcedMode?: ClipperMode,
      pendingSelection?: string,
      pendingImageUrl?: string,
    ) => {
      try {
        const pageCtx = await nativeApi.getPageContext(targetUrl, requestedSpaceId);
        document.documentElement.setAttribute("data-theme", pageCtx.theme || "dark-dimmed");
        setLang(pageCtx.language === "en" ? "en" : "ja");
        setCtx(pageCtx);
        setSpaceId(pageCtx.activeSpaceId);
        setConn({ kind: "ready" });

        const primaryExisting = pageCtx.existingWeblinks[0] ?? null;

        if (!preserveUserEdits) {
          const draft = await loadDraftSession(targetUrl);
          if (forcedMode) {
            setMode(forcedMode);
          } else if (pendingSelection || snap.selectionText) {
            setMode("highlight");
          } else if (pendingImageUrl) {
            setMode("image");
          } else if (draft) {
            setMode(draft.mode);
          } else {
            setMode("weblink");
          }

          if (pendingSelection || snap.selectionText) {
            setQuoteText(pendingSelection || snap.selectionText);
          } else if (draft?.quoteText) {
            setQuoteText(draft.quoteText);
          }

          if (pendingImageUrl) {
            setClipImageUrl(pendingImageUrl);
            setClipImageDataUrl(null);
            setImageTitle(snap.title ? `${snap.title}` : "Web Image");
          } else {
            setImageTitle(snap.title || "Screenshot");
          }

          if (primaryExisting) {
            applyExistingWeblink(primaryExisting, pageCtx.relatedObjectsMeta);
            // If user opened Highlight mode on an already-saved page, keep Highlight's own classification empty by default
            if (forcedMode === "highlight" || pendingSelection || snap.selectionText) {
              setCollectionId("");
              setTagIds([]);
              setRelatedObjects([]);
            }
          } else {
            setSelectedExistingId(null);
            setTitle(draft?.title || snap.title || snap.siteName || "");
            setDescription(draft?.description || snap.description || "");
            setUrlValue(snap.url);
            setReadStatus(draft?.readStatus || "Unread");
            setPinned(Boolean(draft?.pinned));
            setCollectionId(draft?.collectionId || "");
            setTagIds(draft?.tagIds || []);
            setRelatedObjects(draft?.relatedObjects || []);
            setLinkToTodayDaily(Boolean(draft?.linkToTodayDaily));
            if (snap.imageCandidates[0]) {
              setCover({ kind: "url", url: snap.imageCandidates[0].url });
            } else {
              setCover({ kind: "none" });
            }
          }
          if (draft?.note) setNote(draft.note);
          if (draft?.highlightColor) setHighlightColor(draft.highlightColor);
        } else {
          // Space switched: preserve quote/note/title, re-sync existing Weblink match & clear space-scoped IDs
          setSelectedExistingId(primaryExisting?.id ?? null);
          setCollectionId("");
          setTagIds([]);
          setRelatedObjects([]);
        }
      } catch (err) {
        if (err instanceof ClipperNativeError) {
          if (err.code === "HOST_NOT_REGISTERED") {
            setConn({ kind: "not_registered", detail: err.message });
            return;
          }
          if (err.code === "APP_NOT_RUNNING") {
            setConn({ kind: "not_running" });
            return;
          }
          if (err.code === "VAULT_LOCKED") {
            setConn({ kind: "locked" });
            return;
          }
          setConn({ kind: "error", message: err.message });
          return;
        }
        setConn({
          kind: "error",
          message: err instanceof Error ? err.message : "接続エラーが発生しました。",
        });
      }
    },
    [applyExistingWeblink],
  );

  // Initial bootstrap on popup open (zero background overhead)
  const initialize = useCallback(async () => {
    setConn({ kind: "loading" });
    setFeedback(null);

    const activeTab = await resolveActiveTab();
    setTab(activeTab);
    if (!activeTab) {
      setConn({ kind: "unsupported", reason: "アクティブなタブが見つかりません。" });
      return;
    }

    const pending = activeTab.id ? await consumePendingContext(activeTab.id) : null;
    const snap = await extractPageSnapshot(activeTab);
    setSnapshot(snap);

    if (!snap.supported) {
      setConn({
        kind: "unsupported",
        reason: "http:// または https:// の Web ページでのみ保存できます。",
      });
      return;
    }

    // Quick ping first so we can apply theme even when locked or detect offline cleanly
    try {
      const ping = await nativeApi.ping();
      if (ping.theme) {
        document.documentElement.setAttribute("data-theme", ping.theme);
      }
      if (ping.language === "en" || ping.language === "ja") {
        setLang(ping.language);
      }
      if (!ping.running) {
        setConn({ kind: "not_running" });
        // Stash pending selection/title so once launched we restore it immediately
        if (pending?.selectionText || snap.selectionText) {
          setQuoteText(pending?.selectionText || snap.selectionText);
          setMode("highlight");
        } else if (pending?.imageUrl) {
          setClipImageUrl(pending.imageUrl);
          setMode("image");
        }
        setTitle(snap.title);
        setDescription(snap.description);
        setUrlValue(snap.url);
        return;
      }
      if (ping.locked) {
        setConn({ kind: "locked" });
        return;
      }
    } catch (err) {
      if (err instanceof ClipperNativeError && err.code === "HOST_NOT_REGISTERED") {
        setConn({ kind: "not_registered", detail: err.message });
        return;
      }
    }

    await loadContext(
      snap.url,
      snap,
      null,
      false,
      pending?.mode,
      pending?.selectionText,
      pending?.imageUrl,
    );
  }, [loadContext]);

  useEffect(() => {
    void initialize();
  }, [initialize]);

  // Persist short-lived draft to chrome.storage.session when fields change (helps unlock/retry flow)
  useEffect(() => {
    if (!snapshot?.url || conn.kind !== "ready") return;
    const timer = window.setTimeout(() => {
      void saveDraftSession({
        url: snapshot.url,
        mode,
        spaceId,
        title,
        description,
        quoteText,
        note,
        highlightColor,
        readStatus,
        pinned,
        collectionId,
        tagIds,
        relatedObjects,
        linkToTodayDaily,
        savedAt: Date.now(),
      });
    }, 300);
    return () => window.clearTimeout(timer);
  }, [
    snapshot?.url,
    conn.kind,
    mode,
    spaceId,
    title,
    description,
    quoteText,
    note,
    highlightColor,
    readStatus,
    pinned,
    collectionId,
    tagIds,
    relatedObjects,
    linkToTodayDaily,
  ]);

  // Close popovers on outside click
  useEffect(() => {
    const onDown = (e: MouseEvent) => {
      const target = e.target as Node;
      if (thumbPickerOpen && thumbWrapRef.current && !thumbWrapRef.current.contains(target)) {
        setThumbPickerOpen(false);
      }
      if (linkDropdownOpen && linkPickerRef.current && !linkPickerRef.current.contains(target)) {
        setLinkDropdownOpen(false);
      }
    };
    window.addEventListener("mousedown", onDown);
    return () => window.removeEventListener("mousedown", onDown);
  }, [thumbPickerOpen, linkDropdownOpen]);

  // Debounced local search for Link To targets
  useEffect(() => {
    if (!linkDropdownOpen || !spaceId) return;
    const q = linkQuery.trim();
    if (!q) {
      setLinkResults(ctx?.recentObjects || []);
      return;
    }
    let alive = true;
    setSearchingLinks(true);
    const timer = window.setTimeout(() => {
      nativeApi
        .searchLinkTargets(spaceId, q)
        .then((res) => {
          if (alive) setLinkResults(res.items || []);
        })
        .catch(() => {})
        .finally(() => {
          if (alive) setSearchingLinks(false);
        });
    }, 150);
    return () => {
      alive = false;
      window.clearTimeout(timer);
    };
  }, [linkDropdownOpen, linkQuery, spaceId, ctx?.recentObjects]);

  const scopedCollections = useMemo(() => {
    if (!ctx) return [];
    const targetScope = mode === "weblink" ? "weblink" : mode === "highlight" ? "highlight" : "file";
    return ctx.collections.filter((c) => c.scope === "all" || c.scope === targetScope);
  }, [ctx, mode]);

  const unselectedSuggestTags = useMemo(() => {
    if (!ctx) return [];
    const q = tagInput.trim().toLowerCase();
    return ctx.tags
      .filter((tg) => !tagIds.includes(tg.id) && (!q || tg.name.toLowerCase().includes(q)))
      .slice(0, 10);
  }, [ctx, tagIds, tagInput]);

  const handleAddOrCreateTag = async () => {
    const clean = tagInput.trim().replace(/^#/, "");
    if (!clean || !spaceId || !ctx) return;
    const existing = ctx.tags.find((t) => t.name.toLowerCase() === clean.toLowerCase());
    if (existing) {
      if (!tagIds.includes(existing.id)) setTagIds((prev) => [...prev, existing.id]);
      setTagInput("");
      return;
    }
    try {
      const created = await nativeApi.createTag(spaceId, clean);
      setCtx((prev) =>
        prev
          ? {
              ...prev,
              tags: prev.tags.some((t) => t.id === created.id)
                ? prev.tags
                : [{ ...created, objectCount: 0 }, ...prev.tags],
            }
          : prev,
      );
      setTagIds((prev) => (prev.includes(created.id) ? prev : [...prev, created.id]));
      setTagInput("");
    } catch (err) {
      setFeedback({
        kind: "error",
        message: err instanceof Error ? err.message : "タグ作成に失敗しました。",
      });
    }
  };

  const handleCaptureScreenshotForCover = async () => {
    try {
      const dataUrl = await captureVisibleTabPng(tab?.windowId);
      setCover({ kind: "screenshot", dataUrl });
      setThumbPickerOpen(false);
    } catch (err) {
      setFeedback({
        kind: "error",
        message: err instanceof Error ? err.message : "スクリーンショット取得に失敗しました。",
      });
    }
  };

  const handleCaptureScreenshotForImageMode = async () => {
    try {
      const dataUrl = await captureVisibleTabPng(tab?.windowId);
      setClipImageDataUrl(dataUrl);
      setClipImageUrl(null);
      if (!imageTitle.trim()) {
        setImageTitle(snapshot?.title ? `${snapshot.title} (Screenshot)` : "Screenshot");
      }
    } catch (err) {
      setFeedback({
        kind: "error",
        message: err instanceof Error ? err.message : "スクリーンショット取得に失敗しました。",
      });
    }
  };

  const handleLaunchApp = async () => {
    setLaunching(true);
    setFeedback(null);
    try {
      const ping = await nativeApi.launchApp();
      if (ping.locked) {
        setConn({ kind: "locked" });
        return;
      }
      if (snapshot) {
        await loadContext(snapshot.url, snapshot, null, false, mode, quoteText || undefined, clipImageUrl || undefined);
      } else {
        await initialize();
      }
    } catch (err) {
      setFeedback({
        kind: "error",
        message: err instanceof Error ? err.message : "起動に失敗しました。",
      });
    } finally {
      setLaunching(false);
    }
  };

  const handleSave = async () => {
    if (saving || conn.kind !== "ready" || !spaceId || !snapshot) return;
    setSaving(true);
    setFeedback(null);

    try {
      const relatedObjectIds = relatedObjects.map((r) => r.id);
      const collectionIds = collectionId ? [collectionId] : [];

      if (mode === "weblink") {
        let coverChoice: Record<string, unknown> = { kind: "keep" };
        if (cover.kind === "none") {
          coverChoice = { kind: "none" };
        } else if (cover.kind === "url") {
          coverChoice = { kind: "url", url: cover.url };
        } else if (cover.kind === "screenshot") {
          coverChoice = { kind: "base64", data: cover.dataUrl, filename: "weblink_capture.png" };
        }

        const res = await nativeApi.saveWeblink({
          spaceId,
          existingObjectId: selectedExistingId,
          url: urlValue.trim() || snapshot.url,
          title: title.trim() || snapshot.title || snapshot.siteName,
          description: description.trim(),
          siteName: snapshot.siteName,
          readStatus,
          pinned,
          tagIds,
          collectionIds,
          relatedObjectIds,
          linkToTodayDaily,
          coverChoice,
          faviconUrl: snapshot.faviconUrl,
        });

        await clearDraftSession();
        setSelectedExistingId(res.objectId);
        setFeedback({
          kind: "success",
          message: res.updated
            ? ja
              ? "Webリンクを更新しました"
              : "Updated Weblink"
            : ja
              ? "Webリンクを保存しました"
              : "Saved Weblink",
          objectId: res.objectId,
          spaceId: res.spaceId,
        });
        // Refresh context silently so saved state & existing highlights stay accurate
        void nativeApi.getPageContext(urlValue.trim() || snapshot.url, spaceId).then(setCtx).catch(() => {});
      } else if (mode === "highlight") {
        if (!quoteText.trim()) {
          setFeedback({
            kind: "error",
            message: ja ? "保存する文章を入力または選択してください。" : "Quote text is empty.",
          });
          setSaving(false);
          return;
        }
        const res = await nativeApi.saveHighlight({
          spaceId,
          url: snapshot.url,
          pageTitle: snapshot.title || snapshot.siteName,
          siteName: snapshot.siteName,
          faviconUrl: snapshot.faviconUrl,
          coverImageUrl: snapshot.imageCandidates[0]?.url || null,
          existingWeblinkId: ctx?.existingWeblinks[0]?.id || null,
          quoteText: quoteText.trim(),
          note: note.trim(),
          highlightColor,
          tagIds,
          collectionIds,
          relatedObjectIds,
          linkToTodayDaily,
        });

        await clearDraftSession();
        setNote("");
        setFeedback({
          kind: "success",
          message: res.weblinkCreated
            ? ja
              ? "ハイライトと出典 Webリンクを保存しました"
              : "Saved Highlight & source Weblink"
            : ja
              ? "ハイライトを保存しました"
              : "Saved Highlight",
          objectId: res.objectId,
          spaceId: res.spaceId,
        });
        void nativeApi.getPageContext(snapshot.url, spaceId).then(setCtx).catch(() => {});
      } else {
        // Image Clip -> File object linked to source Weblink
        let imageSource: Record<string, unknown> | null = null;
        if (clipImageDataUrl) {
          imageSource = {
            kind: "base64",
            data: clipImageDataUrl,
            filename: `${(imageTitle.trim() || "screenshot").slice(0, 60)}.png`,
          };
        } else if (clipImageUrl) {
          imageSource = { kind: "url", url: clipImageUrl };
        }
        if (!imageSource) {
          setFeedback({
            kind: "error",
            message: ja
              ? "保存する画像がありません。「画面をスクショ」を押してください。"
              : "No image selected. Capture a screenshot first.",
          });
          setSaving(false);
          return;
        }

        const res = await nativeApi.saveImageClip({
          spaceId,
          url: snapshot.url,
          pageTitle: snapshot.title || snapshot.siteName,
          siteName: snapshot.siteName,
          faviconUrl: snapshot.faviconUrl,
          existingWeblinkId: ctx?.existingWeblinks[0]?.id || null,
          imageSource,
          title: imageTitle.trim() || snapshot.title || "Web Image",
          note: note.trim(),
          tagIds,
          collectionIds,
          relatedObjectIds,
          linkToTodayDaily,
        });

        await clearDraftSession();
        setNote("");
        setFeedback({
          kind: "success",
          message: ja ? "画像をファイルとして保存しました" : "Saved image as File",
          objectId: res.objectId,
          spaceId: res.spaceId,
        });
        void nativeApi.getPageContext(snapshot.url, spaceId).then(setCtx).catch(() => {});
      }
    } catch (err) {
      if (err instanceof ClipperNativeError && err.code === "VAULT_LOCKED") {
        setConn({ kind: "locked" });
      } else if (err instanceof ClipperNativeError && err.code === "APP_NOT_RUNNING") {
        setConn({ kind: "not_running" });
      } else {
        setFeedback({
          kind: "error",
          message: err instanceof Error ? err.message : "保存に失敗しました。",
        });
      }
    } finally {
      setSaving(false);
    }
  };

  const handleDeleteExisting = async () => {
    if (!selectedExistingId || saving) return;
    setSaving(true);
    try {
      await nativeApi.deleteObject(selectedExistingId);
      setSelectedExistingId(null);
      setFeedback({
        kind: "success",
        message: ja ? "ゴミ箱へ移動しました" : "Moved to Trash",
      });
      if (snapshot) {
        await loadContext(snapshot.url, snapshot, spaceId, false, "weblink");
      }
    } catch (err) {
      setFeedback({
        kind: "error",
        message: err instanceof Error ? err.message : "削除に失敗しました。",
      });
    } finally {
      setSaving(false);
    }
  };

  const handleKeyDown = (e: React.KeyboardEvent) => {
    if ((e.ctrlKey || e.metaKey) && e.key === "Enter" && conn.kind === "ready" && !saving) {
      e.preventDefault();
      void handleSave();
    }
  };

  // ==================== NON-READY STATES ====================
  if (conn.kind === "loading") {
    return (
      <div className="clipper-shell">
        <div className="state-card">
          <div className="state-card-icon">
            <Loader2 size={20} className="spin" />
          </div>
          <div className="state-card-title">
            {ja ? "Gapacities に接続中..." : "Connecting to Gapacities..."}
          </div>
        </div>
      </div>
    );
  }

  if (conn.kind === "unsupported") {
    return (
      <div className="clipper-shell">
        <div className="state-card">
          <div className="state-card-icon">
            <Globe size={20} />
          </div>
          <div className="state-card-title">
            {ja ? "このページは保存対象外です" : "Page not supported"}
          </div>
          <div className="state-card-desc">{conn.reason}</div>
        </div>
      </div>
    );
  }

  if (conn.kind === "not_registered") {
    return (
      <div className="clipper-shell">
        <div className="state-card">
          <div className="state-card-icon">
            <AlertCircle size={20} />
          </div>
          <div className="state-card-title">
            {ja ? "ネイティブホストが未登録です" : "Native host not registered"}
          </div>
          <div className="state-card-desc">
            {ja
              ? "Gapacities 本体の「設定 → ブラウザ拡張」を開き、「ネイティブホストを登録・更新」をクリックしてください。"
              : "Open Gapacities Settings → Browser Clipper and click \"Register / Update Native Host\"."}
          </div>
          <button type="button" className="btn btn-primary" onClick={() => void initialize()}>
            <RefreshCw size={13} /> {ja ? "再接続" : "Retry"}
          </button>
        </div>
      </div>
    );
  }

  if (conn.kind === "not_running") {
    return (
      <div className="clipper-shell">
        <div className="state-card">
          <div className="state-card-icon">
            <Play size={20} />
          </div>
          <div className="state-card-title">
            {ja ? "Gapacities が起動していません" : "Gapacities is not running"}
          </div>
          <div className="state-card-desc">
            {ja
              ? "ローカルの暗号化 Vault へ保存するため、Gapacities を起動します。"
              : "Launch Gapacities to save directly into your encrypted local Vault."}
          </div>
          {feedback?.kind === "error" && (
            <div style={{ fontSize: 11.5, color: "var(--danger)" }}>{feedback.message}</div>
          )}
          <button
            type="button"
            className="btn btn-primary"
            disabled={launching}
            onClick={() => void handleLaunchApp()}
          >
            {launching ? <Loader2 size={14} className="spin" /> : <Play size={14} />}
            <span>{ja ? "Gapacities を起動して接続" : "Launch Gapacities"}</span>
          </button>
        </div>
      </div>
    );
  }

  if (conn.kind === "locked") {
    return (
      <div className="clipper-shell">
        <div className="state-card">
          <div className="state-card-icon">
            <Lock size={20} />
          </div>
          <div className="state-card-title">
            {ja ? "Vault がロックされています" : "Vault is locked"}
          </div>
          <div className="state-card-desc">
            {ja
              ? "Gapacities 本体でパスフレーズを解除してから、再接続してください（入力途中の内容は一時保持されます）。"
              : "Unlock your encrypted Vault in Gapacities, then click Retry."}
          </div>
          <div style={{ display: "flex", gap: 8 }}>
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => {
                void nativeApi.focusApp().catch(() => {});
              }}
            >
              <ExternalLink size={13} /> {ja ? "本体でロック解除" : "Open Gapacities"}
            </button>
            <button type="button" className="btn" onClick={() => void initialize()}>
              <RefreshCw size={13} /> {ja ? "再接続" : "Retry"}
            </button>
          </div>
        </div>
      </div>
    );
  }

  if (conn.kind === "error" || !ctx || !snapshot) {
    return (
      <div className="clipper-shell">
        <div className="state-card">
          <div className="state-card-icon">
            <AlertCircle size={20} />
          </div>
          <div className="state-card-title">{ja ? "接続エラー" : "Connection error"}</div>
          <div className="state-card-desc">
            {conn.kind === "error" ? conn.message : "状態を読み込めませんでした。"}
          </div>
          <button type="button" className="btn btn-primary" onClick={() => void initialize()}>
            <RefreshCw size={13} /> {ja ? "再試行" : "Retry"}
          </button>
        </div>
      </div>
    );
  }

  // ==================== READY UI (RAINDROP LAYOUT) ====================
  const activeSpace = ctx.spaces.find((s) => s.id === spaceId) || ctx.spaces[0];
  const isSavedWeblink = Boolean(selectedExistingId);
  const currentThumbPreview =
    cover.kind === "screenshot"
      ? cover.dataUrl
      : cover.kind === "url"
        ? cover.url
        : null;

  const renderClassificationRows = () => (
    <>
      {/* Collection */}
      <div className="form-row">
        <label className="form-label">{ja ? "コレクション" : "Collection"}</label>
        <div className="form-control">
          <select
            className="field-select"
            value={collectionId}
            onChange={(e) => setCollectionId(e.target.value)}
          >
            <option value="">{ja ? "未分類" : "Unsorted"}</option>
            {scopedCollections.map((c) => (
              <option key={c.id} value={c.id}>
                {c.name}
              </option>
            ))}
          </select>
        </div>
      </div>

      {/* Tags (Raindrop-style input + 1-click chips) */}
      <div className="form-row">
        <label className="form-label">{ja ? "タグ" : "Tags"}</label>
        <div className="form-control">
          <div className="tags-input-box">
            {tagIds.map((tid) => {
              const tg = ctx.tags.find((x) => x.id === tid);
              if (!tg) return null;
              return (
                <span key={tid} className="tag-pill-selected">
                  <span className="tag-dot" style={{ background: tg.color }} />
                  <span>{tg.name}</span>
                  <button
                    type="button"
                    className="tag-pill-remove"
                    onClick={() => setTagIds((prev) => prev.filter((x) => x !== tid))}
                  >
                    <X size={11} />
                  </button>
                </span>
              );
            })}
            <input
              type="text"
              className="tags-inline-input"
              value={tagInput}
              onChange={(e) => setTagInput(e.target.value)}
              onKeyDown={(e) => {
                if (e.nativeEvent.isComposing) return;
                if (e.key === "Enter") {
                  e.preventDefault();
                  void handleAddOrCreateTag();
                } else if (e.key === "Backspace" && !tagInput && tagIds.length > 0) {
                  setTagIds((prev) => prev.slice(0, -1));
                }
              }}
              placeholder={ja ? "タグを追加..." : "Add tags..."}
            />
          </div>
          {unselectedSuggestTags.length > 0 && (
            <div className="tag-suggestions">
              {unselectedSuggestTags.map((tg) => (
                <button
                  key={tg.id}
                  type="button"
                  className="tag-suggest-chip"
                  onClick={() => setTagIds((prev) => [...prev, tg.id])}
                >
                  <span className="tag-dot" style={{ background: tg.color }} />
                  <span>{tg.name}</span>
                </button>
              ))}
            </div>
          )}
        </div>
      </div>

      {/* Link to existing objects (non-destructive backlink connection) */}
      <div className="form-row">
        <label className="form-label">{ja ? "関連ノート" : "Link to"}</label>
        <div className="form-control link-picker-wrap" ref={linkPickerRef}>
          <div className="link-chips-row">
            <button
              type="button"
              className={`daily-toggle-chip ${linkToTodayDaily ? "active" : ""}`}
              onClick={() => setLinkToTodayDaily((v) => !v)}
            >
              <Calendar size={11} />
              <span>{ja ? "今日のデイリーノート" : "Today's Daily Note"}</span>
              {linkToTodayDaily && <Check size={11} />}
            </button>
            {relatedObjects.map((rel) => (
              <span key={rel.id} className="tag-pill-selected">
                <Link2 size={10.5} />
                <span style={{ maxWidth: 140, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                  {rel.title}
                </span>
                <button
                  type="button"
                  className="tag-pill-remove"
                  onClick={() => setRelatedObjects((prev) => prev.filter((x) => x.id !== rel.id))}
                >
                  <X size={11} />
                </button>
              </span>
            ))}
          </div>

          <input
            type="text"
            className="field-input"
            value={linkQuery}
            onFocus={() => setLinkDropdownOpen(true)}
            onChange={(e) => {
              setLinkQuery(e.target.value);
              setLinkDropdownOpen(true);
            }}
            placeholder={ja ? "Project・Page 等を検索してリンク..." : "Link to a Project, Page, Concept..."}
          />

          {linkDropdownOpen && (
            <div className="link-dropdown">
              {searchingLinks ? (
                <div style={{ padding: "8px", fontSize: 11.5, color: "var(--text-muted)", display: "flex", alignItems: "center", gap: 6 }}>
                  <Loader2 size={12} className="spin" /> {ja ? "検索中..." : "Searching..."}
                </div>
              ) : linkResults.filter((item) => !relatedObjects.some((r) => r.id === item.id) && item.id !== selectedExistingId).length === 0 ? (
                <div style={{ padding: "8px", fontSize: 11.5, color: "var(--text-muted)" }}>
                  {ja ? "一致するノートがありません" : "No matching objects"}
                </div>
              ) : (
                linkResults
                  .filter(
                    (item) =>
                      !relatedObjects.some((r) => r.id === item.id) &&
                      item.id !== selectedExistingId,
                  )
                  .map((item) => (
                    <button
                      key={item.id}
                      type="button"
                      className="link-dropdown-item"
                      onClick={() => {
                        setRelatedObjects((prev) => [...prev, item]);
                        setLinkQuery("");
                        setLinkDropdownOpen(false);
                      }}
                    >
                      <span className="tag-dot" style={{ background: item.typeColor }} />
                      <span className="link-dropdown-title">{item.title}</span>
                      <span className="link-dropdown-type">{item.typeName}</span>
                    </button>
                  ))
              )}
            </div>
          )}
        </div>
      </div>
    </>
  );

  return (
    <div className="clipper-shell" onKeyDown={handleKeyDown}>
      {/* Top Bar */}
      <header className="clipper-header">
        <div className="space-select-wrap" title={activeSpace?.name}>
          <span className="space-dot" style={{ background: activeSpace?.color || "#2563EB" }} />
          <select
            className="space-select"
            value={spaceId}
            onChange={(e) => {
              const nextSid = e.target.value;
              setSpaceId(nextSid);
              void loadContext(snapshot.url, snapshot, nextSid, true);
            }}
          >
            {ctx.spaces.map((sp) => (
              <option key={sp.id} value={sp.id}>
                {sp.name}
              </option>
            ))}
          </select>
          <ChevronDown size={12} className="space-select-chevron" />
        </div>

        {/* Mode Switcher */}
        <div className="mode-tabs" role="tablist">
          <button
            type="button"
            className={`mode-tab ${mode === "weblink" ? "active" : ""}`}
            onClick={() => setMode("weblink")}
          >
            <Globe size={12} />
            <span>Weblink</span>
            {ctx.existingWeblinks.length > 0 && <span className="saved-dot" />}
          </button>
          <button
            type="button"
            className={`mode-tab ${mode === "highlight" ? "active" : ""}`}
            onClick={() => setMode("highlight")}
          >
            <Quote size={12} />
            <span>{ja ? "ハイライト" : "Highlight"}</span>
          </button>
          <button
            type="button"
            className={`mode-tab ${mode === "image" ? "active" : ""}`}
            onClick={() => setMode("image")}
          >
            <ImageIcon size={12} />
            <span>{ja ? "画像" : "Image"}</span>
          </button>
        </div>

        {/* Saved Actions */}
        <div className="header-actions">
          {isSavedWeblink && (
            <>
              <button
                type="button"
                className="icon-btn"
                title={ja ? "Gapacities で開く" : "Open in Gapacities"}
                onClick={() => void nativeApi.openInApp(spaceId, selectedExistingId)}
              >
                <ExternalLink size={14} />
              </button>
              <button
                type="button"
                className="icon-btn danger"
                title={ja ? "ゴミ箱へ移動" : "Move to Trash"}
                onClick={() => void handleDeleteExisting()}
              >
                <Trash2 size={14} />
              </button>
            </>
          )}
        </div>
      </header>

      {/* Main Content */}
      <main className="clipper-body">
        {mode === "weblink" && (
          <>
            {/* Multiple duplicate selector when >1 matching Weblink exists */}
            {ctx.existingWeblinks.length > 1 && (
              <div style={{ marginBottom: 10 }}>
                <select
                  className="field-select"
                  value={selectedExistingId || ""}
                  onChange={(e) => {
                    const picked = ctx.existingWeblinks.find((w) => w.id === e.target.value);
                    if (picked) applyExistingWeblink(picked, ctx.relatedObjectsMeta);
                  }}
                >
                  {ctx.existingWeblinks.map((w) => (
                    <option key={w.id} value={w.id}>
                      {w.title} ({w.createdAt.slice(0, 10)})
                    </option>
                  ))}
                </select>
              </div>
            )}

            {/* Raindrop Hero: Left Thumbnail + Switcher, Right Title + Description */}
            <div className="raindrop-hero">
              <div className="thumb-box-wrap" ref={thumbWrapRef}>
                <div
                  className="thumb-box"
                  onClick={() => setThumbPickerOpen((v) => !v)}
                  title={ja ? "カバー画像を変更" : "Change cover thumbnail"}
                >
                  {currentThumbPreview ? (
                    <img src={currentThumbPreview} alt="" className="thumb-img" />
                  ) : (
                    <div className="thumb-fallback">
                      {snapshot.faviconUrl ? (
                        <img src={snapshot.faviconUrl} alt="" className="thumb-favicon" />
                      ) : (
                        <Globe size={20} />
                      )}
                      {cover.kind === "keep" && (
                        <span style={{ fontSize: 9.5, fontWeight: 600 }}>
                          {ja ? "保存済" : "Saved"}
                        </span>
                      )}
                    </div>
                  )}
                  <button
                    type="button"
                    className="thumb-switch-btn"
                    onClick={(e) => {
                      e.stopPropagation();
                      setThumbPickerOpen((v) => !v);
                    }}
                  >
                    <ChevronDown size={12} />
                  </button>
                </div>

                {thumbPickerOpen && (
                  <div className="thumb-picker-popover">
                    <div className="thumb-picker-title">
                      {ja ? "カバー画像を選択" : "Choose Cover Image"}
                    </div>
                    <div className="thumb-picker-actions">
                      <button
                        type="button"
                        className="btn btn-sm"
                        style={{ flex: 1 }}
                        onClick={() => void handleCaptureScreenshotForCover()}
                      >
                        <Camera size={12} />
                        <span>{ja ? "画面スクショ" : "Screenshot"}</span>
                      </button>
                      <button
                        type="button"
                        className="btn btn-sm"
                        onClick={() => {
                          setCover({ kind: "none" });
                          setThumbPickerOpen(false);
                        }}
                      >
                        <X size={12} />
                        <span>{ja ? "なし" : "None"}</span>
                      </button>
                    </div>

                    {snapshot.imageCandidates.length > 0 && (
                      <div className="thumb-picker-grid">
                        {snapshot.imageCandidates.map((cand) => (
                          <button
                            key={cand.url}
                            type="button"
                            className={`thumb-cand-btn ${
                              cover.kind === "url" && cover.url === cand.url ? "active" : ""
                            }`}
                            onClick={() => {
                              setCover({ kind: "url", url: cand.url });
                              setThumbPickerOpen(false);
                            }}
                          >
                            <img src={cand.url} alt="" />
                            <span className="thumb-cand-badge">{cand.label}</span>
                          </button>
                        ))}
                      </div>
                    )}
                  </div>
                )}
              </div>

              <div className="hero-fields">
                <textarea
                  rows={2}
                  className="raindrop-title-input"
                  value={title}
                  onChange={(e) => setTitle(e.target.value)}
                  placeholder={ja ? "タイトルを入力..." : "Title..."}
                />
                <textarea
                  rows={2}
                  className="raindrop-desc-input"
                  value={description}
                  onChange={(e) => setDescription(e.target.value)}
                  placeholder={ja ? "概要・メモを入力..." : "Enter description..."}
                />
              </div>
            </div>

            <div className="form-grid">
              {renderClassificationRows()}

              {/* Status + Pin (Raindrop Favorites) */}
              <div className="form-row">
                <label className="form-label">{ja ? "ステータス" : "Status"}</label>
                <div className="form-control status-pin-row">
                  <div className="status-segmented">
                    {(["Unread", "Reading", "Read"] as const).map((st) => (
                      <button
                        key={st}
                        type="button"
                        className={`status-seg-btn ${readStatus === st ? "active" : ""}`}
                        onClick={() => setReadStatus(st)}
                      >
                        {ja
                          ? st === "Unread"
                            ? "未読"
                            : st === "Reading"
                              ? "読書中"
                              : "既読"
                          : st}
                      </button>
                    ))}
                  </div>
                  <label className="pin-check-label">
                    <input
                      type="checkbox"
                      checked={pinned}
                      onChange={(e) => setPinned(e.target.checked)}
                    />
                    <Star size={12.5} fill={pinned ? "#EAB308" : "none"} color={pinned ? "#EAB308" : "currentColor"} />
                    <span>{ja ? "ピン留め" : "Pin"}</span>
                  </label>
                </div>
              </div>

              {/* URL */}
              <div className="form-row">
                <label className="form-label">URL</label>
                <div className="form-control">
                  <input
                    type="text"
                    className="field-input"
                    style={{ fontFamily: "var(--font-mono)", fontSize: 11.5 }}
                    value={urlValue}
                    onChange={(e) => setUrlValue(e.target.value)}
                  />
                </div>
              </div>
            </div>

            {/* Existing Highlights Accordion when Weblink has child clips */}
            {ctx.existingHighlights.length > 0 && (
              <div className="existing-hl-bar">
                <button
                  type="button"
                  className="existing-hl-toggle"
                  onClick={() => setHighlightsExpanded((v) => !v)}
                >
                  <span>
                    {ja
                      ? `このページのハイライト・クリップ (${ctx.existingHighlights.length}件)`
                      : `Highlights & Clips on this page (${ctx.existingHighlights.length})`}
                  </span>
                  {highlightsExpanded ? <ChevronUp size={14} /> : <ChevronDown size={14} />}
                </button>
                {highlightsExpanded && (
                  <div className="existing-hl-list">
                    {ctx.existingHighlights.map((hl) => (
                      <button
                        key={hl.id}
                        type="button"
                        className="existing-hl-item"
                        style={{
                          borderLeftColor:
                            hl.typeSlug === "highlight"
                              ? highlightHex(hl.highlightColor)
                              : "#64748B",
                        }}
                        onClick={() => void nativeApi.openInApp(spaceId, hl.id)}
                      >
                        {hl.title}
                      </button>
                    ))}
                  </div>
                )}
              </div>
            )}
          </>
        )}

        {mode === "highlight" && (
          <>
            <div className="source-mini-bar">
              <div className="source-mini-left">
                {snapshot.faviconUrl ? (
                  <img src={snapshot.faviconUrl} alt="" style={{ width: 14, height: 14, borderRadius: 3 }} />
                ) : (
                  <Globe size={13} />
                )}
                <span className="source-mini-title">{snapshot.title || snapshot.siteName}</span>
              </div>
              <span
                className={`source-mini-badge ${
                  ctx.existingWeblinks.length > 0 ? "saved" : "auto"
                }`}
              >
                {ctx.existingWeblinks.length > 0
                  ? ja
                    ? "出典: 保存済み ✓"
                    : "Source saved ✓"
                  : ja
                    ? "出典も自動作成"
                    : "Auto-creates Weblink"}
              </span>
            </div>

            <div
              className="quote-box"
              style={{ borderLeftColor: highlightHex(highlightColor) }}
            >
              <textarea
                rows={3}
                className="quote-textarea"
                value={quoteText}
                onChange={(e) => setQuoteText(e.target.value)}
                placeholder={
                  ja
                    ? "ページ上で文章を選択するか、ここに引用文を貼り付け..."
                    : "Select text on the page or paste a quote here..."
                }
              />
            </div>

            <textarea
              rows={2}
              className="note-textarea"
              value={note}
              onChange={(e) => setNote(e.target.value)}
              placeholder={ja ? "自分のメモ・感想を添える（任意）..." : "Add your note (optional)..."}
            />

            <div className="form-grid">
              <div className="form-row">
                <label className="form-label">{ja ? "カラー" : "Color"}</label>
                <div className="form-control color-dots-row">
                  {HIGHLIGHT_COLORS.map((c) => (
                    <button
                      key={c.id}
                      type="button"
                      className={`color-dot-btn ${highlightColor === c.id ? "active" : ""}`}
                      style={{ background: c.hex }}
                      title={c.id}
                      onClick={() => setHighlightColor(c.id)}
                    />
                  ))}
                </div>
              </div>

              {renderClassificationRows()}
            </div>
          </>
        )}

        {mode === "image" && (
          <>
            <div className="source-mini-bar">
              <div className="source-mini-left">
                {snapshot.faviconUrl ? (
                  <img src={snapshot.faviconUrl} alt="" style={{ width: 14, height: 14, borderRadius: 3 }} />
                ) : (
                  <Globe size={13} />
                )}
                <span className="source-mini-title">{snapshot.title || snapshot.siteName}</span>
              </div>
              <span className="source-mini-badge auto">
                {ja ? "File オブジェクト保存" : "Save as File"}
              </span>
            </div>

            <div className="image-clip-preview-box">
              {clipImageDataUrl || clipImageUrl ? (
                <img src={clipImageDataUrl || clipImageUrl || ""} alt="" />
              ) : (
                <div style={{ textAlign: "center", color: "var(--text-muted)", fontSize: 12, padding: 12 }}>
                  <ImageIcon size={24} style={{ opacity: 0.6, marginBottom: 6 }} />
                  <div>
                    {ja
                      ? "ページ上の画像を右クリック、または下のボタンで画面をスクショできます"
                      : "Right-click an image or capture the visible tab below"}
                  </div>
                </div>
              )}
              <button
                type="button"
                className="image-clip-overlay-btn"
                onClick={() => void handleCaptureScreenshotForImageMode()}
              >
                <Camera size={12} />
                <span>{ja ? "画面をスクショ" : "Capture tab"}</span>
              </button>
            </div>

            <div className="form-grid">
              <div className="form-row">
                <label className="form-label">{ja ? "タイトル" : "Title"}</label>
                <div className="form-control">
                  <input
                    type="text"
                    className="field-input"
                    value={imageTitle}
                    onChange={(e) => setImageTitle(e.target.value)}
                    placeholder={ja ? "画像のタイトル..." : "Image title..."}
                  />
                </div>
              </div>

              <div className="form-row">
                <label className="form-label">{ja ? "メモ" : "Note"}</label>
                <div className="form-control">
                  <textarea
                    rows={2}
                    className="note-textarea"
                    style={{ marginBottom: 0 }}
                    value={note}
                    onChange={(e) => setNote(e.target.value)}
                    placeholder={ja ? "メモを添える（任意）..." : "Add a note (optional)..."}
                  />
                </div>
              </div>

              {renderClassificationRows()}
            </div>
          </>
        )}
      </main>

      {/* Feedback Banner */}
      {feedback && (
        <div className={`status-banner ${feedback.kind}`}>
          <span style={{ display: "inline-flex", alignItems: "center", gap: 6, minWidth: 0 }}>
            {feedback.kind === "success" ? <Check size={14} /> : <AlertCircle size={14} />}
            <span style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
              {feedback.message}
            </span>
          </span>
          {feedback.kind === "success" && feedback.objectId && (
            <button
              type="button"
              className="btn btn-sm"
              onClick={() => void nativeApi.openInApp(feedback.spaceId || spaceId, feedback.objectId)}
            >
              <ExternalLink size={11.5} />
              <span>{ja ? "本体で開く" : "Open"}</span>
            </button>
          )}
        </div>
      )}

      {/* Footer */}
      <footer className="clipper-footer">
        <div className="conn-status">
          <span className="conn-dot" />
          <span>{ja ? `ローカル接続中 (${activeSpace?.name})` : `Local (${activeSpace?.name})`}</span>
        </div>

        <button
          type="button"
          className="btn btn-primary"
          disabled={saving}
          onClick={() => void handleSave()}
        >
          {saving ? <Loader2 size={14} className="spin" /> : <Check size={14} />}
          <span>
            {mode === "weblink"
              ? isSavedWeblink
                ? ja
                  ? "更新"
                  : "Update"
                : ja
                  ? "保存"
                  : "Save"
              : mode === "highlight"
                ? ja
                  ? "ハイライト保存"
                  : "Save Highlight"
                : ja
                  ? "画像を保存"
                  : "Save Image"}
          </span>
        </button>
      </footer>
    </div>
  );
};
