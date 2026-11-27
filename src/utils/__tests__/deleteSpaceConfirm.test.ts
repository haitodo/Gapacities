import { describe, expect, it } from "vitest";
import { isSpaceDeleteConfirmationMatched } from "../../components/DeleteSpaceConfirmModal";

describe("isSpaceDeleteConfirmationMatched", () => {
  it("requires an exact, case-sensitive match against the space name", () => {
    expect(isSpaceDeleteConfirmationMatched("My Studio", "My Studio")).toBe(true);
    expect(isSpaceDeleteConfirmationMatched("my studio", "My Studio")).toBe(false);
    expect(isSpaceDeleteConfirmationMatched(" My Studio", "My Studio")).toBe(false);
    expect(isSpaceDeleteConfirmationMatched("My Studio ", "My Studio")).toBe(false);
    expect(isSpaceDeleteConfirmationMatched("My", "My Studio")).toBe(false);
    expect(isSpaceDeleteConfirmationMatched("", "My Studio")).toBe(false);
  });

  it("handles Japanese, symbols, and empty target names safely", () => {
    expect(isSpaceDeleteConfirmationMatched("研究開発・メモ 2026", "研究開発・メモ 2026")).toBe(
      true,
    );
    expect(isSpaceDeleteConfirmationMatched("研究開発・メモ 2025", "研究開発・メモ 2026")).toBe(
      false,
    );
    expect(isSpaceDeleteConfirmationMatched("", "")).toBe(false);
  });
});
