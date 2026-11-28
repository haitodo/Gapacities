import type {
  DraftSessionState,
  LinkTargetItem,
  NativeWireResponse,
  PageContextResponse,
  PageSnapshot,
  PendingContextAction,
  PingResponse,
} from "./types";

export const NATIVE_HOST_NAME = "io.gapacities.clipper";
const DRAFT_TTL_MS = 10 * 60 * 1000; // 10 minutes
const PENDING_TTL_MS = 30 * 1000; // 30 seconds

export class ClipperNativeError extends Error {
  code: string;
  constructor(code: string, message: string) {
    super(message);
    this.code = code;
  }
}

export async function sendNativeRequest<T>(payload: Record<string, unknown>): Promise<T> {
  return new Promise<T>((resolve, reject) => {
    chrome.runtime.sendNativeMessage(NATIVE_HOST_NAME, payload, (response: NativeWireResponse<T>) => {
      const lastErr = chrome.runtime.lastError;
      if (lastErr) {
        const msg = lastErr.message || "Native Messaging Host に接続できません。";
        const isNotRegistered =
          /not found|forbidden|specified native messaging host|access/i.test(msg);
        reject(
          new ClipperNativeError(
            isNotRegistered ? "HOST_NOT_REGISTERED" : "NATIVE_ERROR",
            msg,
          ),
        );
        return;
      }
      if (!response) {
        reject(new ClipperNativeError("EMPTY_RESPONSE", "本体から応答がありませんでした。"));
        return;
      }
      if (!response.ok) {
        reject(
          new ClipperNativeError(
            response.errorCode || "ERROR",
            response.error || "操作に失敗しました。",
          ),
        );
        return;
      }
      resolve(response.data as T);
    });
  });
}

export const nativeApi = {
  ping: () => sendNativeRequest<PingResponse>({ op: "ping" }),
  launchApp: () => sendNativeRequest<PingResponse>({ op: "launch_app" }),
  focusApp: () => sendNativeRequest<{ focused: boolean }>({ op: "focus_app" }),
  getPageContext: (url: string, spaceId?: string | null) =>
    sendNativeRequest<PageContextResponse>({
      op: "get_page_context",
      url,
      ...(spaceId ? { spaceId } : {}),
    }),
  searchLinkTargets: (spaceId: string, query: string) =>
    sendNativeRequest<{ items: LinkTargetItem[] }>({
      op: "search_link_targets",
      spaceId,
      query,
    }),
  createTag: (spaceId: string, name: string, color?: string) =>
    sendNativeRequest<{ id: string; name: string; color: string; pinned: boolean; created: boolean }>({
      op: "create_tag",
      spaceId,
      name,
      ...(color ? { color } : {}),
    }),
  saveWeblink: (payload: Record<string, unknown>) =>
    sendNativeRequest<{ objectId: string; spaceId: string; title: string; updated: boolean }>({
      op: "save_weblink",
      ...payload,
    }),
  saveHighlight: (payload: Record<string, unknown>) =>
    sendNativeRequest<{
      objectId: string;
      sourceWeblinkId: string;
      weblinkCreated: boolean;
      spaceId: string;
      title: string;
    }>({
      op: "save_highlight",
      ...payload,
    }),
  saveImageClip: (payload: Record<string, unknown>) =>
    sendNativeRequest<{
      objectId: string;
      sourceWeblinkId: string;
      spaceId: string;
      title: string;
    }>({
      op: "save_image_clip",
      ...payload,
    }),
  deleteObject: (objectId: string) =>
    sendNativeRequest<{ deleted: boolean; objectId: string }>({
      op: "delete_object",
      objectId,
    }),
  openInApp: (spaceId?: string | null, objectId?: string | null) =>
    sendNativeRequest<{ opened: boolean }>({
      op: "open_in_app",
      ...(spaceId ? { spaceId } : {}),
      ...(objectId ? { objectId } : {}),
    }),
};

export async function resolveActiveTab(): Promise<chrome.tabs.Tab | null> {
  const params = new URLSearchParams(window.location.search);
  const explicitTabId = Number(params.get("tabId") || "0");
  if (explicitTabId > 0) {
    try {
      return await chrome.tabs.get(explicitTabId);
    } catch {
      // fall through
    }
  }
  const tabs = await chrome.tabs.query({ active: true, currentWindow: true });
  return tabs[0] ?? null;
}

export async function consumePendingContext(tabId: number): Promise<PendingContextAction | null> {
  try {
    const res = await chrome.storage.session.get("pendingContext");
    const pending = res.pendingContext as PendingContextAction | undefined;
    if (!pending) return null;
    await chrome.storage.session.remove("pendingContext");
    if (Date.now() - pending.createdAt > PENDING_TTL_MS) return null;
    if (pending.tabId !== tabId) return null;
    return pending;
  } catch {
    return null;
  }
}

export async function saveDraftSession(draft: DraftSessionState): Promise<void> {
  try {
    await chrome.storage.session.set({ clipperDraft: draft });
  } catch {
    // ignore
  }
}

export async function loadDraftSession(url: string): Promise<DraftSessionState | null> {
  try {
    const res = await chrome.storage.session.get("clipperDraft");
    const draft = res.clipperDraft as DraftSessionState | undefined;
    if (!draft) return null;
    if (Date.now() - draft.savedAt > DRAFT_TTL_MS) {
      await chrome.storage.session.remove("clipperDraft");
      return null;
    }
    if (draft.url !== url) return null;
    return draft;
  } catch {
    return null;
  }
}

export async function clearDraftSession(): Promise<void> {
  try {
    await chrome.storage.session.remove("clipperDraft");
  } catch {
    // ignore
  }
}

export async function extractPageSnapshot(tab: chrome.tabs.Tab): Promise<PageSnapshot> {
  const rawUrl = tab.url || "";
  const isHttp = /^https?:\/\//i.test(rawUrl);
  const fallbackHost = (() => {
    try {
      return new URL(rawUrl).hostname.replace(/^www\./i, "");
    } catch {
      return "";
    }
  })();

  if (!isHttp || !tab.id) {
    return {
      url: rawUrl,
      title: tab.title || fallbackHost || "",
      description: "",
      siteName: fallbackHost,
      selectionText: "",
      faviconUrl: tab.favIconUrl && /^https?:\/\//i.test(tab.favIconUrl) ? tab.favIconUrl : null,
      imageCandidates: [],
      supported: false,
    };
  }

  try {
    const results = await chrome.scripting.executeScript({
      target: { tabId: tab.id },
      func: () => {
        const resolveUrl = (raw: string | null | undefined): string | null => {
          const s = (raw || "").trim();
          if (!s || s.startsWith("data:") || s.startsWith("javascript:") || s.startsWith("blob:")) {
            return null;
          }
          try {
            const u = new URL(s, location.href);
            return u.protocol === "http:" || u.protocol === "https:" ? u.href : null;
          } catch {
            return null;
          }
        };

        const pickMeta = (selectors: string[]): string => {
          for (const sel of selectors) {
            const el = document.querySelector(sel);
            const content = el?.getAttribute("content")?.trim();
            if (content) return content;
          }
          return "";
        };

        const title =
          pickMeta([
            'meta[property="og:title"]',
            'meta[name="twitter:title"]',
          ]) ||
          document.title?.trim() ||
          "";

        const description = pickMeta([
          'meta[property="og:description"]',
          'meta[name="twitter:description"]',
          'meta[name="description"]',
        ]);

        const siteName =
          pickMeta([
            'meta[property="og:site_name"]',
            'meta[name="application-name"]',
          ]) || location.hostname.replace(/^www\./i, "");

        const selectionText = (window.getSelection?.()?.toString() || "").trim();

        // Best raster favicon
        let faviconUrl: string | null = null;
        const linkEls = Array.from(document.querySelectorAll('link[rel*="icon"]'));
        for (const el of linkEls) {
          const href = el.getAttribute("href") || "";
          const type = (el.getAttribute("type") || "").toLowerCase();
          if (href.toLowerCase().includes(".svg") || type === "image/svg+xml") continue;
          const resolved = resolveUrl(href);
          if (resolved) {
            faviconUrl = resolved;
            break;
          }
        }
        if (!faviconUrl) {
          faviconUrl = resolveUrl("/favicon.ico");
        }

        // Gather OGP + largest visible page images for Raindrop-style thumbnail switcher
        const seen = new Set<string>();
        const imageCandidates: Array<{ url: string; label: string; width?: number; height?: number }> = [];
        const addCand = (raw: string | null | undefined, label: string, width?: number, height?: number) => {
          const u = resolveUrl(raw);
          if (!u || seen.has(u)) return;
          if (/\.svg(\?|$)/i.test(u)) return;
          seen.add(u);
          imageCandidates.push({ url: u, label, width, height });
        };

        addCand(pickMeta(['meta[property="og:image:secure_url"]', 'meta[property="og:image"]']), "OGP");
        addCand(pickMeta(['meta[name="twitter:image"]', 'meta[property="twitter:image"]']), "Twitter");

        const imgs = Array.from(document.querySelectorAll("img"))
          .map((img) => ({
            src: img.currentSrc || img.src || "",
            w: img.naturalWidth || img.width || 0,
            h: img.naturalHeight || img.height || 0,
            alt: (img.alt || "").trim(),
          }))
          .filter((im) => im.src && im.w >= 160 && im.h >= 100)
          .sort((a, b) => b.w * b.h - a.w * a.h)
          .slice(0, 6);

        for (let i = 0; i < imgs.length; i++) {
          const im = imgs[i];
          addCand(im.src, im.alt ? im.alt.slice(0, 28) : `Image ${i + 1}`, im.w, im.h);
        }

        return {
          url: location.href,
          title,
          description,
          siteName,
          selectionText,
          faviconUrl,
          imageCandidates: imageCandidates.slice(0, 8),
          supported: true,
        };
      },
    });

    const snap = results?.[0]?.result as PageSnapshot | undefined;
    if (snap) {
      if (!snap.faviconUrl && tab.favIconUrl && /^https?:\/\//i.test(tab.favIconUrl)) {
        snap.faviconUrl = tab.favIconUrl;
      }
      return snap;
    }
  } catch {
    // Restricted page (e.g. Chrome Web Store or PDF viewer) — still allow saving basic Weblink!
  }

  return {
    url: rawUrl,
    title: tab.title || fallbackHost,
    description: "",
    siteName: fallbackHost,
    selectionText: "",
    faviconUrl: tab.favIconUrl && /^https?:\/\//i.test(tab.favIconUrl) ? tab.favIconUrl : null,
    imageCandidates: [],
    supported: true,
  };
}

export async function captureVisibleTabPng(windowId?: number): Promise<string> {
  return new Promise<string>((resolve, reject) => {
    chrome.tabs.captureVisibleTab(
      windowId ?? chrome.windows.WINDOW_ID_CURRENT,
      { format: "png" },
      (dataUrl) => {
        if (chrome.runtime.lastError || !dataUrl) {
          reject(
            new Error(
              chrome.runtime.lastError?.message || "画面スクリーンショットを取得できませんでした。",
            ),
          );
          return;
        }
        resolve(dataUrl);
      },
    );
  });
}
