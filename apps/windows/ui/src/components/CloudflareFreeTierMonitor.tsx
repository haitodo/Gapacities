import React, { useCallback, useEffect, useState } from "react";
import { Gauge, Loader2, RefreshCw, ShieldCheck, Trash2 } from "lucide-react";
import { api, extractErrorMessage } from "../api/client";
import { useI18n } from "../i18n";
import type {
  CfDailyUsagePoint,
  CfQuotaStatusLevel,
  CloudflareMonitorConfig,
  CloudflareQuotaMetric,
  CloudflareUsageReport,
} from "../types/models";
import { formatCloudflareDecimalBytes } from "./QuotaIndicator";

function statusColor(level: CfQuotaStatusLevel | string): string {
  switch (level) {
    case "critical":
      return "var(--danger)";
    case "warning":
      return "var(--warning, #d97706)";
    case "notice":
      return "var(--warning, #d97706)";
    case "ok":
      return "var(--success)";
    default:
      return "var(--text-muted)";
  }
}

function barFillColor(level: CfQuotaStatusLevel | string): string {
  switch (level) {
    case "critical":
      return "var(--danger)";
    case "warning":
    case "notice":
      return "var(--warning, #d97706)";
    default:
      return "var(--accent)";
  }
}

function formatMetricValue(val: number, unit: string, localeTag: string): string {
  if (unit === "bytes") {
    return formatCloudflareDecimalBytes(val);
  }
  return val.toLocaleString(localeTag);
}

function formatFetchedTime(ms: number | null | undefined, localeTag: string): string {
  if (!ms) return "—";
  try {
    return new Date(ms).toLocaleString(localeTag, {
      month: "2-digit",
      day: "2-digit",
      hour: "2-digit",
      minute: "2-digit",
    });
  } catch {
    return "—";
  }
}

function QuotaMetricCard({
  metric,
  hardBrakeEnabled,
  hardBrakePct,
  localeTag,
}: {
  metric: CloudflareQuotaMetric;
  hardBrakeEnabled: boolean;
  hardBrakePct: number;
  localeTag: string;
}) {
  const { t } = useI18n();
  const clampedWidth = Math.min(100, Math.max(0, metric.usagePct));
  const projPct = metric.projectedEndPct ?? null;
  const cycleText =
    metric.resetCycle === "daily_utc"
      ? t("settings.cf.cycle.daily")
      : t("settings.cf.cycle.monthly");

  return (
    <div
      style={{
        padding: "9px 11px",
        border: "1px solid var(--border-subtle)",
        borderRadius: "var(--radius-sm)",
        background: "var(--bg-el-subtle)",
        display: "flex",
        flexDirection: "column",
        gap: 6,
      }}
    >
      <div
        style={{
          display: "flex",
          justifyContent: "space-between",
          alignItems: "baseline",
          gap: 8,
          flexWrap: "wrap",
        }}
      >
        <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
          <span
            style={{
              fontFamily: "var(--font-mono)",
              fontSize: 10,
              padding: "1px 5px",
              borderRadius: 4,
              border: "1px solid var(--border-el)",
              background: "var(--bg-front)",
              color: "var(--text-secondary)",
            }}
          >
            {metric.service}
          </span>
          <span style={{ fontSize: 12.5, fontWeight: 600, color: "var(--text-primary)" }}>
            {metric.label}
          </span>
          <span style={{ fontSize: 10.5, color: "var(--text-muted)" }}>({cycleText})</span>
        </div>

        <div
          style={{
            display: "flex",
            alignItems: "baseline",
            gap: 8,
            fontSize: 12,
            fontFamily: "var(--font-mono)",
          }}
        >
          <span style={{ color: "var(--text-secondary)" }}>
            {formatMetricValue(metric.used, metric.unit, localeTag)}{" "}
            <span style={{ color: "var(--text-muted)" }}>
              / {formatMetricValue(metric.freeLimit, metric.unit, localeTag)}
            </span>
          </span>
          <span
            style={{
              fontWeight: 700,
              color: statusColor(metric.status),
              minWidth: 48,
              textAlign: "right",
            }}
          >
            {metric.usagePct.toFixed(1)}%
          </span>
        </div>
      </div>

      <div
        style={{
          position: "relative",
          height: 6,
          borderRadius: 3,
          background: "var(--bg-el)",
          overflow: "hidden",
        }}
        role="progressbar"
        aria-valuenow={Math.round(metric.usagePct)}
        aria-valuemin={0}
        aria-valuemax={100}
        aria-label={`${metric.service} ${metric.label}`}
      >
        <div
          style={{
            width: `${clampedWidth}%`,
            height: "100%",
            background: barFillColor(metric.status),
            transition: "width 180ms ease-out",
          }}
        />
      </div>

      <div
        style={{
          display: "flex",
          justifyContent: "space-between",
          alignItems: "center",
          flexWrap: "wrap",
          gap: 8,
          fontSize: 11,
          color: "var(--text-muted)",
        }}
      >
        <div style={{ display: "flex", gap: 10, flexWrap: "wrap" }}>
          {projPct !== null && (
            <span
              style={{
                color:
                  projPct >= 85
                    ? statusColor(projPct >= 95 ? "critical" : "warning")
                    : undefined,
              }}
            >
              {metric.resetCycle === "daily_utc"
                ? t("settings.cf.projectedDaily", { pct: projPct.toFixed(1) })
                : t("settings.cf.projectedMonthly", { pct: projPct.toFixed(1) })}
            </span>
          )}
          {metric.estimatedHoursToLimit != null && metric.estimatedHoursToLimit <= 72 && (
            <span style={{ color: "var(--warning, #d97706)" }}>
              {t("settings.cf.hoursToLimit", {
                hours: metric.estimatedHoursToLimit.toFixed(1),
              })}
            </span>
          )}
        </div>

        <span>
          {metric.overagePolicy === "payg_guarded"
            ? hardBrakeEnabled
              ? t("settings.cf.policy.guarded", { pct: hardBrakePct })
              : t("settings.cf.policy.unguarded")
            : t("settings.cf.policy.hardStop")}
        </span>
      </div>
    </div>
  );
}

function R2DailyTrendChart({
  points,
  localeTag,
}: {
  points: CfDailyUsagePoint[];
  localeTag: string;
}) {
  const { t } = useI18n();
  if (points.length === 0) return null;

  const width = 560;
  const height = 76;
  const padTop = 9;
  const padBottom = 16;
  const plotH = height - padTop - padBottom;
  const colW = width / points.length;
  const dailyClassAPaceLimit = 1_000_000 / 30;

  let maxPct = 25;
  for (const pt of points) {
    const storagePct = (pt.r2StorageBytes / 10_000_000_000) * 100;
    const classAPct = (pt.r2ClassAOps / dailyClassAPaceLimit) * 100;
    maxPct = Math.max(maxPct, storagePct, classAPct);
  }
  const scaleMax = Math.min(200, Math.max(100, Math.ceil(maxPct / 20) * 20));
  const y100 = padTop + plotH * (1 - 100 / scaleMax);

  const firstDate = points[0]?.date.slice(5) ?? "";
  const midDate = points[Math.floor(points.length / 2)]?.date.slice(5) ?? "";
  const lastDate = points[points.length - 1]?.date.slice(5) ?? "";

  return (
    <div
      style={{
        padding: "8px 10px",
        border: "1px solid var(--border-subtle)",
        borderRadius: "var(--radius-sm)",
        background: "var(--bg-el-subtle)",
      }}
    >
      <div
        style={{
          display: "flex",
          justifyContent: "space-between",
          alignItems: "center",
          flexWrap: "wrap",
          gap: 8,
          marginBottom: 4,
          fontSize: 11,
        }}
      >
        <span style={{ fontWeight: 600, color: "var(--text-secondary)" }}>
          {t("settings.cf.chartTitle")}
        </span>
        <div style={{ display: "flex", gap: 10, fontSize: 10.5, color: "var(--text-muted)" }}>
          <span>
            <span style={{ color: "var(--accent)" }}>■</span>{" "}
            {t("settings.cf.chartLegendStorage")}
          </span>
          <span>
            <span style={{ color: "#a78bfa" }}>■</span> {t("settings.cf.chartLegendClassA")}
          </span>
        </div>
      </div>

      <svg
        viewBox={`0 0 ${width} ${height}`}
        style={{ width: "100%", height: 76, display: "block" }}
        aria-label={t("settings.cf.chartTitle")}
      >
        <line
          x1={0}
          y1={y100}
          x2={width}
          y2={y100}
          stroke="var(--warning, #d97706)"
          strokeOpacity={0.5}
          strokeDasharray="3 3"
          strokeWidth={1}
        />
        <text
          x={4}
          y={Math.max(9, y100 - 2)}
          fill="var(--text-muted)"
          fontSize="8.5"
          fontFamily="monospace"
        >
          100%
        </text>

        {points.map((pt, idx) => {
          const stPct = Math.min(scaleMax, (pt.r2StorageBytes / 10_000_000_000) * 100);
          const caPct = Math.min(scaleMax, (pt.r2ClassAOps / dailyClassAPaceLimit) * 100);
          const stH = Math.max(stPct > 0 ? 1.5 : 0, (stPct / scaleMax) * plotH);
          const caH = Math.max(caPct > 0 ? 1.5 : 0, (caPct / scaleMax) * plotH);
          const x = idx * colW + 1.5;
          const barW = Math.max(2.5, (colW - 4) / 2);
          return (
            <g key={pt.date}>
              <title>
                {`${pt.date}\nR2: ${formatCloudflareDecimalBytes(pt.r2StorageBytes)} (${((pt.r2StorageBytes / 10_000_000_000) * 100).toFixed(1)}%)\nClass A: ${pt.r2ClassAOps.toLocaleString(localeTag)}\nClass B: ${pt.r2ClassBOps.toLocaleString(localeTag)}`}
              </title>
              <rect
                x={x}
                y={padTop + plotH - stH}
                width={barW}
                height={stH}
                rx={1}
                fill="var(--accent)"
              />
              <rect
                x={x + barW + 1}
                y={padTop + plotH - caH}
                width={barW}
                height={caH}
                rx={1}
                fill="#a78bfa"
              />
            </g>
          );
        })}

        <line
          x1={0}
          y1={padTop + plotH}
          x2={width}
          y2={padTop + plotH}
          stroke="var(--border-el)"
          strokeWidth={1}
        />
        <text x={2} y={height - 3} fill="var(--text-muted)" fontSize="9" fontFamily="monospace">
          {firstDate}
        </text>
        <text
          x={width / 2 - 14}
          y={height - 3}
          fill="var(--text-muted)"
          fontSize="9"
          fontFamily="monospace"
        >
          {midDate}
        </text>
        <text
          x={width - 32}
          y={height - 3}
          fill="var(--text-muted)"
          fontSize="9"
          fontFamily="monospace"
        >
          {lastDate}
        </text>
      </svg>
    </div>
  );
}

export const CloudflareFreeTierMonitor: React.FC<{
  syncRevision?: number;
  onToast: (msg: string, kind?: "info" | "success" | "error") => void;
}> = ({ syncRevision = 0, onToast }) => {
  const { t, lang } = useI18n();
  const localeTag = lang === "ja" ? "ja-JP" : "en-US";

  const [config, setConfig] = useState<CloudflareMonitorConfig | null>(null);
  const [report, setReport] = useState<CloudflareUsageReport | null>(null);

  const [accountIdInput, setAccountIdInput] = useState("");
  const [apiTokenInput, setApiTokenInput] = useState("");
  const [hardBrakeEnabledInput, setHardBrakeEnabledInput] = useState(true);
  const [hardBrakePctInput, setHardBrakePctInput] = useState(90);
  const [billableEnabledInput, setBillableEnabledInput] = useState(false);
  const [refreshing, setRefreshing] = useState(false);

  const loadInitial = useCallback(async () => {
    try {
      const [cfg, cached] = await Promise.all([
        api.getCloudflareMonitorConfig(),
        api.getCachedCloudflareUsageReport(),
      ]);
      setConfig(cfg);
      setAccountIdInput(cfg.accountId ?? "");
      setHardBrakeEnabledInput(cfg.hardBrakeEnabled);
      setHardBrakePctInput(cfg.hardBrakePct || 90);
      setBillableEnabledInput(Boolean(cfg.billableEnabled));
      setReport(cached);

      if (cfg.accountId && cfg.hasApiToken) {
        api
          .getCloudflareUsageReport(false)
          .then((fresh) => setReport(fresh))
          .catch(() => {});
      }
    } catch {
      // ignore outside Tauri runtime
    }
  }, []);

  useEffect(() => {
    void loadInitial();
  }, [loadInitial, syncRevision]);

  const formatCountdown = (nextResetAtMs: number): string => {
    const diffMs = Math.max(0, nextResetAtMs - Date.now());
    const totalMin = Math.floor(diffMs / 60_000);
    const h = Math.floor(totalMin / 60);
    const m = totalMin % 60;
    if (h >= 24) {
      return t("settings.cf.countdownDays", { days: Math.floor(h / 24), hours: h % 24 });
    }
    return t("settings.cf.countdownHours", { hours: h, mins: m });
  };

  const statusBadgeText = (level: string): string => {
    switch (level) {
      case "critical":
        return t("settings.cf.status.critical");
      case "warning":
        return t("settings.cf.status.warning");
      case "notice":
        return t("settings.cf.status.notice");
      case "ok":
        return t("settings.cf.status.ok");
      default:
        return t("settings.cf.status.unknown");
    }
  };

  const handleRefreshNow = async () => {
    if (refreshing) return;
    setRefreshing(true);
    try {
      const fresh = await api.getCloudflareUsageReport(true);
      setReport(fresh);
      if (fresh.source === "graphql") {
        onToast(t("settings.cf.toast.refreshed"), "success");
      }
    } catch (err) {
      onToast(extractErrorMessage(err, lang), "error");
    } finally {
      setRefreshing(false);
    }
  };

  const handleSaveConfig = async (e: React.FormEvent) => {
    e.preventDefault();
    setRefreshing(true);
    try {
      const saved = await api.saveCloudflareMonitorConfig({
        accountId: accountIdInput.trim(),
        apiToken: apiTokenInput.trim() || null,
        billableEnabled: billableEnabledInput,
        hardBrakeEnabled: hardBrakeEnabledInput,
        hardBrakePct: hardBrakePctInput,
      });
      setConfig(saved);
      setApiTokenInput("");
      if (saved.accountId && saved.hasApiToken) {
        const fresh = await api.getCloudflareUsageReport(true);
        setReport(fresh);
      } else {
        const cached = await api.getCachedCloudflareUsageReport();
        setReport(cached);
      }
      onToast(t("settings.cf.toast.saved"), "success");
    } catch (err) {
      onToast(extractErrorMessage(err, lang), "error");
    } finally {
      setRefreshing(false);
    }
  };

  const handleClearToken = async () => {
    setRefreshing(true);
    try {
      const saved = await api.saveCloudflareMonitorConfig({
        accountId: accountIdInput.trim(),
        apiToken: "__CLEAR__",
        billableEnabled: billableEnabledInput,
        hardBrakeEnabled: hardBrakeEnabledInput,
        hardBrakePct: hardBrakePctInput,
      });
      setConfig(saved);
      const cached = await api.getCachedCloudflareUsageReport();
      setReport(cached);
      onToast(t("settings.cf.toast.tokenCleared"), "info");
    } catch (err) {
      onToast(extractErrorMessage(err, lang), "error");
    } finally {
      setRefreshing(false);
    }
  };

  const isConfigured = Boolean(config?.accountId && config?.hasApiToken);
  const cpuWindow = report?.workersCpu?.profile?.http ?? null;
  const ledger = report?.vaultLedger;

  return (
    <div className="settings-card" style={{ marginBottom: 14 }}>
      <div
        style={{
          display: "flex",
          justifyContent: "space-between",
          alignItems: "flex-start",
          gap: 10,
          flexWrap: "wrap",
          marginBottom: 10,
        }}
      >
        <div style={{ flex: 1, minWidth: 220 }}>
          <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
            <Gauge size={15} style={{ color: "var(--accent)" }} />
            <span style={{ fontWeight: 600, fontSize: 13.5 }}>{t("settings.cf.title")}</span>
            {report && (
              <span
                style={{
                  fontSize: 10.5,
                  fontWeight: 600,
                  padding: "1px 7px",
                  borderRadius: "var(--radius-pill)",
                  color: statusColor(report.overallStatus),
                  border: `1px solid ${statusColor(report.overallStatus)}`,
                }}
              >
                {statusBadgeText(report.overallStatus)}
              </span>
            )}
          </div>
          <div
            style={{
              fontSize: 12,
              color: "var(--text-secondary)",
              lineHeight: 1.5,
              marginTop: 4,
            }}
          >
            {t("settings.cf.desc")}
          </div>
        </div>

        {isConfigured && (
          <button
            type="button"
            className="btn btn-sm"
            disabled={refreshing}
            onClick={() => void handleRefreshNow()}
          >
            {refreshing ? <Loader2 size={13} className="spin" /> : <RefreshCw size={13} />}
            <span>
              {refreshing ? t("settings.cf.refreshingBtn") : t("settings.cf.refreshBtn")}
            </span>
          </button>
        )}
      </div>

      {report && (
        <div
          style={{
            display: "flex",
            justifyContent: "space-between",
            flexWrap: "wrap",
            gap: 8,
            fontSize: 11,
            color: "var(--text-muted)",
            fontFamily: "var(--font-mono)",
            marginBottom: 10,
          }}
        >
          <span>
            {t("settings.cf.resetStrip", {
              daily: formatCountdown(report.nextDailyResetAt),
              monthly: formatCountdown(report.nextMonthlyResetAt),
            })}
          </span>
          <span>
            {report.source === "graphql"
              ? `${t("settings.cf.source.graphql", {
                  time: formatFetchedTime(report.fetchedAt, localeTag),
                })}${report.accountIdMasked ? ` (${report.accountIdMasked})` : ""}`
              : report.source === "local_vault_ledger"
                ? t("settings.cf.source.ledger")
                : t("settings.cf.source.unconfigured")}
          </span>
        </div>
      )}

      {report && report.alerts.length > 0 && (
        <div style={{ display: "flex", flexDirection: "column", gap: 6, marginBottom: 10 }}>
          {report.alerts.map((al) => (
            <div
              key={`${al.metricId}:${al.level}`}
              style={{
                padding: "8px 11px",
                borderRadius: "var(--radius-sm)",
                border: `1px solid ${statusColor(al.level)}`,
                background: "var(--bg-el-subtle)",
                fontSize: 12,
              }}
            >
              <div style={{ fontWeight: 600, color: statusColor(al.level) }}>{al.title}</div>
              <div style={{ color: "var(--text-secondary)", marginTop: 2 }}>{al.message}</div>
            </div>
          ))}
        </div>
      )}

      {report && report.metrics.length > 0 && (
        <div style={{ display: "flex", flexDirection: "column", gap: 6, marginBottom: 10 }}>
          {report.metrics.map((m) => (
            <QuotaMetricCard
              key={m.id}
              metric={m}
              hardBrakeEnabled={report.hardBrakeEnabled}
              hardBrakePct={report.hardBrakePct}
              localeTag={localeTag}
            />
          ))}
        </div>
      )}

      {(cpuWindow || ledger?.syncInitialized || report?.billable) && (
        <div
          style={{
            display: "grid",
            gridTemplateColumns: "repeat(auto-fit, minmax(220px, 1fr))",
            gap: 8,
            marginBottom: 10,
          }}
        >
          {cpuWindow && report?.workersCpu && (
            <div
              style={{
                padding: "8px 10px",
                borderRadius: "var(--radius-sm)",
                border: "1px solid var(--border-subtle)",
                background: "var(--bg-el-subtle)",
                fontSize: 12,
              }}
            >
              <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                {t("settings.cf.cpuTitle")}
              </div>
              <div
                style={{
                  fontFamily: "var(--font-mono)",
                  fontWeight: 600,
                  marginTop: 4,
                  color: statusColor(report.workersCpu.status),
                }}
              >
                P50 {cpuWindow.p50Ms.toFixed(2)} · P95 {cpuWindow.p95Ms.toFixed(2)} · P99{" "}
                {cpuWindow.p99Ms.toFixed(2)} ms
              </div>
              <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2 }}>
                {cpuWindow.requests.toLocaleString(localeTag)} reqs · CPU exceeded:{" "}
                {cpuWindow.exceeded}
              </div>
            </div>
          )}

          {ledger?.syncInitialized && (
            <div
              style={{
                padding: "8px 10px",
                borderRadius: "var(--radius-sm)",
                border: "1px solid var(--border-subtle)",
                background: "var(--bg-el-subtle)",
                fontSize: 12,
              }}
            >
              <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                {t("settings.cf.ledgerTitle")}
              </div>
              <div style={{ fontFamily: "var(--font-mono)", fontWeight: 600, marginTop: 4 }}>
                {formatCloudflareDecimalBytes(ledger.estimatedTotalR2Bytes)}
              </div>
              <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2 }}>
                {t("settings.cf.ledgerDetail", {
                  blobs: formatCloudflareDecimalBytes(ledger.blobsBytes),
                  blobCount: ledger.blobCount,
                  commits: formatCloudflareDecimalBytes(
                    ledger.commitsBytes + ledger.packsBytes + ledger.headBytes,
                  ),
                  commitCount: ledger.commitCount,
                })}
              </div>
            </div>
          )}

          {report?.billable && (
            <div
              style={{
                padding: "8px 10px",
                borderRadius: "var(--radius-sm)",
                border: "1px solid var(--border-subtle)",
                background: "var(--bg-el-subtle)",
                fontSize: 12,
              }}
            >
              <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                {t("settings.cf.billableTitle")}
              </div>
              <div
                style={{
                  fontFamily: "var(--font-mono)",
                  fontWeight: 700,
                  marginTop: 4,
                  color:
                    report.billable.currentPeriodUsd > 0
                      ? "var(--warning, #d97706)"
                      : "var(--success)",
                }}
              >
                ${report.billable.currentPeriodUsd.toFixed(3)} USD
              </div>
            </div>
          )}
        </div>
      )}

      {report && report.dailyHistory30d.length > 0 && (
        <div style={{ marginBottom: 10 }}>
          <R2DailyTrendChart points={report.dailyHistory30d} localeTag={localeTag} />
        </div>
      )}

      {report && report.warnings.length > 0 && (
        <div style={{ fontSize: 11, color: "var(--text-muted)", marginBottom: 8 }}>
          ※ {report.warnings.join(" / ")}
        </div>
      )}

      <details
        open={!isConfigured}
        style={{
          border: "1px solid var(--border-subtle)",
          borderRadius: "var(--radius-sm)",
          padding: "9px 12px",
          background: "var(--bg-front)",
        }}
      >
        <summary
          style={{
            cursor: "pointer",
            display: "flex",
            justifyContent: "space-between",
            alignItems: "center",
            gap: 8,
            listStyle: "none",
          }}
        >
          <span style={{ fontSize: 12.5, fontWeight: 600 }}>
            {t("settings.cf.configSummary")}
          </span>
          <span
            style={{
              fontFamily: "var(--font-mono)",
              fontSize: 11,
              color: isConfigured ? "var(--success)" : "var(--text-muted)",
            }}
          >
            {isConfigured ? t("settings.cf.configReady") : t("settings.cf.configSetup")}
          </span>
        </summary>

        <form
          onSubmit={(e) => void handleSaveConfig(e)}
          style={{ display: "flex", flexDirection: "column", gap: 10, marginTop: 10 }}
        >
          <div style={{ fontSize: 11.5, color: "var(--text-secondary)", lineHeight: 1.5 }}>
            {t("settings.cf.configHelp")}
          </div>

          <div
            style={{
              display: "grid",
              gridTemplateColumns: "repeat(auto-fit, minmax(220px, 1fr))",
              gap: 10,
            }}
          >
            <div className="form-field" style={{ margin: 0 }}>
              <label>{t("settings.cf.accountIdLabel")}</label>
              <input
                className="form-input"
                style={{ fontFamily: "var(--font-mono)", fontSize: 12 }}
                value={accountIdInput}
                onChange={(e) => setAccountIdInput(e.target.value)}
                placeholder="0123456789abcdef0123456789abcdef"
                autoComplete="off"
                spellCheck={false}
              />
            </div>

            <div className="form-field" style={{ margin: 0 }}>
              <label>{t("settings.cf.apiTokenLabel")}</label>
              <input
                type="password"
                className="form-input"
                style={{ fontFamily: "var(--font-mono)", fontSize: 12 }}
                value={apiTokenInput}
                onChange={(e) => setApiTokenInput(e.target.value)}
                placeholder={
                  config?.hasApiToken
                    ? t("settings.cf.apiTokenSavedPlaceholder")
                    : "Account Analytics: Read token"
                }
                autoComplete="new-password"
              />
            </div>
          </div>

          <div
            style={{
              display: "flex",
              alignItems: "center",
              justifyContent: "space-between",
              gap: 12,
              padding: "8px 10px",
              borderRadius: "var(--radius-sm)",
              background: "var(--bg-el-subtle)",
            }}
          >
            <div style={{ flex: 1 }}>
              <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                {t("settings.cf.hardBrakeLabel")}
              </div>
              <div style={{ fontSize: 11.5, color: "var(--text-secondary)", marginTop: 2 }}>
                {t("settings.cf.hardBrakeDesc")}
              </div>
            </div>
            <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
              <select
                className="form-input"
                style={{ width: 76, padding: "4px 6px", fontSize: 12 }}
                value={hardBrakePctInput}
                disabled={!hardBrakeEnabledInput}
                onChange={(e) => setHardBrakePctInput(Number(e.target.value))}
              >
                <option value={80}>80%</option>
                <option value={85}>85%</option>
                <option value={90}>90%</option>
                <option value={95}>95%</option>
              </select>
              <label className="switch">
                <input
                  type="checkbox"
                  checked={hardBrakeEnabledInput}
                  onChange={(e) => setHardBrakeEnabledInput(e.target.checked)}
                />
                <span className="switch-slider" />
              </label>
            </div>
          </div>

          <label
            style={{
              display: "flex",
              alignItems: "center",
              gap: 8,
              fontSize: 12,
              color: "var(--text-secondary)",
              cursor: "pointer",
            }}
          >
            <input
              type="checkbox"
              checked={billableEnabledInput}
              onChange={(e) => setBillableEnabledInput(e.target.checked)}
            />
            <span>{t("settings.cf.billableToggleLabel")}</span>
          </label>

          <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
            <button type="submit" className="btn btn-sm btn-primary" disabled={refreshing}>
              {refreshing ? <Loader2 size={13} className="spin" /> : <ShieldCheck size={13} />}
              <span>{t("settings.cf.saveBtn")}</span>
            </button>
            {config?.hasApiToken && (
              <button
                type="button"
                className="btn btn-sm"
                style={{ color: "var(--danger)" }}
                disabled={refreshing}
                onClick={() => void handleClearToken()}
              >
                <Trash2 size={12} />
                <span>{t("settings.cf.clearTokenBtn")}</span>
              </button>
            )}
          </div>
        </form>
      </details>
    </div>
  );
};
