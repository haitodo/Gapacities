import type { PendingContextAction } from "./types";

const MENU_HIGHLIGHT = "gapacities_save_highlight";
const MENU_IMAGE = "gapacities_save_image";
const MENU_WEBLINK = "gapacities_save_weblink";

function registerContextMenus(): void {
  chrome.contextMenus.removeAll(() => {
    chrome.contextMenus.create({
      id: MENU_HIGHLIGHT,
      title: "選択文を Gapacities にハイライト保存",
      contexts: ["selection"],
    });
    chrome.contextMenus.create({
      id: MENU_IMAGE,
      title: "画像を Gapacities に保存",
      contexts: ["image"],
    });
    chrome.contextMenus.create({
      id: MENU_WEBLINK,
      title: "このページを Gapacities に保存",
      contexts: ["page"],
    });
  });
}

chrome.runtime.onInstalled.addListener(() => {
  registerContextMenus();
});

chrome.runtime.onStartup.addListener(() => {
  registerContextMenus();
});

chrome.contextMenus.onClicked.addListener(async (info, tab) => {
  if (!tab?.id) return;
  const pageUrl = info.pageUrl || tab.url || "";

  let pending: PendingContextAction | null = null;
  if (info.menuItemId === MENU_HIGHLIGHT) {
    pending = {
      mode: "highlight",
      tabId: tab.id,
      url: pageUrl,
      selectionText: (info.selectionText || "").trim(),
      createdAt: Date.now(),
    };
  } else if (info.menuItemId === MENU_IMAGE) {
    pending = {
      mode: "image",
      tabId: tab.id,
      url: pageUrl,
      imageUrl: info.srcUrl || "",
      createdAt: Date.now(),
    };
  } else if (info.menuItemId === MENU_WEBLINK) {
    pending = {
      mode: "weblink",
      tabId: tab.id,
      url: pageUrl,
      createdAt: Date.now(),
    };
  }

  if (!pending) return;

  await chrome.storage.session.set({ pendingContext: pending });

  try {
    // Supported in Chrome 127+ and Edge 127+ from user gesture (contextMenus.onClicked)
    await chrome.action.openPopup();
  } catch {
    // Fallback to a compact popup window if openPopup is unavailable
    const popupUrl = chrome.runtime.getURL(`popup.html?tabId=${tab.id}`);
    await chrome.windows.create({
      url: popupUrl,
      type: "popup",
      width: 422,
      height: 640,
      focused: true,
    });
  }
});
