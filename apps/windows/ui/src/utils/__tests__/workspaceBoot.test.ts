import { describe, expect, it } from "vitest";
import type { SpaceBootstrap } from "../../types/models";
import { shouldResumeInitialSync } from "../workspaceBoot";

describe("resuming initial sync during Windows startup", () => {
  const pending = {
    bootstrap: null,
    pendingInitialSync: true,
    security: { isLocked: false, recoveryMode: false },
  };

  it("opens pairing controls when an unlocked vault is still waiting for its first workspace", () => {
    expect(shouldResumeInitialSync(pending)).toBe(true);
  });

  it("preserves the boot paths for a locked, recovering, or loaded vault", () => {
    expect(shouldResumeInitialSync({ ...pending, security: { ...pending.security, isLocked: true } })).toBe(false);
    expect(shouldResumeInitialSync({ ...pending, security: { ...pending.security, recoveryMode: true } })).toBe(false);
    expect(shouldResumeInitialSync({ ...pending, bootstrap: {} as SpaceBootstrap })).toBe(false);
    expect(shouldResumeInitialSync({ ...pending, pendingInitialSync: false })).toBe(false);
  });
});
