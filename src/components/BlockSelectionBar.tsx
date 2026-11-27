import React, { useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import {
  ArrowDown,
  ArrowUp,
  Check,
  CheckSquare,
  ChevronDown,
  Code2,
  Copy,
  FileText,
  Heading1,
  Heading2,
  Heading3,
  Heading4,
  Lightbulb,
  List,
  ListOrdered,
  Maximize2,
  Trash2,
  Type,
  X,
} from "lucide-react";
import { useI18n } from "../i18n";
import type { BlockType } from "../types/models";
import { countSelectedBlockStats, type BlockLike } from "../utils/blockDnd";
import type { BlockWidthMode } from "./BlockContextMenu";
import {
  CapacitiesGroupIcon,
  CapacitiesHierarchyIcon,
  CapacitiesQuoteIcon,
  CapacitiesToggleIcon,
} from "./BlockHandleIcons";

type BarPopoverKind = "hierarchy" | "list" | "width";

const NON_TEXT_BLOCK_TYPES: Set<BlockType> = new Set(["image", "attachment", "object_ref", "divider", "table"]);

export interface BlockSelectionBarProps {
  containerEl: HTMLElement | null;
  selectedBlocks: BlockLike[];
  canMoveUp: boolean;
  canMoveDown: boolean;
  onSetBlockType: (type: BlockType) => void;
  onToggleBlockType: (type: "todo" | "quote" | "toggle") => void;
  onSetWidth: (width: BlockWidthMode) => void;
  onMoveUp: () => void;
  onMoveDown: () => void;
  onGroup: () => void;
  onCopyPlain: () => void;
  onDuplicate: () => void;
  onDelete: () => void;
  onClearSelection: () => void;
}

/**
 * Authentic Capacities bottom floating action rail (`panel-chrome-rail-bottom`)
 * displayed whenever one or more blocks are selected via the 6-dot handle or Ctrl+Shift+Click.
 */
export const BlockSelectionBar: React.FC<BlockSelectionBarProps> = ({
  containerEl,
  selectedBlocks,
  canMoveUp,
  canMoveDown,
  onSetBlockType,
  onToggleBlockType,
  onSetWidth,
  onMoveUp,
  onMoveDown,
  onGroup,
  onCopyPlain,
  onDuplicate,
  onDelete,
  onClearSelection,
}) => {
  const { lang, t } = useI18n();
  const railRef = useRef<HTMLDivElement | null>(null);
  const [openPopover, setOpenPopover] = useState<BarPopoverKind | null>(null);
  const [railBounds, setRailBounds] = useState<{ left: number; width: number; bottom: number } | null>(
    null,
  );

  const primaryBlock = selectedBlocks[0];
  const hasAnyTextBlock = selectedBlocks.some((b) => !NON_TEXT_BLOCK_TYPES.has(b.blockType));
  const stats = countSelectedBlockStats(selectedBlocks);

  // Align the bottom floating rail cleanly to the active editor scroll container
  useLayoutEffect(() => {
    const syncBounds = () => {
      if (containerEl && containerEl.isConnected) {
        const rect = containerEl.getBoundingClientRect();
        setRailBounds({
          left: Math.round(rect.left),
          width: Math.round(rect.width),
          bottom: Math.max(12, Math.round(window.innerHeight - rect.bottom) + 14),
        });
      } else {
        setRailBounds({
          left: 0,
          width: window.innerWidth,
          bottom: 14,
        });
      }
    };
    syncBounds();
    window.addEventListener("resize", syncBounds);
    let ro: ResizeObserver | null = null;
    if (containerEl && typeof ResizeObserver !== "undefined") {
      ro = new ResizeObserver(syncBounds);
      ro.observe(containerEl);
    }
    return () => {
      window.removeEventListener("resize", syncBounds);
      ro?.disconnect();
    };
  }, [containerEl]);

  // Close internal dropdown popover on outside pointerdown
  useEffect(() => {
    if (!openPopover) return;
    const onPointerDown = (e: PointerEvent) => {
      if (railRef.current?.contains(e.target as Node)) return;
      setOpenPopover(null);
    };
    document.addEventListener("pointerdown", onPointerDown, true);
    return () => document.removeEventListener("pointerdown", onPointerDown, true);
  }, [openPopover]);

  if (!primaryBlock || typeof document === "undefined") return null;

  const currentWidth = ((primaryBlock.props.width as BlockWidthMode) || "standard") as BlockWidthMode;
  const blockCountLabel =
    stats.blockCount === 1
      ? t("editor.bar.blockCountOne")
      : t("editor.bar.blockCountMany", { count: stats.blockCount });
  const metricLabel =
    lang === "ja"
      ? t("editor.bar.charsCount", { count: stats.charCount })
      : t("editor.bar.wordsCount", { count: stats.wordCount });

  return createPortal(
    <div
      ref={railRef}
      className="block-selection-rail"
      role="toolbar"
      aria-label={t("editor.menu.actions")}
      style={
        railBounds
          ? {
              left: railBounds.left,
              width: railBounds.width,
              bottom: railBounds.bottom,
            }
          : undefined
      }
      onClick={(e) => e.stopPropagation()}
      onMouseDown={(e) => e.stopPropagation()}
    >
      {/* Left Cluster: Block & word/char counter */}
      <div className="block-selection-cluster block-selection-status">
        <span className="block-selection-count-badge">{blockCountLabel}</span>
        <span className="block-selection-dot" aria-hidden="true">
          ·
        </span>
        <span className="block-selection-metric">{metricLabel}</span>
      </div>

      {/* Center Cluster: Quick block structure & style controls */}
      {hasAnyTextBlock && (
        <div className="block-selection-cluster">
          {/* Hierarchy dropdown */}
          <div className="block-selection-pop-anchor">
            <button
              type="button"
              className={`block-selection-btn wide ${
                openPopover === "hierarchy" ||
                ["heading1", "heading2", "heading3", "heading4"].includes(primaryBlock.blockType)
                  ? "active"
                  : ""
              }`}
              title={t("editor.menu.hierarchyShort")}
              onClick={() => setOpenPopover((cur) => (cur === "hierarchy" ? null : "hierarchy"))}
            >
              <CapacitiesHierarchyIcon size={13.5} />
              <ChevronDown size={11} className="block-selection-caret" />
            </button>
            {openPopover === "hierarchy" && (
              <div className="cap-block-menu block-selection-up-popover" role="menu">
                {(
                  [
                    ["paragraph", t("editor.menu.hierarchyStandard"), <Type key="t" size={13.5} />],
                    ["heading1", t("editor.turnInto.h1"), <Heading1 key="h1" size={14} />],
                    ["heading2", t("editor.turnInto.h2"), <Heading2 key="h2" size={14} />],
                    ["heading3", t("editor.turnInto.h3"), <Heading3 key="h3" size={14} />],
                    ["heading4", t("editor.turnInto.h4"), <Heading4 key="h4" size={14} />],
                  ] as [BlockType, string, React.ReactNode][]
                ).map(([bt, label, icon]) => {
                  const active = primaryBlock.blockType === bt;
                  return (
                    <button
                      key={bt}
                      type="button"
                      className={`cap-block-menu-row ${active ? "is-selected-state" : ""}`}
                      onClick={() => {
                        setOpenPopover(null);
                        onSetBlockType(bt);
                      }}
                    >
                      <span className="cap-block-menu-icon">{icon}</span>
                      <span className="cap-block-menu-label">{label}</span>
                      {active && <Check size={13} className="cap-block-menu-check" />}
                    </button>
                  );
                })}
              </div>
            )}
          </div>

          {/* List dropdown */}
          <div className="block-selection-pop-anchor">
            <button
              type="button"
              className={`block-selection-btn wide ${
                openPopover === "list" ||
                primaryBlock.blockType === "bullet" ||
                primaryBlock.blockType === "numbered"
                  ? "active"
                  : ""
              }`}
              title={t("editor.menu.list")}
              onClick={() => setOpenPopover((cur) => (cur === "list" ? null : "list"))}
            >
              <List size={14} />
              <ChevronDown size={11} className="block-selection-caret" />
            </button>
            {openPopover === "list" && (
              <div className="cap-block-menu block-selection-up-popover" role="menu">
                <button
                  type="button"
                  className={`cap-block-menu-row ${
                    primaryBlock.blockType !== "bullet" && primaryBlock.blockType !== "numbered"
                      ? "is-selected-state"
                      : ""
                  }`}
                  onClick={() => {
                    setOpenPopover(null);
                    onSetBlockType("paragraph");
                  }}
                >
                  <span className="cap-block-menu-icon">
                    <X size={13} />
                  </span>
                  <span className="cap-block-menu-label">{t("editor.menu.noListing")}</span>
                  {primaryBlock.blockType !== "bullet" && primaryBlock.blockType !== "numbered" && (
                    <Check size={13} className="cap-block-menu-check" />
                  )}
                </button>
                <div className="cap-block-menu-sep" />
                <button
                  type="button"
                  className={`cap-block-menu-row ${primaryBlock.blockType === "bullet" ? "is-selected-state" : ""}`}
                  onClick={() => {
                    setOpenPopover(null);
                    onSetBlockType("bullet");
                  }}
                >
                  <span className="cap-block-menu-icon">
                    <List size={13.5} />
                  </span>
                  <span className="cap-block-menu-label">{t("editor.menu.bulleted")}</span>
                  {primaryBlock.blockType === "bullet" && (
                    <Check size={13} className="cap-block-menu-check" />
                  )}
                </button>
                <button
                  type="button"
                  className={`cap-block-menu-row ${primaryBlock.blockType === "numbered" ? "is-selected-state" : ""}`}
                  onClick={() => {
                    setOpenPopover(null);
                    onSetBlockType("numbered");
                  }}
                >
                  <span className="cap-block-menu-icon">
                    <ListOrdered size={13.5} />
                  </span>
                  <span className="cap-block-menu-label">{t("editor.menu.numbered")}</span>
                  {primaryBlock.blockType === "numbered" && (
                    <Check size={13} className="cap-block-menu-check" />
                  )}
                </button>
              </div>
            )}
          </div>

          <button
            type="button"
            className={`block-selection-btn ${primaryBlock.blockType === "toggle" ? "active" : ""}`}
            title={t("editor.menu.toggle")}
            onClick={() => {
              setOpenPopover(null);
              onToggleBlockType("toggle");
            }}
          >
            <CapacitiesToggleIcon size={13} />
          </button>

          <button
            type="button"
            className={`block-selection-btn ${primaryBlock.blockType === "quote" ? "active" : ""}`}
            title={t("editor.menu.quote")}
            onClick={() => {
              setOpenPopover(null);
              onToggleBlockType("quote");
            }}
          >
            <CapacitiesQuoteIcon size={14} />
          </button>

          <button
            type="button"
            className={`block-selection-btn ${primaryBlock.blockType === "todo" ? "active" : ""}`}
            title={t("editor.menu.todo")}
            onClick={() => {
              setOpenPopover(null);
              onToggleBlockType("todo");
            }}
          >
            <CheckSquare size={13.5} />
          </button>

          <button
            type="button"
            className={`block-selection-btn ${primaryBlock.blockType === "callout" ? "active" : ""}`}
            title={t("editor.turnInto.callout")}
            onClick={() => {
              setOpenPopover(null);
              onSetBlockType(primaryBlock.blockType === "callout" ? "paragraph" : "callout");
            }}
          >
            <Lightbulb size={13.5} />
          </button>

          <button
            type="button"
            className={`block-selection-btn ${primaryBlock.blockType === "code" ? "active" : ""}`}
            title={t("editor.turnInto.code")}
            onClick={() => {
              setOpenPopover(null);
              onSetBlockType(primaryBlock.blockType === "code" ? "paragraph" : "code");
            }}
          >
            <Code2 size={13.5} />
          </button>

          <div className="block-selection-divider" aria-hidden="true" />

          {/* Width dropdown */}
          <div className="block-selection-pop-anchor">
            <button
              type="button"
              className={`block-selection-btn wide ${
                openPopover === "width" || currentWidth !== "standard" ? "active" : ""
              }`}
              title={t("editor.menu.layoutWidth")}
              onClick={() => setOpenPopover((cur) => (cur === "width" ? null : "width"))}
            >
              <Maximize2 size={12.5} />
              <ChevronDown size={11} className="block-selection-caret" />
            </button>
            {openPopover === "width" && (
              <div className="cap-block-menu block-selection-up-popover" role="menu">
                {(
                  [
                    ["standard", t("editor.menu.widthStd")],
                    ["wide", t("editor.menu.widthWide")],
                    ["full", t("editor.menu.widthFull")],
                  ] as [BlockWidthMode, string][]
                ).map(([w, label]) => {
                  const active = currentWidth === w;
                  return (
                    <button
                      key={w}
                      type="button"
                      className={`cap-block-menu-row ${active ? "is-selected-state" : ""}`}
                      onClick={() => {
                        setOpenPopover(null);
                        onSetWidth(w);
                      }}
                    >
                      <span className="cap-block-menu-label">{label}</span>
                      {active && <Check size={13} className="cap-block-menu-check" />}
                    </button>
                  );
                })}
              </div>
            )}
          </div>
        </div>
      )}

      {/* Right Cluster: Reorder, Group, Copy, Duplicate, Delete, Clear */}
      <div className="block-selection-cluster">
        <button
          type="button"
          className="block-selection-btn"
          disabled={!canMoveUp}
          title={t("editor.menu.moveUp")}
          onClick={onMoveUp}
        >
          <ArrowUp size={13.5} />
        </button>
        <button
          type="button"
          className="block-selection-btn"
          disabled={!canMoveDown}
          title={t("editor.menu.moveDown")}
          onClick={onMoveDown}
        >
          <ArrowDown size={13.5} />
        </button>
        {hasAnyTextBlock && (
          <button
            type="button"
            className="block-selection-btn"
            title={t("editor.groupBtn")}
            onClick={onGroup}
          >
            <CapacitiesGroupIcon size={13.5} />
          </button>
        )}
        <button
          type="button"
          className="block-selection-btn"
          title={t("editor.menu.copyText")}
          onClick={onCopyPlain}
        >
          <Copy size={13.5} />
        </button>
        <button
          type="button"
          className="block-selection-btn"
          title={`${t("editor.menu.duplicate")} (Ctrl+D)`}
          onClick={onDuplicate}
        >
          <FileText size={13.5} />
        </button>
        <button
          type="button"
          className="block-selection-btn danger"
          title={t("editor.menu.remove")}
          onClick={onDelete}
        >
          <Trash2 size={13.5} />
        </button>
        <div className="block-selection-divider" aria-hidden="true" />
        <button
          type="button"
          className="block-selection-btn"
          title={t("editor.clearSelection")}
          onClick={onClearSelection}
        >
          <X size={13.5} />
        </button>
      </div>
    </div>,
    document.body,
  );
};
