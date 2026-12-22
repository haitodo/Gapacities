import { afterEach, describe, expect, it, vi } from "vitest";
import { createWindowCloseHandler, enqueueObjectSave, registerFlushHandler } from "../flushRegistry";

const unregister: Array<() => void> = [];

function setup() {
  const destroy = vi.fn(async () => {});
  const warn = vi.fn();
  const preventDefault = vi.fn();
  const handler = createWindowCloseHandler(destroy, warn);
  return { destroy, warn, preventDefault, close: () => handler({ preventDefault }) };
}

afterEach(() => {
  for (const dispose of unregister.splice(0)) dispose();
  vi.useRealTimers();
});

describe("Windows close guard", () => {
  it("prevents every native close request and only destroys once after writes finish", async () => {
    const { close, destroy, warn, preventDefault } = setup();
    let release!: () => void;
    const write = new Promise<void>((resolve) => { release = resolve; });
    const flush = vi.fn(() => enqueueObjectSave("editor", () => write));
    unregister.push(registerFlushHandler("editor", flush));
    const first = close();
    await close();
    expect(preventDefault).toHaveBeenCalledTimes(2);
    expect(destroy).not.toHaveBeenCalled();
    release();
    await first;
    expect(flush).toHaveBeenCalledTimes(1);
    expect(warn).not.toHaveBeenCalled();
    expect(destroy).toHaveBeenCalledTimes(1);
  });

  it("stays open after a timeout, including when the old write finishes", async () => {
    vi.useFakeTimers();
    const { close, destroy, warn } = setup();
    let release!: () => void;
    const work = new Promise<void>((resolve) => { release = resolve; });
    void enqueueObjectSave("unmounted", () => work);
    const first = close();
    await vi.advanceTimersByTimeAsync(3000);
    await first;
    expect(warn).toHaveBeenCalledTimes(1);
    release();
    await vi.runAllTimersAsync();
    expect(destroy).not.toHaveBeenCalled();
    await close();
    expect(destroy).toHaveBeenCalledTimes(1);
  });

  it("warns on a failed flusher, retries it next time and drains other editors", async () => {
    const { close, destroy, warn } = setup();
    const save = vi.fn(async () => {}).mockRejectedValueOnce(new Error("temporary failure"));
    const other = vi.fn(async () => {});
    unregister.push(registerFlushHandler("object", save), registerFlushHandler("other", other));
    await close();
    expect(warn).toHaveBeenCalledOnce();
    expect(other).toHaveBeenCalledOnce();
    expect(destroy).not.toHaveBeenCalled();
    await close();
    expect(save).toHaveBeenCalledTimes(2);
    expect(destroy).toHaveBeenCalledOnce();
  });

  it("rechecks dirty editors after all writes, including edits typed during the flush", async () => {
    const { close, destroy, warn } = setup();
    let dirty = true;
    const save = vi.fn(async () => { dirty = false; });
    unregister.push(registerFlushHandler("note", save, () => dirty));
    const edit = enqueueObjectSave("work", async () => {
      await Promise.resolve();
      dirty = true;
    });
    await close();
    await edit;
    expect(warn).toHaveBeenCalledOnce();
    expect(destroy).not.toHaveBeenCalled();
    await close();
    expect(destroy).toHaveBeenCalledOnce();
  });

  it("detects a rejected write when the editor has already unmounted", async () => {
    const { close, destroy, warn } = setup();
    const write = enqueueObjectSave("unmounted", async () => { throw new Error("offline"); });
    await close();
    await expect(write).rejects.toThrow("offline");
    expect(warn).toHaveBeenCalledOnce();
    expect(destroy).not.toHaveBeenCalled();
  });
});
