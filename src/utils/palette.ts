import type React from "react";

export type CapacitiesColorKey =
  | "gray"
  | "red"
  | "orange"
  | "amber"
  | "yellow"
  | "lime"
  | "green"
  | "emerald"
  | "teal"
  | "cyan"
  | "sky"
  | "blue"
  | "indigo"
  | "violet"
  | "purple"
  | "fuchsia"
  | "pink"
  | "rose";

export interface PaletteColorOption {
  key: CapacitiesColorKey;
  label: string;
  hex: string;
}

export const CAPACITIES_PALETTE: PaletteColorOption[] = [
  { key: "gray", label: "Gray", hex: "#64748B" },
  { key: "red", label: "Red", hex: "#DC2626" },
  { key: "orange", label: "Orange", hex: "#EA580C" },
  { key: "amber", label: "Amber", hex: "#D97706" },
  { key: "yellow", label: "Yellow", hex: "#CA8A04" },
  { key: "lime", label: "Lime", hex: "#65A30D" },
  { key: "green", label: "Green", hex: "#16A34A" },
  { key: "emerald", label: "Emerald", hex: "#10B981" },
  { key: "teal", label: "Teal", hex: "#0D9488" },
  { key: "cyan", label: "Cyan", hex: "#0891B2" },
  { key: "sky", label: "Sky", hex: "#0EA5E9" },
  { key: "blue", label: "Blue", hex: "#2563EB" },
  { key: "indigo", label: "Indigo", hex: "#4F46E5" },
  { key: "violet", label: "Violet", hex: "#7C3AED" },
  { key: "purple", label: "Purple", hex: "#9333EA" },
  { key: "fuchsia", label: "Fuchsia", hex: "#C026D3" },
  { key: "pink", label: "Pink", hex: "#DB2777" },
  { key: "rose", label: "Rose", hex: "#E11D48" },
];

function hexToRgb(hex: string): [number, number, number] | null {
  const clean = hex.trim().replace(/^#/, "");
  if (clean.length !== 6) return null;
  const n = Number.parseInt(clean, 16);
  if (Number.isNaN(n)) return null;
  return [(n >> 16) & 255, (n >> 8) & 255, n & 255];
}

/**
 * Maps any hex color (stored in SQLite) to the closest of Capacities' 18 OKLCH semantic scales,
 * guaranteeing razor-sharp readability in Light, Light Dimmed, Dark, and Dark Dimmed themes!
 */
export function resolveColorKey(hex?: string | null): CapacitiesColorKey {
  if (!hex) return "gray";
  const lower = hex.trim().toLowerCase();
  const exact = CAPACITIES_PALETTE.find((p) => p.hex.toLowerCase() === lower);
  if (exact) return exact.key;

  const rgb = hexToRgb(lower);
  if (!rgb) return "blue";
  const [r, g, b] = rgb;
  let bestKey: CapacitiesColorKey = "blue";
  let bestDist = Number.POSITIVE_INFINITY;

  for (const opt of CAPACITIES_PALETTE) {
    const oRgb = hexToRgb(opt.hex);
    if (!oRgb) continue;
    const dr = r - oRgb[0];
    const dg = g - oRgb[1];
    const db = b - oRgb[2];
    const dist = dr * dr * 2 + dg * dg * 4 + db * db * 3;
    if (dist < bestDist) {
      bestDist = dist;
      bestKey = opt.key;
    }
  }
  return bestKey;
}

/** High-contrast Capacities Tag Chip style (readable in all 4 themes!) */
export function getTagBadgeStyle(hex?: string | null): React.CSSProperties {
  const key = resolveColorKey(hex);
  return {
    background: `var(--tag-bg-${key})`,
    color: `var(--tag-text-${key})`,
  };
}

/** High-contrast Capacities Object Type badge style (e.g. Weblink / Page pill) */
export function getTypeBadgeStyle(hex?: string | null): React.CSSProperties {
  const key = resolveColorKey(hex);
  return {
    background: `var(--type-bg-${key})`,
    color: `var(--type-text-${key})`,
    borderColor: `color-mix(in oklab, var(--type-border-${key}) 32%, transparent)`,
  };
}

/** High-contrast icon color token for Object Type icons on dark or light surfaces */
export function getTypeIconColor(hex?: string | null): string {
  const key = resolveColorKey(hex);
  return `var(--type-text-${key})`;
}
