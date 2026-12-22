import { describe, expect, it, vi } from "vitest";
import { extractErrorCode, extractErrorMessage } from "../../api/client";
import type { ObjectDetail } from "../../types/models";
import { addDaysYmd, parseYmd, toLocalYmd } from "../dates";
import {
  enqueueObjectSave,
  flushAllPendingSaves,
  getRegisteredFlusherCount,
  notifyObjectUpdated,
  registerFlushHandler,
  subscribeObjectUpdated,
} from "../flushRegistry";
import {
  detectActiveInlineFormats,
  hasRichMarkup,
  RICH_INLINE_TOKEN_RE,
  toggleInlineFormat,
} from "../richText";
import {
  getObjectTypeUiConfig,
  loadUiFontPreset,
  parseEditorPreferences,
  parseHomePreferences,
  resolveObjectTypeUiConfig,
  saveObjectTypeUiConfig,
  saveUiFontPreset,
  UI_FONT_STACKS,
} from "../preferences";
import { createHistory, pushHistory, redoHistory, undoHistory } from "../undoHistory";
import {
  extractHostname,
  isWeblinkAutoFetchEnabled,
  looksLikeStrictHttpUrl,
  looksLikeUrl,
  normalizeDisplayUrl,
  setWeblinkAutoFetchEnabled,
} from "../url";

describe("richText (hasRichMarkup & tokenizer)", () => {
  it("detects italic-only blocks (regression for missing *italic* check)", () => {
    expect(hasRichMarkup("*斜体のみのブロック*")).toBe(true);
    expect(hasRichMarkup("Hello *world*!")).toBe(true);
    const matches = Array.from("Hello *world*!".matchAll(RICH_INLINE_TOKEN_RE)).map((m) => m[0]);
    expect(matches).toEqual(["*world*"]);
  });

  it("detects bold, code, strikethrough, object mentions, URLs, and inline tags", () => {
    expect(hasRichMarkup("**bold**")).toBe(true);
    expect(hasRichMarkup("`inline code`")).toBe(true);
    expect(hasRichMarkup("~~strike~~")).toBe(true);
    expect(hasRichMarkup("See @[[obj_1|Architecture]]")).toBe(true);
    expect(hasRichMarkup("Check https://example.com/docs")).toBe(true);
    expect(hasRichMarkup("Status #設計")).toBe(true);
    expect(hasRichMarkup("#leading_tag")).toBe(true);
  });

  it("returns false for plain text and empty strings", () => {
    expect(hasRichMarkup("")).toBe(false);
    expect(hasRichMarkup("Plain Japanese text 日本語テキスト 123")).toBe(false);
    expect(hasRichMarkup("Single * asterisk without closing")).toBe(false);
    expect(hasRichMarkup("2 * 3 = 6")).toBe(false);
  });

  it("does not misclassify plain text between two italic spans as italic (regression)", () => {
    const text = "*foo* bar *baz*";
    const barStart = text.indexOf("bar");
    const barEnd = barStart + 3;

    // 'bar' sits between two separate italic spans and must NOT be considered italic
    expect(detectActiveInlineFormats(text, barStart, barEnd)).toEqual({
      bold: false,
      italic: false,
      strike: false,
      code: false,
    });

    // Toggling italic on 'bar' must wrap 'bar' without destroying *foo* or *baz*
    const toggled = toggleInlineFormat(text, barStart, barEnd, "italic");
    expect(toggled.content).toBe("*foo* *bar* *baz*");
    expect(toggled.content.slice(toggled.selectionStart, toggled.selectionEnd)).toBe("bar");
  });

  it("supports nested bold + italic detection and unwrapping cleanly", () => {
    const text = "**hello *world*!**";
    const worldStart = text.indexOf("world");
    const worldEnd = worldStart + 5;

    expect(detectActiveInlineFormats(text, worldStart, worldEnd)).toEqual({
      bold: true,
      italic: true,
      strike: false,
      code: false,
    });

    const unwrapped = toggleInlineFormat(text, worldStart, worldEnd, "italic");
    expect(unwrapped.content).toBe("**hello world!**");
    expect(unwrapped.content.slice(unwrapped.selectionStart, unwrapped.selectionEnd)).toBe("world");
  });
});

describe("flushRegistry (pending-save flushing & cross-pane sync)", () => {
  it("flushes all registered handlers and cleans up on unregister", async () => {
    const order: string[] = [];
    const unregA = registerFlushHandler("editor_a", async () => {
      await new Promise((r) => setTimeout(r, 10));
      order.push("a");
    });
    const unregB = registerFlushHandler("title_b", async () => {
      order.push("b");
    });

    expect(getRegisteredFlusherCount()).toBeGreaterThanOrEqual(2);
    await flushAllPendingSaves(1000);
    expect(order).toContain("a");
    expect(order).toContain("b");

    unregA();
    unregB();
    expect(getRegisteredFlusherCount()).toBe(0);
  });

  it("does not throw if a flusher fails and respects timeout", async () => {
    const unregFail = registerFlushHandler("fail_flusher", async () => {
      throw new Error("network error");
    });
    const unregSlow = registerFlushHandler("slow_flusher", async () => {
      await new Promise((r) => setTimeout(r, 500));
    });

    const start = Date.now();
    await expect(flushAllPendingSaves(40)).resolves.toBeUndefined();
    expect(Date.now() - start).toBeLessThan(350);

    unregFail();
    unregSlow();
  });

  it("broadcasts object updates across mounted panes", () => {
    const spy = vi.fn();
    const unsub = subscribeObjectUpdated(spy);
    const fakeDetail = {
      object: { id: "obj_42", revision: 7, title: "Synced" },
      blocks: [],
      backlinks: [],
      outgoingLinks: [],
      references: [],
    } as unknown as ObjectDetail;

    notifyObjectUpdated(fakeDetail);
    expect(spy).toHaveBeenCalledTimes(1);
    expect(spy).toHaveBeenCalledWith(fakeDetail);

    unsub();
    notifyObjectUpdated(fakeDetail);
    expect(spy).toHaveBeenCalledTimes(1);
  });

  it("serializes concurrent saves per objectId and recovers after errors", async () => {
    const events: string[] = [];
    let liveRevision = 1;

    const p1 = enqueueObjectSave("obj_race", async () => {
      const startRev = liveRevision;
      events.push(`save1:start(rev=${startRev})`);
      await new Promise((r) => setTimeout(r, 25));
      liveRevision = startRev + 1;
      events.push(`save1:end(rev=${liveRevision})`);
      return liveRevision;
    });

    const p2 = enqueueObjectSave("obj_race", async () => {
      const startRev = liveRevision;
      events.push(`save2:fail(rev=${startRev})`);
      throw new Error("transient error");
    });

    const p3 = enqueueObjectSave("obj_race", async () => {
      const startRev = liveRevision;
      events.push(`save3:start(rev=${startRev})`);
      liveRevision = startRev + 1;
      events.push(`save3:end(rev=${liveRevision})`);
      return liveRevision;
    });

    const pOther = enqueueObjectSave("obj_other", async () => {
      events.push("other:done");
      return "ok";
    });

    await expect(p1).resolves.toBe(2);
    await expect(p2).rejects.toThrow("transient error");
    await expect(p3).resolves.toBe(3);
    await expect(pOther).resolves.toBe("ok");

    // Same-object writes must run strictly sequentially with fresh revision observed by p3
    const idx1End = events.indexOf("save1:end(rev=2)");
    const idx2Fail = events.indexOf("save2:fail(rev=2)");
    const idx3Start = events.indexOf("save3:start(rev=2)");
    expect(idx1End).toBeGreaterThan(-1);
    expect(idx2Fail).toBeGreaterThan(idx1End);
    expect(idx3Start).toBeGreaterThan(idx2Fail);
  });

  it("waits for in-flight enqueued saves from unmounted editors during flushAllPendingSaves", async () => {
    let completed = false;
    void enqueueObjectSave("obj_unmounted", async () => {
      await new Promise((r) => setTimeout(r, 35));
      completed = true;
    });

    // Even with zero registered flush handlers, flushAllPendingSaves drains active objectSaveQueues
    expect(getRegisteredFlusherCount()).toBe(0);
    await flushAllPendingSaves(500);
    expect(completed).toBe(true);
  });
});

describe("undoHistory (cross-block undo/redo stack)", () => {
  it("supports push, undo, redo, and clears future on new edit", () => {
    let h = createHistory(["A"]);
    h = pushHistory(h, ["A", "B"], { now: 1000 });
    h = pushHistory(h, ["A", "B", "C"], { now: 2000 });

    const u1 = undoHistory(h);
    expect(u1?.present).toEqual(["A", "B"]);
    const u2 = undoHistory(u1!);
    expect(u2?.present).toEqual(["A"]);
    expect(undoHistory(u2!)).toBeNull();

    const r1 = redoHistory(u2!);
    expect(r1?.present).toEqual(["A", "B"]);

    // New edit after undo clears redo branch
    const branched = pushHistory(r1!, ["A", "B", "D"], { now: 3000 });
    expect(branched.future).toEqual([]);
    expect(redoHistory(branched)).toBeNull();
  });

  it("coalesces rapid typing snapshots within coalesceMs", () => {
    let h = createHistory("hello");
    h = pushHistory(h, "hello w", { coalesceMs: 650, now: 1000 });
    h = pushHistory(h, "hello wo", { coalesceMs: 650, now: 1200 });
    h = pushHistory(h, "hello world", { coalesceMs: 650, now: 1400 });

    // Only one undo step back to "hello"
    expect(h.past).toEqual(["hello"]);
    expect(h.present).toBe("hello world");

    // After pause > coalesceMs, a new undo checkpoint is pushed
    h = pushHistory(h, "hello world!", { coalesceMs: 650, now: 2500 });
    expect(h.past).toEqual(["hello", "hello world"]);
  });

  it("enforces maxEntries limit", () => {
    let h = createHistory(0);
    for (let i = 1; i <= 10; i++) {
      h = pushHistory(h, i, { maxEntries: 3, now: i * 1000 });
    }
    expect(h.past).toEqual([7, 8, 9]);
    expect(h.present).toBe(10);
  });

  it("caps continuous typing burst span and separates typing from structural edits", () => {
    let h = createHistory("a");
    // Simulate typing every 400ms (within 650ms coalesceMs) across 6+ seconds
    for (let step = 1; step <= 16; step++) {
      h = pushHistory(h, `a${step}`, {
        coalesceMs: 650,
        maxCoalesceSpanMs: 2000,
        kind: "typing",
        now: step * 400,
      });
    }
    // Must have created periodic checkpoints rather than collapsing 6.4s into 1 entry
    expect(h.past.length).toBeGreaterThanOrEqual(3);

    // A structural edit followed immediately by typing must NOT overwrite the structural checkpoint
    let hs = createHistory("v0");
    hs = pushHistory(hs, "v1_structural", { coalesceMs: 0, kind: "structural", now: 1000 });
    hs = pushHistory(hs, "v2_typed", { coalesceMs: 650, kind: "typing", now: 1100 });
    expect(hs.past).toEqual(["v0", "v1_structural"]);
    expect(hs.present).toBe("v2_typed");
  });
});

describe("dates & url & error utilities", () => {
  it("formats and shifts local YYYY-MM-DD dates consistently", () => {
    const d = new Date(2026, 2, 31, 0, 15, 0); // local 2026-03-31 00:15
    expect(toLocalYmd(d)).toBe("2026-03-31");
    expect(addDaysYmd("2026-03-31", 1)).toBe("2026-04-01");
    expect(addDaysYmd("2026-03-01", -1)).toBe("2026-02-28");
    const parsed = parseYmd("2026-11-23");
    expect(toLocalYmd(parsed)).toBe("2026-11-23");
  });

  it("detects URLs and extracts clean hostnames", () => {
    expect(looksLikeUrl("https://www.rust-lang.org/tools")).toBe(true);
    expect(looksLikeUrl("example.com/path")).toBe(true);
    expect(looksLikeUrl("not a url")).toBe(false);
    expect(looksLikeStrictHttpUrl("https://example.com")).toBe(true);
    expect(looksLikeStrictHttpUrl("example.com")).toBe(false);
    expect(normalizeDisplayUrl("docs.rs/rusqlite")).toBe("https://docs.rs/rusqlite");
    expect(extractHostname("https://www.example.com/a/b")).toBe("example.com");
  });

  it("extracts structured Tauri error codes and messages", () => {
    expect(extractErrorCode({ code: "CONFLICT", message: "Revision mismatch" })).toBe("CONFLICT");
    expect(extractErrorCode("plain string")).toBeUndefined();
    expect(extractErrorMessage({ code: "CONFLICT", message: "Revision mismatch" })).toBe("Revision mismatch");
    expect(extractErrorMessage("raw error")).toBe("raw error");
  });

  it("identifies the attachment to restore in a localized sync error", () => {
    const error = { code: "MISSING_SYNC_ATTACHMENT", message: "fallback", missingAttachment: "1234.gblob" };
    expect(extractErrorMessage(error, "ja")).toContain("変更は送信待ちです");
    expect(extractErrorMessage(error, "en")).toContain("1234.gblob");
    expect(extractErrorMessage(error, "en")).toContain("still queued");
  });

  it("defaults Weblink auto-fetch to OFF (privacy opt-in) and respects explicit toggle", () => {
    const store = new Map<string, string>();
    vi.stubGlobal("localStorage", {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => {
        store.set(k, v);
      },
      removeItem: (k: string) => {
        store.delete(k);
      },
    });
    try {
      expect(isWeblinkAutoFetchEnabled()).toBe(false);
      setWeblinkAutoFetchEnabled(true);
      expect(isWeblinkAutoFetchEnabled()).toBe(true);
      setWeblinkAutoFetchEnabled(false);
      expect(isWeblinkAutoFetchEnabled()).toBe(false);
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("persists UI font preset and falls back to modern default for unknown values", () => {
    const store = new Map<string, string>();
    vi.stubGlobal("localStorage", {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => {
        store.set(k, v);
      },
      removeItem: (k: string) => {
        store.delete(k);
      },
    });
    try {
      expect(loadUiFontPreset()).toBe("modern");
      expect(UI_FONT_STACKS.modern).toContain('"Inter"');
      expect(UI_FONT_STACKS.modern).toContain('"Yu Gothic UI"');
      saveUiFontPreset("ud");
      expect(loadUiFontPreset()).toBe("ud");
      expect(UI_FONT_STACKS.ud).toContain('"BIZ UDPGothic"');
      store.set("gapacities_ui_font_preset", "invalid");
      expect(loadUiFontPreset()).toBe("modern");

      // Partial UI config updates on weblink preserve default coverFit="contain"
      const savedWeblinkCfg = saveObjectTypeUiConfig(
        "type_weblink_test",
        { defaultWideLayout: true },
        "weblink",
      );
      expect(savedWeblinkCfg.coverFit).toBe("contain");
      expect(getObjectTypeUiConfig("type_weblink_test", "weblink").coverFit).toBe("contain");
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("hydrates DB-backed ObjectType uiConfig and safely parses app_settings payloads", () => {
    const dbPreferred = resolveObjectTypeUiConfig({
      id: "ot_book",
      slug: "book",
      uiConfig: { defaultView: "table", cardSize: "lg", cardShowExcerpt: false },
    });
    expect(dbPreferred.defaultView).toBe("table");
    expect(dbPreferred.cardSize).toBe("lg");
    expect(dbPreferred.cardShowExcerpt).toBe(false);
    expect(dbPreferred.coverFit).toBe("cover");

    const weblinkDefault = resolveObjectTypeUiConfig({
      id: "ot_wl_fresh",
      slug: "weblink",
      uiConfig: {},
    });
    expect(weblinkDefault.coverFit).toBe("contain");

    const dailyWithTemplates = resolveObjectTypeUiConfig({
      id: "ot_daily",
      slug: "daily_note",
      uiConfig: {
        autoApplyDailyTemplate: true,
        weekdayTemplateIds: { "1": "tpl_mon", "5": "tpl_fri" },
      },
    });
    expect(dailyWithTemplates.autoApplyDailyTemplate).toBe(true);
    expect(dailyWithTemplates.weekdayTemplateIds).toEqual({
      "1": "tpl_mon",
      "5": "tpl_fri",
    });

    const editor = parseEditorPreferences({ disableSpellcheck: true, compactBacklinks: "bad" });
    expect(editor.disableSpellcheck).toBe(true);
    expect(editor.compactBacklinks).toBe(false);
    expect(editor.showInlineTypeIcons).toBe(true);

    const home = parseHomePreferences({
      startupView: "pinned",
      heatmapColor: "emerald",
      heatmapMode: "invalid",
      heatmapRangeMode: "year",
      recentTab: "updated",
      recentViewMode: "list",
    });
    expect(home.startupView).toBe("pinned");
    expect(home.heatmapColor).toBe("emerald");
    expect(home.heatmapMode).toBe("all");
    expect(home.heatmapRangeMode).toBe("year");
    expect(home.recentTab).toBe("updated");
    expect(home.recentViewMode).toBe("list");

    const homeFallback = parseHomePreferences({ heatmapRangeMode: "bad" });
    expect(homeFallback.heatmapRangeMode).toBe("rolling");
  });
});
