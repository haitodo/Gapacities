import React, { useEffect, useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  AlertTriangle,
  ArrowLeft,
  ArrowRight,
  Cloud,
  Minus,
  PanelLeft,
  PanelRight,
  Plus,
  RefreshCw,
  Square,
  Copy,
  Timer,
  X,
} from "lucide-react";
import type { WorkspaceTab } from "../types/models";
import { useI18n } from "../i18n";
import { StudioIcon } from "./Icon";
import { QuotaIndicator } from "./QuotaIndicator";

export interface TitleBarSyncIndicator {
  initialized: boolean;
  phase: "idle" | "syncing" | "synced" | "offline" | "quarantined";
  headSeq: number;
  pendingOps: number;
}

interface TitleBarProps {
  tabs: WorkspaceTab[];
  activeTabId: string;
  sidebarOpen: boolean;
  sidePanelOpen: boolean;
  focusMode: boolean;
  canGoBack: boolean;
  canGoForward: boolean;
  syncIndicator?: TitleBarSyncIndicator;
  settingsOpen?: boolean;
  onClickSync?: () => void;
  onOpenSyncSettings?: () => void;
  onOpenCloudflareSettings?: () => void;
  onToggleSidebar: () => void;
  onToggleSidePanel: () => void;
  onGoBack: () => void;
  onGoForward: () => void;
  onSelectTab: (id: string) => void;
  onCloseTab: (id: string) => void;
  onNewTab: () => void;
  onToggleFocusMode: () => void;
  onFocusComplete: () => void;
}

const FOCUS_DURATION_SECS = 25 * 60;

const FocusCountdownPill: React.FC<{
  onToggleFocusMode: () => void;
  onFocusComplete: () => void;
}> = React.memo(({ onToggleFocusMode, onFocusComplete }) => {
  const { t } = useI18n();
  const [secondsLeft, setSecondsLeft] = useState<number | null>(FOCUS_DURATION_SECS);
  const completedRef = React.useRef(false);
  const onCompleteRef = React.useRef(onFocusComplete);
  onCompleteRef.current = onFocusComplete;

  useEffect(() => {
    if (secondsLeft === null) return;
    if (secondsLeft <= 0) {
      if (!completedRef.current) {
        completedRef.current = true;
        onCompleteRef.current();
      }
      setSecondsLeft(null);
      return;
    }
    const id = window.setInterval(() => {
      setSecondsLeft((s) => (s !== null ? Math.max(0, s - 1) : null));
    }, 1000);
    return () => window.clearInterval(id);
  }, [secondsLeft !== null && secondsLeft > 0]);

  const formatTimer = (secs: number) => {
    const m = Math.floor(secs / 60);
    const s = secs % 60;
    return `${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
  };

  return (
    <button
      className="focus-pill"
      onClick={onToggleFocusMode}
      title={t("titlebar.exitFocus")}
    >
      <Timer size={13} />
      <span>
        {t("titlebar.focusPrefix")} {secondsLeft !== null ? formatTimer(secondsLeft) : "ON"}
      </span>
    </button>
  );
});

export const TitleBar: React.FC<TitleBarProps> = React.memo(({
  tabs,
  activeTabId,
  sidebarOpen,
  sidePanelOpen,
  focusMode,
  canGoBack,
  canGoForward,
  syncIndicator,
  settingsOpen = false,
  onClickSync,
  onOpenSyncSettings,
  onOpenCloudflareSettings,
  onToggleSidebar,
  onToggleSidePanel,
  onGoBack,
  onGoForward,
  onSelectTab,
  onCloseTab,
  onNewTab,
  onToggleFocusMode,
  onFocusComplete,
}) => {
  const { t } = useI18n();
  const [maximized, setMaximized] = useState(false);

  useEffect(() => {
    let alive = true;
    let unlisten: (() => void) | null = null;
    try {
      const win = getCurrentWindow();
      const syncMax = () => {
        win
          .isMaximized()
          .then((val) => {
            if (alive) setMaximized(val);
          })
          .catch(() => {});
      };
      syncMax();
      win
        .onResized(() => {
          syncMax();
        })
        .then((fn) => {
          if (alive) unlisten = fn;
          else fn();
        })
        .catch(() => {});
    } catch {
      // ignore outside Tauri
    }
    return () => {
      alive = false;
      unlisten?.();
    };
  }, []);

  const handleMinimize = () => {
    getCurrentWindow().minimize().catch(() => {});
  };

  const handleToggleMax = async () => {
    try {
      const win = getCurrentWindow();
      await win.toggleMaximize();
      setMaximized(await win.isMaximized());
    } catch {
      // ignore outside Tauri
    }
  };

  const handleClose = () => {
    getCurrentWindow().close().catch(() => {});
  };

  return (
    <header className="titlebar">
      <div className="titlebar-nav">
        <button
          className={`icon-btn ${sidebarOpen && !focusMode ? "active" : ""}`}
          onClick={onToggleSidebar}
          title={t("titlebar.toggleSidebar")}
        >
          <PanelLeft size={15} />
        </button>
        <button
          className="icon-btn"
          onClick={onGoBack}
          disabled={!canGoBack}
          title={t("titlebar.back")}
        >
          <ArrowLeft size={14} />
        </button>
        <button
          className="icon-btn"
          onClick={onGoForward}
          disabled={!canGoForward}
          title={t("titlebar.forward")}
        >
          <ArrowRight size={14} />
        </button>
      </div>

      <div className="tabs-strip">
        {tabs.map((tab) => {
          const isActive = tab.id === activeTabId;
          return (
            <div
              key={tab.id}
              className={`tab-item ${isActive ? "active" : ""}`}
              onClick={() => onSelectTab(tab.id)}
              onAuxClick={(e) => {
                if (e.button === 1 && tabs.length > 1) onCloseTab(tab.id);
              }}
              title={tab.title}
            >
              <StudioIcon name={tab.icon} size={13} color={tab.color} />
              <span className="tab-title">{tab.title}</span>
              {tabs.length > 1 && (
                <button
                  className="tab-close"
                  onClick={(e) => {
                    e.stopPropagation();
                    onCloseTab(tab.id);
                  }}
                  title={t("titlebar.closeTab")}
                >
                  <X size={12} />
                </button>
              )}
            </div>
          );
        })}
        <button className="icon-btn" onClick={onNewTab} title={t("titlebar.newTab")} style={{ marginBottom: 2 }}>
          <Plus size={14} />
        </button>
        <div
          className="titlebar-drag-spacer"
          data-tauri-drag-region
          onDoubleClick={handleToggleMax}
        />
      </div>

      <div className="titlebar-right">
        {focusMode && (
          <FocusCountdownPill
            onToggleFocusMode={onToggleFocusMode}
            onFocusComplete={onFocusComplete}
          />
        )}
        {!focusMode && syncIndicator && (
          syncIndicator.initialized ? (
            <>
              <QuotaIndicator
                revision={syncIndicator.headSeq * 1000 + syncIndicator.pendingOps}
                syncing={syncIndicator.phase === "syncing"}
                settingsOpen={settingsOpen}
                onOpenSettings={onOpenCloudflareSettings ?? onOpenSyncSettings}
              />
              <button
              type="button"
              className={`sync-pill ${syncIndicator.phase === "quarantined" ? "quarantined" : ""}`}
              onClick={() => {
                if (syncIndicator.phase === "quarantined") {
                  onOpenSyncSettings?.();
                } else {
                  onClickSync?.();
                }
              }}
              onContextMenu={(e) => {
                e.preventDefault();
                onOpenSyncSettings?.();
              }}
              title={
                syncIndicator.phase === "quarantined"
                  ? t("titlebar.sync.quarantined")
                  : syncIndicator.phase === "syncing"
                    ? t("titlebar.sync.syncing")
                    : syncIndicator.phase === "offline"
                      ? t("titlebar.sync.offline")
                      : syncIndicator.pendingOps > 0
                        ? t("titlebar.sync.pending", { count: syncIndicator.pendingOps })
                        : t("titlebar.sync.synced", { seq: syncIndicator.headSeq })
              }
            >
              {syncIndicator.phase === "quarantined" ? (
                <AlertTriangle size={12} />
              ) : syncIndicator.phase === "syncing" ? (
                <RefreshCw size={11.5} className="spin" style={{ color: "var(--accent)" }} />
              ) : (
                <span
                  className="sync-dot"
                  style={{
                    background:
                      syncIndicator.phase === "offline" || syncIndicator.pendingOps > 0
                        ? "var(--warning)"
                        : "var(--success)",
                  }}
                />
              )}
                <span>
                  {syncIndicator.phase === "quarantined"
                    ? "!"
                    : syncIndicator.pendingOps > 0
                      ? `+${syncIndicator.pendingOps}`
                      : `#${syncIndicator.headSeq}`}
                </span>
              </button>
            </>
          ) : (
            <button
              type="button"
              className="icon-btn"
              onClick={onOpenSyncSettings}
              title={t("titlebar.sync.setup")}
            >
              <Cloud size={14} />
            </button>
          )
        )}
        <button
          className={`icon-btn ${sidePanelOpen && !focusMode ? "active" : ""}`}
          onClick={onToggleSidePanel}
          title={t("titlebar.toggleSidePanel")}
        >
          <PanelRight size={15} />
        </button>
        <div className="win-controls">
          <button className="win-btn" onClick={handleMinimize} title={t("titlebar.minimize")}>
            <Minus size={14} />
          </button>
          <button className="win-btn" onClick={handleToggleMax} title={maximized ? t("titlebar.restore") : t("titlebar.maximize")}>
            {maximized ? <Copy size={12} /> : <Square size={12} />}
          </button>
          <button className="win-btn close" onClick={handleClose} title={t("titlebar.close")}>
            <X size={15} />
          </button>
        </div>
      </div>
    </header>
  );
});
