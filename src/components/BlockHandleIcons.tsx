import React, { useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";

interface SvgIconProps {
  size?: number;
  className?: string;
  style?: React.CSSProperties;
}

/**
 * Authentic Capacities (Phosphor Regular) Plus icon for the left block hover handle.
 */
export const CapacitiesPlusIcon: React.FC<SvgIconProps> = ({ size = 15, className, style }) => (
  <svg
    width={size}
    height={size}
    viewBox="0 0 256 256"
    fill="currentColor"
    aria-hidden="true"
    className={className}
    style={style}
  >
    <path d="M216,128a8.5,8.5,0,0,1-8.5,8.5H136.5v71a8.5,8.5,0,0,1-17,0v-71H48.5a8.5,8.5,0,0,1,0-17h71v-71a8.5,8.5,0,0,1,17,0v71h71A8.5,8.5,0,0,1,216,128Z" />
  </svg>
);

/**
 * Authentic Capacities (Phosphor DotsSixVertical) 2×3 solid micro-dots handle icon.
 */
export const CapacitiesSixDotsIcon: React.FC<SvgIconProps> = ({ size = 15, className, style }) => (
  <svg
    width={size}
    height={size}
    viewBox="0 0 256 256"
    fill="currentColor"
    aria-hidden="true"
    className={className}
    style={style}
  >
    <circle cx="94" cy="60" r="14" />
    <circle cx="162" cy="60" r="14" />
    <circle cx="94" cy="128" r="14" />
    <circle cx="162" cy="128" r="14" />
    <circle cx="94" cy="196" r="14" />
    <circle cx="162" cy="196" r="14" />
  </svg>
);

/** Minimal Capacities "H" hierarchy icon used in Block Context Menu & Bottom Bar. */
export const CapacitiesHierarchyIcon: React.FC<SvgIconProps> = ({ size = 14, className, style }) => (
  <svg
    width={size}
    height={size}
    viewBox="0 0 16 16"
    fill="none"
    stroke="currentColor"
    strokeWidth="1.5"
    strokeLinecap="round"
    strokeLinejoin="round"
    aria-hidden="true"
    className={className}
    style={style}
  >
    <path d="M4 3v10M12 3v10M4 8h8" />
  </svg>
);

/** Minimal Capacities "99" quote mark icon. */
export const CapacitiesQuoteIcon: React.FC<SvgIconProps> = ({ size = 14, className, style }) => (
  <svg
    width={size}
    height={size}
    viewBox="0 0 16 16"
    fill="none"
    stroke="currentColor"
    strokeWidth="1.4"
    strokeLinecap="round"
    strokeLinejoin="round"
    aria-hidden="true"
    className={className}
    style={style}
  >
    <path d="M6.4 7.5a2 2 0 1 1-2-2 2 2 0 0 1 2 2c0 2.3-.9 3.8-2.4 4.5" />
    <path d="M13 7.5a2 2 0 1 1-2-2 2 2 0 0 1 2 2c0 2.3-.9 3.8-2.4 4.5" />
  </svg>
);

/** Minimal solid right-pointing toggle triangle icon matching Capacities. */
export const CapacitiesToggleIcon: React.FC<SvgIconProps> = ({ size = 14, className, style }) => (
  <svg
    width={size}
    height={size}
    viewBox="0 0 16 16"
    fill="currentColor"
    aria-hidden="true"
    className={className}
    style={style}
  >
    <path d="M5.6 3.9a.75.75 0 0 1 1.15-.63l5.1 3.4a.75.75 0 0 1 0 1.25l-5.1 3.4A.75.75 0 0 1 5.6 10.7V3.9Z" />
  </svg>
);

/** Minimal Capacities Group frame icon (4-corner nodes connected by subtle box). */
export const CapacitiesGroupIcon: React.FC<SvgIconProps> = ({ size = 14, className, style }) => (
  <svg
    width={size}
    height={size}
    viewBox="0 0 16 16"
    fill="none"
    stroke="currentColor"
    strokeWidth="1.35"
    strokeLinecap="round"
    strokeLinejoin="round"
    aria-hidden="true"
    className={className}
    style={style}
  >
    <rect x="2.5" y="2.5" width="3" height="3" rx="0.6" />
    <rect x="10.5" y="2.5" width="3" height="3" rx="0.6" />
    <rect x="2.5" y="10.5" width="3" height="3" rx="0.6" />
    <rect x="10.5" y="10.5" width="3" height="3" rx="0.6" />
    <path d="M5.5 4h5M5.5 12h5M4 5.5v5M12 5.5v5" />
  </svg>
);

/** Minimal Capacities Backspace key glyph for the Remove row right-aligned hint. */
export const CapacitiesBackspaceIcon: React.FC<SvgIconProps> = ({ size = 14, className, style }) => (
  <svg
    width={size}
    height={size}
    viewBox="0 0 16 16"
    fill="none"
    stroke="currentColor"
    strokeWidth="1.3"
    strokeLinecap="round"
    strokeLinejoin="round"
    aria-hidden="true"
    className={className}
    style={style}
  >
    <path d="M5.6 3.5H13a1.5 1.5 0 0 1 1.5 1.5v6A1.5 1.5 0 0 1 13 12.5H5.6a1.5 1.5 0 0 1-1.15-.54L1.8 8.76a1.2 1.2 0 0 1 0-1.52l2.65-3.2A1.5 1.5 0 0 1 5.6 3.5Z" />
    <path d="M7.6 6.2 11 9.6M11 6.2 7.6 9.6" />
  </svg>
);

export interface HandleTooltipData {
  anchorRect: DOMRect;
  line1Strong: string;
  line1Rest: string;
  line2Strong: string;
  line2Rest: string;
}

/**
 * Capacities-style two-line dark floating tooltip anchored to the left of the
 * hovered block handle icon (auto-flips above when near the left viewport edge).
 */
export const BlockHandleTooltip: React.FC<{ data: HandleTooltipData | null }> = ({ data }) => {
  const tipRef = useRef<HTMLDivElement | null>(null);
  const [pos, setPos] = useState<{ left: number; top: number; ready: boolean }>({
    left: 0,
    top: 0,
    ready: false,
  });

  useLayoutEffect(() => {
    if (!data || !tipRef.current) return;
    const tipRect = tipRef.current.getBoundingClientRect();
    const gap = 8;
    const margin = 8;
    const vw = window.innerWidth;
    const vh = window.innerHeight;

    let left = data.anchorRect.left - tipRect.width - gap;
    let top = data.anchorRect.top + data.anchorRect.height / 2 - tipRect.height / 2;

    if (left < margin) {
      // Not enough room to the left: place cleanly above the handle
      left = Math.max(margin, Math.min(vw - tipRect.width - margin, data.anchorRect.left));
      top = data.anchorRect.top - tipRect.height - gap;
      if (top < margin) {
        top = data.anchorRect.bottom + gap;
      }
    }

    top = Math.max(margin, Math.min(vh - tipRect.height - margin, top));
    setPos({ left: Math.round(left), top: Math.round(top), ready: true });
  }, [data]);

  if (!data || typeof document === "undefined") return null;

  return createPortal(
    <div
      ref={tipRef}
      className="block-handle-tooltip"
      role="tooltip"
      style={{
        left: pos.left,
        top: pos.top,
        visibility: pos.ready ? "visible" : "hidden",
      }}
    >
      <div className="block-handle-tooltip-line">
        <strong>{data.line1Strong}</strong> {data.line1Rest}
      </div>
      <div className="block-handle-tooltip-line">
        <strong>{data.line2Strong}</strong> {data.line2Rest}
      </div>
    </div>,
    document.body,
  );
};
