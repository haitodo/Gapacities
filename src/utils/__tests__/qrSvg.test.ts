import { describe, expect, it } from "vitest";
import { generateQrMatrix, generateQrSvgPath } from "../qrSvg";

describe("qrSvg (ISO/IEC 18004 pure local QR generator)", () => {
  it("generates a valid square QR matrix with 3 finder patterns for compact GAPB3 invite codes", () => {
    const sampleInvite =
      "GAPB3-AQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyAhIiMkJSYnKCkqKywtLi8wMTIzNDU2Nzg5Ojs8PT4_QEFCQ0RFRkdISUpLTE1OT1BRUlNUVVZXWFlaW1xdXl9gYWJjZGVmZ2hpamtsbW5vcHFyc3R1dnd4eXp7fH1-f2h0dHBzOi8vc3luYy5leGFtcGxlLndvcmtlcnMuZGV2";
    const qr = generateQrMatrix(sampleInvite);
    expect((qr.size - 17) % 4).toBe(0);
    expect(qr.modules.length).toBe(qr.size * qr.size);

    const at = (r: number, c: number) => qr.modules[r * qr.size + c];

    // Top-left, top-right, and bottom-left 7x7 finder outer borders & centers must be dark (1)
    expect(at(0, 0)).toBe(1);
    expect(at(3, 3)).toBe(1);
    expect(at(0, qr.size - 1)).toBe(1);
    expect(at(3, qr.size - 4)).toBe(1);
    expect(at(qr.size - 1, 0)).toBe(1);
    expect(at(qr.size - 4, 3)).toBe(1);

    // Dark module invariant at (size - 8, 8)
    expect(at(qr.size - 8, 8)).toBe(1);

    const svg = generateQrSvgPath(sampleInvite, 2);
    expect(svg.viewBoxSize).toBe(qr.size + 4);
    expect(svg.pathD.startsWith("M")).toBe(true);
    expect(svg.pathD.length).toBeGreaterThan(200);

    // Default quiet zone follows ISO/IEC 18004 (4 modules on each side)
    const defaultSvg = generateQrSvgPath(sampleInvite);
    expect(defaultSvg.viewBoxSize).toBe(qr.size + 8);
  });
});
