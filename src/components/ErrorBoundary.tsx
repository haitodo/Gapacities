import React from "react";
import { AlertTriangle, Home, RotateCcw } from "lucide-react";
import { loadLanguage, translate } from "../i18n";

interface ErrorBoundaryProps {
  children: React.ReactNode;
  resetKey?: string | number;
  fullScreen?: boolean;
  onGoHome?: () => void;
}

interface ErrorBoundaryState {
  error: Error | null;
}

export class ErrorBoundary extends React.Component<ErrorBoundaryProps, ErrorBoundaryState> {
  constructor(props: ErrorBoundaryProps) {
    super(props);
    this.state = { error: null };
  }

  static getDerivedStateFromError(error: Error): ErrorBoundaryState {
    return { error };
  }

  componentDidUpdate(prevProps: ErrorBoundaryProps): void {
    if (this.state.error && prevProps.resetKey !== this.props.resetKey) {
      this.setState({ error: null });
    }
  }

  private handleRetry = (): void => {
    this.setState({ error: null });
  };

  private handleGoHome = (): void => {
    this.setState({ error: null });
    this.props.onGoHome?.();
  };

  render(): React.ReactNode {
    if (!this.state.error) {
      return this.props.children;
    }

    const lang = loadLanguage();
    const tr = (key: Parameters<typeof translate>[1]) => translate(lang, key);
    const errMsg = this.state.error.message || String(this.state.error);

    return (
      <div
        style={{
          display: "flex",
          alignItems: "center",
          justifyContent: "center",
          width: "100%",
          height: this.props.fullScreen ? "100vh" : "100%",
          minHeight: 280,
          padding: 24,
          background: "var(--bg-base)",
          color: "var(--text-primary)",
        }}
      >
        <div
          style={{
            maxWidth: 480,
            width: "100%",
            background: "var(--bg-front)",
            border: "1px solid var(--border-base)",
            borderRadius: "var(--radius-lg, 14px)",
            padding: 24,
            boxShadow: "var(--shadow-lg)",
          }}
        >
          <div style={{ display: "flex", alignItems: "center", gap: 12, marginBottom: 12 }}>
            <div
              style={{
                width: 40,
                height: 40,
                borderRadius: 10,
                background: "var(--danger-soft)",
                color: "var(--danger)",
                display: "flex",
                alignItems: "center",
                justifyContent: "center",
                flexShrink: 0,
              }}
            >
              <AlertTriangle size={20} />
            </div>
            <div>
              <h3 style={{ margin: 0, fontSize: 15.5, fontWeight: 700 }}>
                {tr("errorBoundary.title")}
              </h3>
              <p style={{ margin: "2px 0 0", fontSize: 12.5, color: "var(--text-secondary)" }}>
                {tr("errorBoundary.desc")}
              </p>
            </div>
          </div>

          <div
            style={{
              padding: "9px 11px",
              borderRadius: 8,
              background: "var(--bg-base)",
              border: "1px solid var(--border-subtle)",
              fontSize: 11.5,
              fontFamily: "var(--font-mono)",
              color: "var(--danger)",
              marginBottom: 16,
              wordBreak: "break-word",
              maxHeight: 120,
              overflowY: "auto",
            }}
          >
            {errMsg}
          </div>

          <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
            <button type="button" className="btn btn-primary btn-sm" onClick={this.handleRetry}>
              <RotateCcw size={13} /> {tr("errorBoundary.retry")}
            </button>
            {this.props.onGoHome && (
              <button type="button" className="btn btn-sm" onClick={this.handleGoHome}>
                <Home size={13} /> {tr("errorBoundary.goHome")}
              </button>
            )}
            {this.props.fullScreen && (
              <button
                type="button"
                className="btn btn-sm"
                onClick={() => window.location.reload()}
              >
                {tr("errorBoundary.reload")}
              </button>
            )}
          </div>
        </div>
      </div>
    );
  }
}
