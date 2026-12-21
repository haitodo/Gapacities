import React, { useEffect, useRef, useState } from "react";
import { AlertTriangle, Gauge } from "lucide-react";
import { api } from "../api/client";
import { useI18n } from "../i18n";
import type { QuotaOverview } from "../types/models";

export function formatCloudflareDecimalBytes(bytes: number): string {
  if (bytes < 1_000) return `${bytes} B`;
  if (bytes < 1_000_000) return `${(bytes / 1e3).toFixed(1)} KB`;
  if (bytes < 1_000_000_000) return `${(bytes / 1e6).toFixed(1)} MB`;
  return `${(bytes / 1e9).toFixed(2)} GB`;
}

function QuotaMeter({
  label,
  amount,
  limit,
  valueText,
  unfetchedLabel,
}: {
  label: string;
  amount: number | null | undefined;
  limit: number;
  valueText: string;
  unfetchedLabel: string;
}) {
  const pct = amount != null && limit > 0 ? Math.min(100, Math.max(0, (amount * 100) / limit)) : 0;
  return (
    <div className="quota-meter">
      <div className="quota-meter-head">
        <span>{label}</span>
        <strong>{amount == null ? unfetchedLabel : valueText}</strong>
      </div>
      {amount != null && (
        <div className="quota-track" aria-hidden="true">
          <span style={{ width: `${pct}%` }} />
        </div>
      )}
    </div>
  );
}

export const QuotaIndicator: React.FC<{
  revision: number;
  syncing: boolean;
  settingsOpen?: boolean;
  onOpenSettings?: () => void;
}> = React.memo(({ revision, syncing, settingsOpen = false, onOpenSettings }) => {
  const { t, lang } = useI18n();
  const [info, setInfo] = useState<QuotaOverview | null>(null);
  const [open, setOpen] = useState(false);
  const [failed, setFailed] = useState(false);
  const [expiredTick, setExpiredTick] = useState(0);
  const rootRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    if (settingsOpen) {
      setOpen(false);
      return;
    }
    if (syncing && !open) return;
    let alive = true;
    const req = open
      ? api.getCloudflareUsageReport(false)
      : api.getCachedCloudflareUsageReport();
    req
      .then((rep) => {
        if (alive) {
          setInfo(rep.overview);
          setFailed(false);
        }
      })
      .catch(() => {
        if (alive) setFailed(true);
      });
    return () => {
      alive = false;
    };
  }, [open, revision, settingsOpen, syncing, expiredTick]);

  // Single local timeout at cache expiry or UTC daily/monthly reset (zero polling)
  useEffect(() => {
    if (!info?.expiresAt) return;
    const delayMs = Math.max(1000, info.expiresAt - Date.now());
    const id = window.setTimeout(() => setExpiredTick((n) => n + 1), delayMs);
    return () => window.clearTimeout(id);
  }, [info?.expiresAt]);

  useEffect(() => {
    if (!open) return;
    const handleOutside = (e: Event) => {
      if (!rootRef.current?.contains(e.target as Node)) {
        setOpen(false);
      }
    };
    const handleEscape = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      e.stopPropagation();
      setOpen(false);
      triggerRef.current?.focus();
    };
    document.addEventListener("pointerdown", handleOutside);
    document.addEventListener("focusin", handleOutside);
    document.addEventListener("keydown", handleEscape, true);
    return () => {
      document.removeEventListener("pointerdown", handleOutside);
      document.removeEventListener("focusin", handleOutside);
      document.removeEventListener("keydown", handleEscape, true);
    };
  }, [open]);

  const level = failed ? "unknown" : info?.level ?? "unknown";
  const hasAlert = level === "notice" || level === "warning" || level === "critical";
  const compact = info?.compact || "R2 —";
  const message = failed ? t("titlebar.quota.failed") : info?.message ?? compact;

  const r2Bytes = info?.r2StorageBytes ?? null;
  const r2Limit = info?.r2StorageLimitBytes || 10_000_000_000;
  const classA = info?.r2ClassAOps ?? null;
  const classALimit = info?.r2ClassALimitOps || 1_000_000;
  const workers = info?.workersRequestsToday ?? null;
  const workersLimit = info?.workersRequestsLimit || 100_000;
  const localeTag = lang === "ja" ? "ja-JP" : "en-US";

  return (
    <div ref={rootRef} className="quota-inline" data-level={level}>
      <button
        ref={triggerRef}
        type="button"
        className="quota-pill"
        aria-expanded={open}
        aria-controls={open ? "gap-quota-popover" : undefined}
        title={message}
        onClick={() => setOpen((v) => !v)}
      >
        {hasAlert ? <AlertTriangle size={11.5} /> : <Gauge size={11.5} />}
        <span>{compact}</span>
        {hasAlert && <b aria-hidden="true">!</b>}
      </button>

      {open && (
        <section
          id="gap-quota-popover"
          className="quota-popover"
          role="region"
          aria-label={t("titlebar.quota.title")}
        >
          <div className="quota-popover-head">
            <strong>{t("titlebar.quota.title")}</strong>
            {onOpenSettings && (
              <button
                type="button"
                className="quota-link-btn"
                onClick={() => {
                  setOpen(false);
                  onOpenSettings();
                }}
              >
                {t("titlebar.quota.settingsBtn")}
              </button>
            )}
          </div>

          <div className="quota-status-banner" role="status">
            {message}
          </div>

          <QuotaMeter
            label={
              info?.isEstimatedStorage
                ? t("titlebar.quota.r2StorageEst")
                : t("titlebar.quota.r2Storage")
            }
            amount={r2Bytes}
            limit={r2Limit}
            valueText={`${formatCloudflareDecimalBytes(r2Bytes ?? 0)} / 10 GB`}
            unfetchedLabel={t("titlebar.quota.unfetched")}
          />

          <QuotaMeter
            label={t("titlebar.quota.r2ClassA")}
            amount={classA}
            limit={classALimit}
            valueText={`${(classA ?? 0).toLocaleString(localeTag)} / ${classALimit.toLocaleString(localeTag)}`}
            unfetchedLabel={t("titlebar.quota.unfetched")}
          />

          <QuotaMeter
            label={t("titlebar.quota.workersToday")}
            amount={workers}
            limit={workersLimit}
            valueText={`${(workers ?? 0).toLocaleString(localeTag)} / ${workersLimit.toLocaleString(localeTag)}`}
            unfetchedLabel={t("titlebar.quota.unfetched")}
          />

          <div className="quota-reset-note">{t("titlebar.quota.resetNote")}</div>

          {info && info.details.length > 0 && (
            <dl className="quota-details-list">
              {info.details.map(([k, v]) => (
                <div key={k}>
                  <dt>{k}</dt>
                  <dd>{v}</dd>
                </div>
              ))}
            </dl>
          )}
        </section>
      )}
    </div>
  );
});
