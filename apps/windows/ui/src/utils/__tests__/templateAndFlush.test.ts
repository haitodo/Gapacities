import { describe, expect, it } from "vitest";
import { enqueueObjectSave, flushAllPendingSaves } from "../flushRegistry";
import {
  hasExpandableTemplateVariables,
  resolveRelativeDateToken,
  resolveTemplateBlocksPreview,
  resolveTemplateVariables,
} from "../templateVars";

describe("flushRegistry enqueueObjectSave", () => {
  it("keeps a later edit behind an already running save, even if that save fails", async () => {
    const order: string[] = [];
    let release!: () => void;
    const gate = new Promise<void>((resolve) => { release = resolve; });
    let started!: () => void;
    const running = new Promise<void>((resolve) => { started = resolve; });
    const first = enqueueObjectSave("in-flight", async () => {
      started();
      await gate;
      order.push("first");
      throw new Error("failed");
    });
    await running;
    const second = enqueueObjectSave("in-flight", async () => {
      order.push("second");
    });
    release();
    await expect(first).rejects.toThrow("failed");
    await second;
    expect(order).toEqual(["first", "second"]);
  });

  it("serializes saves for the same key in FIFO order", async () => {
    const order: number[] = [];
    const p1 = enqueueObjectSave("tpl:fifo_test", async () => {
      await new Promise((r) => setTimeout(r, 15));
      order.push(1);
      return "first";
    });
    const p2 = enqueueObjectSave("tpl:fifo_test", async () => {
      order.push(2);
      return "second";
    });

    const [r1, r2] = await Promise.all([p1, p2]);
    expect(r1).toBe("first");
    expect(r2).toBe("second");
    expect(order).toEqual([1, 2]);
  });

  it("never self-deadlocks when a queued callback re-entrantly enqueues on the same key", async () => {
    let innerCompleted = false;
    const outerPromise = enqueueObjectSave("tpl:reentrant_test", async () => {
      const innerResult = await enqueueObjectSave("tpl:reentrant_test", async () => {
        innerCompleted = true;
        return 42;
      });
      return innerResult + 1;
    });

    const result = await Promise.race([
      outerPromise,
      new Promise<number>((_, reject) =>
        setTimeout(() => reject(new Error("Deadlocked on re-entrant enqueueObjectSave")), 300),
      ),
    ]);

    expect(innerCompleted).toBe(true);
    expect(result).toBe(43);
    await flushAllPendingSaves(300);
  });
});

describe("templateVars client-side expansion engine", () => {
  const fixedNow = new Date(2026, 10, 26, 16, 47, 9); // 2026-11-26 (Thu) 16:47:09

  it("expands standard and custom formatted variables in Japanese and English", () => {
    expect(resolveTemplateVariables("定例 {{date}} {{time}}", "ja", fixedNow)).toBe(
      "定例 2026-11-26 16:47",
    );
    expect(
      resolveTemplateVariables("{{date:YYYY/MM/DD (ddd)}}", "ja", fixedNow),
    ).toBe("2026/11/26 (木)");
    expect(
      resolveTemplateVariables("{{date:YYYY年M月D日 (dddd)}}", "ja", fixedNow),
    ).toBe("2026年11月26日 (木曜日)");
    expect(
      resolveTemplateVariables("{date:MMM D, YYYY (ddd) [Standup]}", "en", fixedNow),
    ).toBe("Nov 26, 2026 (Thu) Standup");
    expect(
      resolveTemplateVariables(
        "{{yesterday}} / {{tomorrow:MM/DD (ddd)}} / {{week}} / {{month}} / {{year}}",
        "ja",
        fixedNow,
      ),
    ).toBe("2026-11-25 / 11/27 (金) / 2026-W48 / 2026-11 / 2026");
  });

  it("leaves unknown braces untouched and detects expandable tokens accurately", () => {
    expect(resolveTemplateVariables("Code {foo} and {{unknown_var}}", "ja", fixedNow)).toBe(
      "Code {foo} and {{unknown_var}}",
    );
    expect(hasExpandableTemplateVariables("Plain title", "ja")).toBe(false);
    expect(hasExpandableTemplateVariables("{unknown}", "ja")).toBe(false);
    expect(hasExpandableTemplateVariables("MTG {{date}}", "ja")).toBe(true);
  });

  it("resolves relative date presets including month-end clamping", () => {
    expect(resolveRelativeDateToken("$today", fixedNow)).toBe("2026-11-26");
    expect(resolveRelativeDateToken("$tomorrow", fixedNow)).toBe("2026-11-27");
    expect(resolveRelativeDateToken("$yesterday", fixedNow)).toBe("2026-11-25");
    expect(resolveRelativeDateToken("$next_week", fixedNow)).toBe("2026-12-03");

    const jan31 = new Date(2026, 0, 31, 9, 0, 0);
    expect(resolveRelativeDateToken("$next_month", jan31)).toBe("2026-02-28");
  });

  it("expands block previews while isolating code blocks and clearing stale rich AST", () => {
    const preview = resolveTemplateBlocksPreview(
      [
        {
          blockType: "heading2",
          content: "**アジェンダ {{date}}**",
          props: { rich: [{ type: "text", text: "アジェンダ {{date}}" }] },
        },
        {
          blockType: "code",
          content: "const tpl = '{{date}}';",
          props: { language: "typescript" },
        },
        {
          blockType: "todo",
          content: "振り返り {{weekday}}",
          props: { dueDate: "$tomorrow", checked: false },
        },
      ],
      "ja",
      fixedNow,
    );

    expect(preview[0].content).toBe("**アジェンダ 2026-11-26**");
    expect(preview[0].props.rich).toBeUndefined();
    expect(preview[1].content).toBe("const tpl = '{{date}}';");
    expect(preview[2].content).toBe("振り返り 木");
    expect(preview[2].props.dueDate).toBe("2026-11-27");
  });
});
