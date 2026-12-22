import React from "react";
import ReactDOM from "react-dom/client";
import "./styles/tokens.css";
import "./styles/app.css";
import { api } from "./api/client";
import { applyDocumentLanguage, I18nProvider, loadLanguage } from "./i18n";
import { loadFontPreset, loadThemeId, loadUiFontPreset } from "./utils/preferences";
import { App } from "./App";
import { ErrorBoundary } from "./components/ErrorBoundary";

// Apply persisted appearance tokens synchronously before first paint (zero theme/layout flash)
const initialTheme = loadThemeId();
document.documentElement.setAttribute("data-theme", initialTheme);
document.documentElement.setAttribute("data-ui-font", loadUiFontPreset());
document.documentElement.setAttribute("data-font", loadFontPreset());
applyDocumentLanguage(loadLanguage());

const savedFontSize = Number(localStorage.getItem("gapacities_font_size") || 15);
document.documentElement.style.setProperty("--editor-font-size", `${savedFontSize}px`);

const savedSidebarW = Number(localStorage.getItem("gapacities_sidebar_w"));
if (savedSidebarW >= 196 && savedSidebarW <= 380) {
  document.documentElement.style.setProperty("--sidebar-w", `${savedSidebarW}px`);
}
const savedSidePanelW = Number(localStorage.getItem("gapacities_sidepanel_w"));
if (savedSidePanelW >= 260 && savedSidePanelW <= 540) {
  document.documentElement.style.setProperty("--sidepanel-w", `${savedSidePanelW}px`);
}

// Kick off single-roundtrip workspace boot immediately in parallel with React mount
const initialBootPromise = api.bootWorkspace(null);
// App handles the same rejection when it mounts, even if IPC fails before its first effect.
void initialBootPromise.catch(() => {});

ReactDOM.createRoot(document.getElementById("root")!).render(
  <React.StrictMode>
    <ErrorBoundary fullScreen>
      <I18nProvider>
        <App initialBootPromise={initialBootPromise} />
      </I18nProvider>
    </ErrorBoundary>
  </React.StrictMode>,
);
