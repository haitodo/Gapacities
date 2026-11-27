import React, { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import {
  ArrowDown,
  ArrowUp,
  Check,
  CheckSquare,
  ChevronRight,
  Code2,
  Copy,
  FileText,
  Heading1,
  Heading2,
  Heading3,
  Heading4,
  IndentDecrease,
  IndentIncrease,
  Lightbulb,
  List,
  ListOrdered,
  Maximize2,
  Minus,
  MoveVertical,
  Sparkles,
  Table2,
  Trash2,
  Type,
  X,
} from "lucide-react";
import { useI18n } from "../i18n";
import type { BlockType } from "../types/models";
import {
  computeBlockMenuPosition,
  computeSubmenuPosition,
  type BlockLike,
  type MenuPosition,
} from "../utils/blockDnd";
import {
  CapacitiesBackspaceIcon,
  CapacitiesGroupIcon,
  CapacitiesHierarchyIcon,
  CapacitiesQuoteIcon,
  CapacitiesToggleIcon,
} from "./BlockHandleIcons";

type SubmenuId = "hierarchy" | "list" | "more_blocks" | "width" | "move" | "copy";

export type BlockWidthMode = "standard" | "wide" | "full";

export interface BlockContextMenuProps {
  anchorEl: HTMLElement;
  containerEl: HTMLElement | null;
  primaryBlock: BlockLike;
  targetBlocks: BlockLike[];
  canMoveUp: boolean;
  canMoveDown: boolean;
  canIndent: boolean;
  canOutdent: boolean;
  onClose: () => void;
  onSetBlockType: (type: BlockType) => void;
  onToggleBlockType: (type: "todo" | "quote" | "toggle") => void;
  onSetWidth: (width: BlockWidthMode) => void;
  onMoveUp: () => void;
  onMoveDown: () => void;
  onIndent: () => void;
  onOutdent: () => void;
  onGroup: () => void;
  onCopyPlain: () => void;
  onCopyMarkdown: () => void;
  onDuplicate: () => void;
  onDelete: () => void;
}

const NON_TEXT_BLOCK_TYPES: Set<BlockType> = new Set(["image", "attachment", "object_ref", "divider", "table"]);

export const BlockContextMenu: React.FC<BlockContextMenuProps> = ({
  anchorEl,
  containerEl,
  primaryBlock,
  targetBlocks,
  canMoveUp,
  canMoveDown,
  canIndent,
  canOutdent,
  onClose,
  onSetBlockType,
  onToggleBlockType,
  onSetWidth,
  onMoveUp,
  onMoveDown,
  onIndent,
  onOutdent,
  onGroup,
  onCopyPlain,
  onCopyMarkdown,
  onDuplicate,
  onDelete,
}) => {
  const { t } = useI18n();
  const menuRef = useRef<HTMLDivElement | null>(null);
  const submenuRef = useRef<HTMLDivElement | null>(null);
  const triggerRefs = useRef<Record<string, HTMLButtonElement | null>>({});
  const closeSubTimerRef = useRef<number | null>(null);

  const [menuPos, setMenuPos] = useState<MenuPosition | null>(null);
  const [openSubmenu, setOpenSubmenu] = useState<SubmenuId | null>(null);
  const [submenuPos, setSubmenuPos] = useState<MenuPosition | null>(null);

  const isSingleNonText =
    targetBlocks.length === 1 && NON_TEXT_BLOCK_TYPES.has(primaryBlock.blockType);
  const hasAnyTextBlock = targetBlocks.some((b) => !NON_TEXT_BLOCK_TYPES.has(b.blockType));
  const currentWidth = ((primaryBlock.props.width as BlockWidthMode) || "standard") as BlockWidthMode;

  const currentHierarchyLabel = (() => {
    switch (primaryBlock.blockType) {
      case "heading1":
        return t("editor.turnInto.h1");
      case "heading2":
        return t("editor.turnInto.h2");
      case "heading3":
        return t("editor.turnInto.h3");
      case "heading4":
        return t("editor.turnInto.h4");
      default:
        return t("editor.menu.hierarchyStandard");
    }
  })();

  const currentWidthLabel =
    currentWidth === "wide"
      ? t("editor.menu.widthWide")
      : currentWidth === "full"
        ? t("editor.menu.widthFull")
        : t("editor.menu.widthStd");

  const clearSubmenuTimer = useCallback(() => {
    if (closeSubTimerRef.current !== null) {
      window.clearTimeout(closeSubTimerRef.current);
      closeSubTimerRef.current = null;
    }
  }, []);

  const scheduleCloseSubmenu = useCallback(() => {
    clearSubmenuTimer();
    closeSubTimerRef.current = window.setTimeout(() => {
      closeSubTimerRef.current = null;
      setOpenSubmenu(null);
    }, 130);
  }, [clearSubmenuTimer]);

  const enterSubmenuTrigger = useCallback(
    (id: SubmenuId) => {
      clearSubmenuTimer();
      setOpenSubmenu(id);
    },
    [clearSubmenuTimer],
  );

  useEffect(() => {
    return () => clearSubmenuTimer();
  }, [clearSubmenuTimer]);

  const recalcMenuPosition = useCallback(() => {
    const el = menuRef.current;
    if (!el || !anchorEl.isConnected) return;
    const anchorRect = anchorEl.getBoundingClientRect();
    const menuRect = el.getBoundingClientRect();
    const containerRect = containerEl?.getBoundingClientRect();
    const pos = computeBlockMenuPosition(
      anchorRect,
      { width: menuRect.width || 212, height: menuRect.height || 380 },
      { width: window.innerWidth, height: window.innerHeight },
      {
        gap: 8,
        margin: 10,
        containerLeft: containerRect ? Math.max(10, containerRect.left + 8) : 10,
      },
    );
    setMenuPos(pos);
  }, [anchorEl, containerEl]);

  useLayoutEffect(() => {
    recalcMenuPosition();
  }, [recalcMenuPosition, targetBlocks.length, primaryBlock.blockType]);

  useEffect(() => {
    const handleViewportChange = () => {
      if (!anchorEl.isConnected) {
        onClose();
        return;
      }
      recalcMenuPosition();
    };
    window.addEventListener("scroll", handleViewportChange, true);
    window.addEventListener("resize", handleViewportChange);
    return () => {
      window.removeEventListener("scroll", handleViewportChange, true);
      window.removeEventListener("resize", handleViewportChange);
    };
  }, [anchorEl, onClose, recalcMenuPosition]);

  // Position active flyout submenu synchronously before paint
  useLayoutEffect(() => {
    if (!openSubmenu) {
      setSubmenuPos(null);
      return;
    }
    const triggerEl = triggerRefs.current[openSubmenu];
    const subEl = submenuRef.current;
    if (!triggerEl || !subEl) return;
    const triggerRect = triggerEl.getBoundingClientRect();
    const subRect = subEl.getBoundingClientRect();
    setSubmenuPos(
      computeSubmenuPosition(
        triggerRect,
        { width: subRect.width || 184, height: subRect.height || 160 },
        { width: window.innerWidth, height: window.innerHeight },
        { gap: 6, margin: 10 },
      ),
    );
  }, [openSubmenu, menuPos]);

  // Close when clicking outside menu & submenu
  useEffect(() => {
    const onPointerDown = (e: PointerEvent) => {
      const target = e.target as Node | null;
      if (!target) return;
      if (menuRef.current?.contains(target)) return;
      if (submenuRef.current?.contains(target)) return;
      if (anchorEl.contains(target)) return;
      onClose();
    };
    document.addEventListener("pointerdown", onPointerDown, true);
    return () => document.removeEventListener("pointerdown", onPointerDown, true);
  }, [anchorEl, onClose]);

  const runAndClose = (fn: () => void) => {
    onClose();
    fn();
  };

  if (typeof document === "undefined") return null;

  const isTodoActive = primaryBlock.blockType === "todo";
  const isQuoteActive = primaryBlock.blockType === "quote";
  const isToggleActive = primaryBlock.blockType === "toggle";

  return createPortal(
    <>
      <div
        ref={menuRef}
        className="cap-block-menu"
        role="menu"
        aria-label={t("editor.menu.actions")}
        style={{
          left: menuPos?.left ?? -9999,
          top: menuPos?.top ?? -9999,
          visibility: menuPos ? "visible" : "hidden",
        }}
        onClick={(e) => e.stopPropagation()}
        onMouseDown={(e) => e.stopPropagation()}
      >
        {/* Section 1: Block structure & formatting (mirrors Capacities Hierarchy / List / To-do / Quote / Toggle / Group) */}
        {!isSingleNonText && hasAnyTextBlock && (
          <>
            <button
              ref={(el) => {
                triggerRefs.current.hierarchy = el;
              }}
              type="button"
              role="menuitem"
              aria-haspopup="menu"
              aria-expanded={openSubmenu === "hierarchy"}
              className={`cap-block-menu-row ${openSubmenu === "hierarchy" ? "active" : ""}`}
              onMouseEnter={() => enterSubmenuTrigger("hierarchy")}
              onClick={() => setOpenSubmenu((cur) => (cur === "hierarchy" ? null : "hierarchy"))}
            >
              <span className="cap-block-menu-icon">
                <CapacitiesHierarchyIcon size={14} />
              </span>
              <span className="cap-block-menu-label">
                {t("editor.menu.hierarchy", { current: currentHierarchyLabel })}
              </span>
              <ChevronRight size={13} className="cap-block-menu-trail" />
            </button>

            <button
              ref={(el) => {
                triggerRefs.current.list = el;
              }}
              type="button"
              role="menuitem"
              aria-haspopup="menu"
              aria-expanded={openSubmenu === "list"}
              className={`cap-block-menu-row ${openSubmenu === "list" ? "active" : ""}`}
              onMouseEnter={() => enterSubmenuTrigger("list")}
              onClick={() => setOpenSubmenu((cur) => (cur === "list" ? null : "list"))}
            >
              <span className="cap-block-menu-icon">
                <List size={14} />
              </span>
              <span className="cap-block-menu-label">{t("editor.menu.list")}</span>
              <ChevronRight size={13} className="cap-block-menu-trail" />
            </button>

            <button
              type="button"
              role="menuitem"
              className={`cap-block-menu-row ${isTodoActive ? "is-selected-state" : ""}`}
              onMouseEnter={scheduleCloseSubmenu}
              onClick={() => runAndClose(() => onToggleBlockType("todo"))}
            >
              <span className="cap-block-menu-icon">
                <CheckSquare size={13.5} />
              </span>
              <span className="cap-block-menu-label">{t("editor.menu.todo")}</span>
              {isTodoActive && <Check size={13} className="cap-block-menu-check" />}
            </button>

            <button
              type="button"
              role="menuitem"
              className={`cap-block-menu-row ${isQuoteActive ? "is-selected-state" : ""}`}
              onMouseEnter={scheduleCloseSubmenu}
              onClick={() => runAndClose(() => onToggleBlockType("quote"))}
            >
              <span className="cap-block-menu-icon">
                <CapacitiesQuoteIcon size={14} />
              </span>
              <span className="cap-block-menu-label">{t("editor.menu.quote")}</span>
              {isQuoteActive && <Check size={13} className="cap-block-menu-check" />}
            </button>

            <button
              type="button"
              role="menuitem"
              className={`cap-block-menu-row ${isToggleActive ? "is-selected-state" : ""}`}
              onMouseEnter={scheduleCloseSubmenu}
              onClick={() => runAndClose(() => onToggleBlockType("toggle"))}
            >
              <span className="cap-block-menu-icon">
                <CapacitiesToggleIcon size={13} />
              </span>
              <span className="cap-block-menu-label">{t("editor.menu.toggle")}</span>
              {isToggleActive && <Check size={13} className="cap-block-menu-check" />}
            </button>

            <button
              type="button"
              role="menuitem"
              className="cap-block-menu-row"
              onMouseEnter={scheduleCloseSubmenu}
              onClick={() => runAndClose(onGroup)}
            >
              <span className="cap-block-menu-icon">
                <CapacitiesGroupIcon size={13.5} />
              </span>
              <span className="cap-block-menu-label">{t("editor.menu.group")}</span>
              <span className="cap-block-menu-kbd">Ctrl G</span>
            </button>

            <div className="cap-block-menu-sep" />
          </>
        )}

        {/* Section 2: More blocks (Callout / Code / Divider), Layout Width, Move */}
        {!isSingleNonText && hasAnyTextBlock && (
          <button
            ref={(el) => {
              triggerRefs.current.more_blocks = el;
            }}
            type="button"
            role="menuitem"
            aria-haspopup="menu"
            aria-expanded={openSubmenu === "more_blocks"}
            className={`cap-block-menu-row ${openSubmenu === "more_blocks" ? "active" : ""}`}
            onMouseEnter={() => enterSubmenuTrigger("more_blocks")}
            onClick={() => setOpenSubmenu((cur) => (cur === "more_blocks" ? null : "more_blocks"))}
          >
            <span className="cap-block-menu-icon">
              <Sparkles size={13.5} />
            </span>
            <span className="cap-block-menu-label">{t("editor.menu.convertBlock")}</span>
            <ChevronRight size={13} className="cap-block-menu-trail" />
          </button>
        )}

        <button
          ref={(el) => {
            triggerRefs.current.width = el;
          }}
          type="button"
          role="menuitem"
          aria-haspopup="menu"
          aria-expanded={openSubmenu === "width"}
          className={`cap-block-menu-row ${openSubmenu === "width" ? "active" : ""}`}
          onMouseEnter={() => enterSubmenuTrigger("width")}
          onClick={() => setOpenSubmenu((cur) => (cur === "width" ? null : "width"))}
        >
          <span className="cap-block-menu-icon">
            <Maximize2 size={13} />
          </span>
          <span className="cap-block-menu-label">
            {t("editor.menu.widthLabel", { current: currentWidthLabel })}
          </span>
          <ChevronRight size={13} className="cap-block-menu-trail" />
        </button>

        <button
          ref={(el) => {
            triggerRefs.current.move = el;
          }}
          type="button"
          role="menuitem"
          aria-haspopup="menu"
          aria-expanded={openSubmenu === "move"}
          className={`cap-block-menu-row ${openSubmenu === "move" ? "active" : ""}`}
          onMouseEnter={() => enterSubmenuTrigger("move")}
          onClick={() => setOpenSubmenu((cur) => (cur === "move" ? null : "move"))}
        >
          <span className="cap-block-menu-icon">
            <MoveVertical size={13.5} />
          </span>
          <span className="cap-block-menu-label">{t("editor.menu.move")}</span>
          <ChevronRight size={13} className="cap-block-menu-trail" />
        </button>

        <div className="cap-block-menu-sep" />

        {/* Section 3: Copy / Duplicate / Remove (exact Capacities styling) */}
        <button
          ref={(el) => {
            triggerRefs.current.copy = el;
          }}
          type="button"
          role="menuitem"
          aria-haspopup="menu"
          aria-expanded={openSubmenu === "copy"}
          className={`cap-block-menu-row ${openSubmenu === "copy" ? "active" : ""}`}
          onMouseEnter={() => enterSubmenuTrigger("copy")}
          onClick={() => setOpenSubmenu((cur) => (cur === "copy" ? null : "copy"))}
        >
          <span className="cap-block-menu-icon">
            <Copy size={13.5} />
          </span>
          <span className="cap-block-menu-label">{t("editor.menu.copy")}</span>
          <ChevronRight size={13} className="cap-block-menu-trail" />
        </button>

        <button
          type="button"
          role="menuitem"
          className="cap-block-menu-row"
          onMouseEnter={scheduleCloseSubmenu}
          onClick={() => runAndClose(onDuplicate)}
        >
          <span className="cap-block-menu-icon">
            <FileText size={13.5} />
          </span>
          <span className="cap-block-menu-label">{t("editor.menu.duplicate")}</span>
          <span className="cap-block-menu-kbd">Ctrl D</span>
        </button>

        <button
          type="button"
          role="menuitem"
          className="cap-block-menu-row is-danger"
          onMouseEnter={scheduleCloseSubmenu}
          onClick={() => runAndClose(onDelete)}
        >
          <span className="cap-block-menu-icon danger-icon">
            <Trash2 size={13.5} />
          </span>
          <span className="cap-block-menu-label">{t("editor.menu.remove")}</span>
          <span className="cap-block-menu-trail">
            <CapacitiesBackspaceIcon size={14} />
          </span>
        </button>
      </div>

      {/* Flyout Submenu */}
      {openSubmenu && (
        <div
          ref={submenuRef}
          className="cap-block-menu cap-block-submenu"
          role="menu"
          style={{
            left: submenuPos?.left ?? -9999,
            top: submenuPos?.top ?? -9999,
            visibility: submenuPos ? "visible" : "hidden",
          }}
          onMouseEnter={clearSubmenuTimer}
          onMouseLeave={scheduleCloseSubmenu}
          onClick={(e) => e.stopPropagation()}
          onMouseDown={(e) => e.stopPropagation()}
        >
          {openSubmenu === "hierarchy" && (
            <>
              {(
                [
                  ["paragraph", t("editor.menu.hierarchyStandard"), <Type key="t" size={13.5} />],
                  ["heading1", t("editor.turnInto.h1"), <Heading1 key="h1" size={14} />],
                  ["heading2", t("editor.turnInto.h2"), <Heading2 key="h2" size={14} />],
                  ["heading3", t("editor.turnInto.h3"), <Heading3 key="h3" size={14} />],
                  ["heading4", t("editor.turnInto.h4"), <Heading4 key="h4" size={14} />],
                ] as [BlockType, string, React.ReactNode][]
              ).map(([bt, label, icon]) => {
                const active =
                  bt === "paragraph"
                    ? !["heading1", "heading2", "heading3", "heading4"].includes(primaryBlock.blockType) &&
                      primaryBlock.blockType === "paragraph"
                    : primaryBlock.blockType === bt;
                return (
                  <button
                    key={bt}
                    type="button"
                    role="menuitem"
                    className={`cap-block-menu-row ${active ? "is-selected-state" : ""}`}
                    onClick={() => runAndClose(() => onSetBlockType(bt))}
                  >
                    <span className="cap-block-menu-icon">{icon}</span>
                    <span className="cap-block-menu-label">{label}</span>
                    {active && <Check size={13} className="cap-block-menu-check" />}
                  </button>
                );
              })}
            </>
          )}

          {openSubmenu === "list" && (
            <>
              <button
                type="button"
                role="menuitem"
                className={`cap-block-menu-row ${
                  primaryBlock.blockType !== "bullet" && primaryBlock.blockType !== "numbered"
                    ? "is-selected-state"
                    : ""
                }`}
                onClick={() => runAndClose(() => onSetBlockType("paragraph"))}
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
                role="menuitem"
                className={`cap-block-menu-row ${primaryBlock.blockType === "bullet" ? "is-selected-state" : ""}`}
                onClick={() => runAndClose(() => onSetBlockType("bullet"))}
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
                role="menuitem"
                className={`cap-block-menu-row ${primaryBlock.blockType === "numbered" ? "is-selected-state" : ""}`}
                onClick={() => runAndClose(() => onSetBlockType("numbered"))}
              >
                <span className="cap-block-menu-icon">
                  <ListOrdered size={13.5} />
                </span>
                <span className="cap-block-menu-label">{t("editor.menu.numbered")}</span>
                {primaryBlock.blockType === "numbered" && (
                  <Check size={13} className="cap-block-menu-check" />
                )}
              </button>
            </>
          )}

          {openSubmenu === "more_blocks" && (
            <>
              {(
                [
                  ["callout", t("editor.turnInto.callout"), <Lightbulb key="c" size={13.5} />],
                  ["code", t("editor.turnInto.code"), <Code2 key="cd" size={13.5} />],
                  ["table", t("editor.menu.table"), <Table2 key="tb" size={13.5} />],
                  ["divider", t("editor.menu.divider"), <Minus key="d" size={13.5} />],
                ] as [BlockType, string, React.ReactNode][]
              ).map(([bt, label, icon]) => {
                const active = primaryBlock.blockType === bt;
                return (
                  <button
                    key={bt}
                    type="button"
                    role="menuitem"
                    className={`cap-block-menu-row ${active ? "is-selected-state" : ""}`}
                    onClick={() => runAndClose(() => onSetBlockType(bt))}
                  >
                    <span className="cap-block-menu-icon">{icon}</span>
                    <span className="cap-block-menu-label">{label}</span>
                    {active && <Check size={13} className="cap-block-menu-check" />}
                  </button>
                );
              })}
            </>
          )}

          {openSubmenu === "width" && (
            <>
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
                    role="menuitem"
                    className={`cap-block-menu-row ${active ? "is-selected-state" : ""}`}
                    onClick={() => runAndClose(() => onSetWidth(w))}
                  >
                    <span className="cap-block-menu-label">{label}</span>
                    {active && <Check size={13} className="cap-block-menu-check" />}
                  </button>
                );
              })}
            </>
          )}

          {openSubmenu === "move" && (
            <>
              <button
                type="button"
                role="menuitem"
                className="cap-block-menu-row"
                disabled={!canMoveUp}
                onClick={() => runAndClose(onMoveUp)}
              >
                <span className="cap-block-menu-icon">
                  <ArrowUp size={13.5} />
                </span>
                <span className="cap-block-menu-label">{t("editor.menu.moveUp")}</span>
              </button>
              <button
                type="button"
                role="menuitem"
                className="cap-block-menu-row"
                disabled={!canMoveDown}
                onClick={() => runAndClose(onMoveDown)}
              >
                <span className="cap-block-menu-icon">
                  <ArrowDown size={13.5} />
                </span>
                <span className="cap-block-menu-label">{t("editor.menu.moveDown")}</span>
              </button>
              {(canIndent || canOutdent) && (
                <>
                  <div className="cap-block-menu-sep" />
                  <button
                    type="button"
                    role="menuitem"
                    className="cap-block-menu-row"
                    disabled={!canIndent}
                    onClick={() => runAndClose(onIndent)}
                  >
                    <span className="cap-block-menu-icon">
                      <IndentIncrease size={13.5} />
                    </span>
                    <span className="cap-block-menu-label">{t("editor.menu.indent")}</span>
                    <span className="cap-block-menu-kbd">Tab</span>
                  </button>
                  <button
                    type="button"
                    role="menuitem"
                    className="cap-block-menu-row"
                    disabled={!canOutdent}
                    onClick={() => runAndClose(onOutdent)}
                  >
                    <span className="cap-block-menu-icon">
                      <IndentDecrease size={13.5} />
                    </span>
                    <span className="cap-block-menu-label">{t("editor.menu.outdent")}</span>
                    <span className="cap-block-menu-kbd">⇧Tab</span>
                  </button>
                </>
              )}
            </>
          )}

          {openSubmenu === "copy" && (
            <>
              <button
                type="button"
                role="menuitem"
                className="cap-block-menu-row"
                onClick={() => runAndClose(onCopyPlain)}
              >
                <span className="cap-block-menu-icon">
                  <Copy size={13.5} />
                </span>
                <span className="cap-block-menu-label">{t("editor.menu.copyText")}</span>
                <span className="cap-block-menu-kbd">Ctrl C</span>
              </button>
              <button
                type="button"
                role="menuitem"
                className="cap-block-menu-row"
                onClick={() => runAndClose(onCopyMarkdown)}
              >
                <span className="cap-block-menu-icon">
                  <FileText size={13.5} />
                </span>
                <span className="cap-block-menu-label">{t("editor.menu.copyMarkdown")}</span>
              </button>
            </>
          )}
        </div>
      )}
    </>,
    document.body,
  );
};
