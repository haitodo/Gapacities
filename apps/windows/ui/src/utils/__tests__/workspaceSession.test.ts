import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { WorkspaceTab } from "../../types/models";
import { flushAllPendingSaves, registerFlushHandler } from "../flushRegistry";
import {
  buildWorkspaceSessionPayload,
  createWorkspaceSessionPersister,
  type PersistedWorkspaceSession,
} from "../workspaceSession";

function makeHomeTab(id = "tab_home"): WorkspaceTab {
  return {
    id,
    title: "Home",
    icon: "home",
    color: "#9333EA",
    history: [{ kind: "home" }],
    historyIndex: 0,
  };
}

describe("workspaceSession persister", () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it("flushes pending debounced space/tab changes immediately on flushAllPendingSaves", async () => {
    const saved: PersistedWorkspaceSession[] = [];
    const persister = createWorkspaceSessionPersister({
      save: async (payload) => {
        saved.push(payload);
      },
      canPersist: () => true,
      debounceMs: 800,
      queueKey: "test:workspaceSession:flush",
    });

    const unregister = registerFlushHandler("test:workspaceSession:flush", () => persister.flush());
    try {
      const payload = buildWorkspaceSessionPayload("space_2", "tab_2", true, [makeHomeTab("tab_2")]);
      persister.schedule(payload);

      // Still inside 800ms debounce window — nothing persisted yet
      vi.advanceTimersByTime(200);
      expect(saved).toHaveLength(0);

      // Simulate window close guard flushing all pending saves before destroying the window
      await flushAllPendingSaves(1000);
      expect(saved).toEqual([payload]);

      // Advancing past original debounce timer must NOT trigger a duplicate write
      vi.advanceTimersByTime(1000);
      expect(saved).toHaveLength(1);
    } finally {
      unregister();
      persister.reset();
    }
  });

  it("deduplicates seeded or already-persisted session payloads", async () => {
    const saved: PersistedWorkspaceSession[] = [];
    const persister = createWorkspaceSessionPersister({
      save: async (payload) => {
        saved.push(payload);
      },
      canPersist: () => true,
      debounceMs: 800,
      queueKey: "test:workspaceSession:dedup",
    });

    // Keys in alphabetical order (as serialized from Rust serde_json::Value)
    persister.seedPersisted({
      activeTabId: "tab_1",
      sidebarOpen: true,
      spaceId: "space_2",
      tabs: [
        {
          color: "#9333EA",
          icon: "home",
          id: "tab_1",
          route: { kind: "home" },
          title: "Home",
        },
      ],
    });

    persister.schedule(buildWorkspaceSessionPayload("space_2", "tab_1", true, [makeHomeTab("tab_1")]));
    vi.advanceTimersByTime(1000);
    await persister.flush();
    expect(saved).toHaveLength(0);

    // Switching to another space triggers a write
    const next = buildWorkspaceSessionPayload("space_3", "tab_3", true, [makeHomeTab("tab_3")]);
    persister.schedule(next);
    await persister.flush();
    expect(saved).toEqual([next]);
    persister.reset();
  });

  it("cancels pending writes on reset (vault lock/restore) and retries after save failure", async () => {
    let failNext = true;
    const saved: PersistedWorkspaceSession[] = [];
    const persister = createWorkspaceSessionPersister({
      save: async (payload) => {
        if (failNext) {
          failNext = false;
          throw new Error("temporary DB failure");
        }
        saved.push(payload);
      },
      canPersist: () => true,
      debounceMs: 800,
      queueKey: "test:workspaceSession:retry",
    });

    const p1 = buildWorkspaceSessionPayload("space_2", "tab_2", true, [makeHomeTab("tab_2")]);
    persister.schedule(p1);
    await persister.flush();
    expect(saved).toHaveLength(0);

    // Closing again must retry, even with no intervening user input.
    expect(persister.hasPending()).toBe(true);
    await persister.flush();
    expect(persister.hasPending()).toBe(false);
    expect(saved).toEqual([p1]);

    // Reset before debounce fires drops stale write cleanly
    const p2 = buildWorkspaceSessionPayload("space_3", "tab_3", false, [makeHomeTab("tab_3")]);
    persister.schedule(p2);
    persister.reset();
    vi.advanceTimersByTime(1000);
    await persister.flush();
    expect(saved).toEqual([p1]);
  });

  it("never persists unmaterialized draft_object routes and strips transient sessionKey", () => {
    const tabs: WorkspaceTab[] = [
      {
        id: "tab_draft_from_type",
        title: "Untitled",
        icon: "file-text",
        color: "#2563EB",
        history: [
          { kind: "home" },
          { kind: "object_type", typeId: "type_page" },
          { kind: "draft_object", draftId: "draft_1", typeId: "type_page" },
        ],
        historyIndex: 2,
      },
      {
        id: "tab_only_draft",
        title: "Untitled",
        icon: "file-text",
        history: [{ kind: "draft_object", draftId: "draft_2", typeId: "type_page" }],
        historyIndex: 0,
      },
      {
        id: "tab_promoted",
        title: "Real Note",
        icon: "file-text",
        history: [
          { kind: "object", objectId: "obj_99", sessionKey: "draft_3" },
        ],
        historyIndex: 0,
      },
    ];

    const payload = buildWorkspaceSessionPayload("space_1", "tab_draft_from_type", true, tabs);
    expect(payload.tabs[0].route).toEqual({ kind: "object_type", typeId: "type_page" });
    expect(payload.tabs[1].route).toEqual({ kind: "home" });
    expect(payload.tabs[1].title).toBe("Home");
    expect(payload.tabs[2].route).toEqual({ kind: "object", objectId: "obj_99" });
  });
});
