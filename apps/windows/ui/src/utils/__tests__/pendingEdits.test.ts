import { describe, expect, it, vi } from "vitest";
import { createWindowCloseHandler, registerFlushHandler } from "../flushRegistry";
import { PendingEdits } from "../pendingEdits";

describe("PendingEdits", () => {
  it("shares a pending blur write with close and only retries after failure", async () => {
    const edits = new PendingEdits<{ name: string }>();
    edits.update({ name: "下書き" });
    let finish!: (success: boolean) => void;
    const write = vi.fn(() => new Promise<boolean>((resolve) => { finish = resolve; }));
    const blur = edits.save(write);
    edits.update({});
    const close = edits.save(write);
    expect(write).toHaveBeenCalledOnce();
    finish(false);
    expect(await Promise.all([blur, close])).toEqual([false, false]);
    const retry = edits.save(write);
    expect(write).toHaveBeenCalledTimes(2);
    finish(true);
    expect(await retry).toBe(true);
  });

  it("allows a new value to be queued while the previous save is pending", async () => {
    const edits = new PendingEdits<{ title: string }>();
    edits.update({ title: "A" });
    const write = vi.fn(async () => true);
    const first = edits.save(write);
    edits.update({ title: "B" });
    const next = edits.save(write);
    await Promise.all([first, next]);
    expect(write).toHaveBeenCalledTimes(2);
  });

  it("only clears unchanged fields when an older write succeeds", () => {
    const edits = new PendingEdits<{ title: string; subtitle: string; properties: object }>();
    edits.update({ title: "first", subtitle: "saved", properties: { rating: 1 } });
    const snapshot = edits.current;
    edits.update({ title: "", properties: { rating: 2 } });
    edits.acknowledge(snapshot);
    expect(edits.current).toEqual({ title: "", properties: { rating: 2 } });
    edits.discard("properties");
    expect(edits.hasPending()).toBe(true);
    edits.acknowledge(edits.current);
    expect(edits.hasPending()).toBe(false);
  });

  it("retries the last edit after a caught save failure when the user closes again", async () => {
    const edits = new PendingEdits<{ title: string }>();
    edits.update({ title: "unsaved draft" });
    const persist = vi.fn(async (_input: object) => {}).mockRejectedValueOnce(new Error("offline"));
    const unregister = registerFlushHandler("form", async () => {
      const snapshot = edits.current;
      try {
        await persist(snapshot);
        edits.acknowledge(snapshot);
      } catch {
        // Local save handlers show the error and leave the form dirty.
      }
    }, edits.hasPending);
    const destroy = vi.fn(async () => {});
    const warn = vi.fn();
    const close = createWindowCloseHandler(destroy, warn);
    try {
      await close({ preventDefault: vi.fn() });
      expect(destroy).not.toHaveBeenCalled();
      expect(warn).toHaveBeenCalledOnce();
      await close({ preventDefault: vi.fn() });
      expect(persist).toHaveBeenNthCalledWith(2, { title: "unsaved draft" });
      expect(destroy).toHaveBeenCalledOnce();
    } finally {
      unregister();
    }
  });
});
