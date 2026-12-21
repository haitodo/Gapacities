import React, { useCallback, useEffect, useMemo, useState } from "react";
import {
  AlertTriangle,
  Check,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Cloud,
  Copy,
  KeyRound,
  Laptop,
  Loader2,
  QrCode,
  RefreshCw,
  ShieldAlert,
  ShieldCheck,
  Smartphone,
  Trash2,
  Wifi,
} from "lucide-react";
import { api, extractErrorMessage } from "../api/client";
import { useI18n } from "../i18n";
import type {
  PairingInviteBundle,
  PairingJoinPrepared,
  PairingJoinRequest,
  PendingJoinCandidate,
  SyncMember,
  SyncStatusSummary,
  WorkerPingStatus,
} from "../types/models";
import { flushAllPendingSaves } from "../utils/flushRegistry";
import { generateQrSvgPath } from "../utils/qrSvg";

interface SyncSettingsPanelProps {
  autoSyncEnabled: boolean;
  onToggleAutoSync: (enabled: boolean) => void;
  onOpenCloudflareSettings?: () => void;
  onWorkspaceMutated: () => void;
  onVaultReplaced?: () => void;
  onToast: (msg: string, kind?: "info" | "success" | "error") => void;
}

export const SyncSettingsPanel: React.FC<SyncSettingsPanelProps> = ({
  autoSyncEnabled,
  onToggleAutoSync,
  onOpenCloudflareSettings,
  onWorkspaceMutated,
  onVaultReplaced,
  onToast,
}) => {
  const { t, lang } = useI18n();

  const [status, setStatus] = useState<SyncStatusSummary | null>(null);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);

  // Setup mode tabs when not initialized: 0 = Genesis, 1 = Join, 2 = Shamir Recovery
  const [setupTab, setSetupTab] = useState<0 | 1 | 2>(0);
  const [deviceName, setDeviceName] = useState("Windows Studio");
  const [workerUrl, setWorkerUrl] = useState("");
  const [bootstrapToken, setBootstrapToken] = useState("");
  const [showBootstrapField, setShowBootstrapField] = useState(false);
  const [pingResult, setPingResult] = useState<WorkerPingStatus | null>(null);
  const [pinging, setPinging] = useState(false);

  // Generated Shamir 2-of-3 shares right after Genesis init
  const [shamirShares, setShamirShares] = useState<string[]>([]);
  const [copiedKey, setCopiedKey] = useState<string | null>(null);

  // Admin Pairing Invite & Auto-Polled Join Candidate
  const [inviteBundle, setInviteBundle] = useState<PairingInviteBundle | null>(null);
  const [polledCandidate, setPolledCandidate] = useState<PendingJoinCandidate | null>(null);
  const [manualJoinOpen, setManualJoinOpen] = useState(false);
  const [manualJoinJson, setManualJoinJson] = useState("");
  const [manualPskB64, setManualPskB64] = useState("");

  // Joining Existing Vault state
  const [joinCodeInput, setJoinCodeInput] = useState("");
  const [preparedJoin, setPreparedJoin] = useState<PairingJoinPrepared | null>(null);

  // Shamir Recovery form
  const [recShareA, setRecShareA] = useState("");
  const [recShareB, setRecShareB] = useState("");
  const [recVaultId, setRecVaultId] = useState("");

  const copyText = useCallback(
    async (text: string, key: string) => {
      try {
        await navigator.clipboard.writeText(text);
        setCopiedKey(key);
        window.setTimeout(() => {
          setCopiedKey((cur) => (cur === key ? null : cur));
        }, 2000);
      } catch (e) {
        onToast(extractErrorMessage(e, lang), "error");
      }
    },
    [lang, onToast],
  );

  const refreshStatus = useCallback(async () => {
    try {
      const st = await api.getSyncStatus();
      setStatus(st);
      if (st.workerEndpoint && !workerUrl) {
        setWorkerUrl(st.workerEndpoint);
      }
      if (!st.initialized && st.hasPendingJoin) {
        setSetupTab(1);
      }
    } catch (e) {
      onToast(extractErrorMessage(e, lang), "error");
    } finally {
      setLoading(false);
    }
  }, [lang, onToast, workerUrl]);

  useEffect(() => {
    void refreshStatus();
  }, []);

  // Auto-poll Worker rendezvous every 2.5s while an invite is active and unapproved!
  useEffect(() => {
    if (!status?.initialized) return;
    if (!inviteBundle && !status.hasPendingInvite) return;
    let alive = true;
    const pollOnce = async () => {
      try {
        const cand = await api.pollSyncPairingJoin();
        if (alive && cand) {
          setPolledCandidate(cand);
        }
      } catch {
        // Silent during background rendezvous poll
      }
    };
    void pollOnce();
    const timer = window.setInterval(pollOnce, 2500);
    return () => {
      alive = false;
      window.clearInterval(timer);
    };
  }, [status?.initialized, status?.hasPendingInvite, inviteBundle]);

  // Auto-poll completion while waiting for Admin approval on a joining PC!
  useEffect(() => {
    if (status?.initialized) return;
    const activePending = Boolean(preparedJoin || status?.hasPendingJoin);
    if (!activePending || busy) return;
    let alive = true;
    const timer = window.setInterval(async () => {
      if (!alive) return;
      try {
        const rep = await api.completeSyncPairingJoin(null, null);
        if (!alive) return;
        setPreparedJoin(null);
        await refreshStatus();
        (onVaultReplaced ?? onWorkspaceMutated)();
        onToast(t("settings.sync.toast.joined", { seq: rep.headSeq }), "success");
      } catch {
        // Still waiting for admin approval — keep polling quietly
      }
    }, 3000);
    return () => {
      alive = false;
      window.clearInterval(timer);
    };
  }, [status?.initialized, status?.hasPendingJoin, preparedJoin, busy, refreshStatus, onWorkspaceMutated, onToast, t]);

  const qrSvg = useMemo(() => {
    if (!inviteBundle?.compactCode) return null;
    try {
      // ISO/IEC 18004 standard 4-module quiet zone for fast phone camera recognition
      return generateQrSvgPath(inviteBundle.compactCode, 4);
    } catch {
      return null;
    }
  }, [inviteBundle?.compactCode]);

  const handlePing = async (targetUrl?: string) => {
    const u = (targetUrl ?? workerUrl).trim();
    if (!u) return;
    setPinging(true);
    setPingResult(null);
    try {
      const res = await api.pingSyncWorker(u);
      setPingResult(res);
      if (res.bootstrapProtected) {
        setShowBootstrapField(true);
      }
    } catch (e) {
      onToast(extractErrorMessage(e, lang), "error");
    } finally {
      setPinging(false);
    }
  };

  const handleInitGenesis = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!deviceName.trim() || !workerUrl.trim()) return;
    setBusy(true);
    try {
      await flushAllPendingSaves(2000);
      const shares = await api.initSyncGenesis(
        deviceName.trim(),
        workerUrl.trim(),
        bootstrapToken.trim() || null,
      );
      setShamirShares(shares);
      setBootstrapToken("");
      await refreshStatus();
      onToast(t("settings.sync.toast.initialized"), "success");
    } catch (err) {
      onToast(extractErrorMessage(err, lang), "error");
    } finally {
      setBusy(false);
    }
  };

  const handleSyncNow = async () => {
    setBusy(true);
    try {
      await flushAllPendingSaves(2000);
      const rep = await api.runSyncNow();
      await refreshStatus();
      if (rep.pulledCommits > 0 || rep.appliedNormalOps > 0 || rep.appliedConfidentialOps > 0) {
        onWorkspaceMutated();
      }
      onToast(t("settings.sync.toast.synced", { seq: rep.headSeq }), "success");
    } catch (err) {
      onToast(extractErrorMessage(err, lang), "error");
      await refreshStatus();
    } finally {
      setBusy(false);
    }
  };

  const handleCreateInvite = async () => {
    setBusy(true);
    try {
      const bundle = await api.createSyncPairingInvite();
      setInviteBundle(bundle);
      setPolledCandidate(null);
      await refreshStatus();
      onToast(t("settings.sync.toast.inviteCreated"), "success");
    } catch (err) {
      onToast(extractErrorMessage(err, lang), "error");
    } finally {
      setBusy(false);
    }
  };

  const handleApproveCandidate = async (req: PairingJoinRequest, explicitPsk?: string | null) => {
    setBusy(true);
    try {
      const seq = await api.approveSyncPairingJoin(req, explicitPsk ?? null);
      setPolledCandidate(null);
      setInviteBundle(null);
      setManualJoinJson("");
      setManualPskB64("");
      await refreshStatus();
      onToast(t("settings.sync.toast.approved", { seq }), "success");
    } catch (err) {
      onToast(extractErrorMessage(err, lang), "error");
    } finally {
      setBusy(false);
    }
  };

  const handlePrepareJoin = async () => {
    if (!joinCodeInput.trim()) return;
    setBusy(true);
    try {
      const prep = await api.prepareSyncPairingJoin(
        joinCodeInput.trim(),
        deviceName.trim() || "Windows Studio",
      );
      setPreparedJoin(prep);
      await refreshStatus();
      onToast(t("settings.sync.toast.joinPrepared", { sas: prep.sasCode }), "info");
    } catch (err) {
      onToast(extractErrorMessage(err, lang), "error");
    } finally {
      setBusy(false);
    }
  };

  const handleCompleteJoin = async () => {
    setBusy(true);
    try {
      const rep = await api.completeSyncPairingJoin(null, null);
      setPreparedJoin(null);
      setJoinCodeInput("");
      await refreshStatus();
      (onVaultReplaced ?? onWorkspaceMutated)();
      onToast(t("settings.sync.toast.joined", { seq: rep.headSeq }), "success");
    } catch (err) {
      onToast(extractErrorMessage(err, lang), "error");
    } finally {
      setBusy(false);
    }
  };

  const handleRevoke = async (targetDeviceId: string, displayName: string) => {
    if (!window.confirm(t("settings.sync.revokeConfirm", { name: displayName }))) return;
    setBusy(true);
    try {
      const epoch = await api.revokeSyncMember(targetDeviceId);
      await refreshStatus();
      onToast(t("settings.sync.toast.revoked", { epoch }), "info");
    } catch (err) {
      onToast(extractErrorMessage(err, lang), "error");
    } finally {
      setBusy(false);
    }
  };

  const handleRecoverShamir = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!recShareA.trim() || !recShareB.trim() || !recVaultId.trim() || !workerUrl.trim()) return;
    setBusy(true);
    try {
      const rep = await api.recoverSyncFromShamir(
        recShareA.trim(),
        recShareB.trim(),
        recVaultId.trim(),
        deviceName.trim() || "Windows Recovery",
        workerUrl.trim(),
      );
      setRecShareA("");
      setRecShareB("");
      await refreshStatus();
      (onVaultReplaced ?? onWorkspaceMutated)();
      onToast(t("settings.sync.toast.recovered", { seq: rep.headSeq }), "success");
    } catch (err) {
      onToast(extractErrorMessage(err, lang), "error");
    } finally {
      setBusy(false);
    }
  };

  if (loading) {
    return (
      <div style={{ display: "flex", alignItems: "center", gap: 8, padding: 24, color: "var(--text-muted)" }}>
        <Loader2 size={16} className="spin" />
        <span>{t("common.loading")}</span>
      </div>
    );
  }

  const activeSas = preparedJoin?.sasCode ?? status?.pendingJoinSas;

  const members = status?.members ?? [];
  const activeMembers = members.filter((member) => member.status === "active");
  const revokedMembers = members.filter((member) => member.status !== "active");

  const renderMember = (member: SyncMember) => {
    const isSelf = member.deviceId === status?.localDeviceId;
    const isRevoked = member.status !== "active";
    return (
      <div
        key={member.deviceId}
        style={{
          display: "flex",
          alignItems: "center",
          justifyContent: "space-between",
          gap: 10,
          padding: "9px 12px",
          borderRadius: "var(--radius-sm)",
          background: "var(--bg-el-subtle)",
          opacity: isRevoked ? 0.58 : 1,
        }}
      >
        <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
          {member.platform === "android" ? <Smartphone size={15} /> : <Laptop size={15} />}
          <div>
            <div style={{ display: "flex", alignItems: "center", gap: 6, fontWeight: 600, fontSize: 13 }}>
              <span>{member.displayName}</span>
              {isSelf && (
                <span className="settings-nav-badge success">{t("settings.sync.thisDeviceBadge")}</span>
              )}
            </div>
            <div style={{ fontSize: 11, color: "var(--text-muted)", fontFamily: "var(--font-mono)" }}>
              ord={member.writerOrd} · id={member.deviceId.slice(0, 14)}… · added=#{member.addedAtSeq}
            </div>
          </div>
        </div>
        {!isSelf && !isRevoked && (
          <button
            type="button"
            className="btn btn-sm"
            style={{ color: "var(--danger)" }}
            disabled={busy}
            onClick={() => void handleRevoke(member.deviceId, member.displayName)}
          >
            <Trash2 size={12} />
            <span>{t("settings.sync.revokeBtn")}</span>
          </button>
        )}
      </div>
    );
  };

  return (
    <div>
      <div className="settings-section-title">{t("settings.sync.title")}</div>
      <div className="settings-section-desc">{t("settings.sync.subtitle")}</div>

      {/* Quarantine Alert */}
      {status?.quarantinedReason && (
        <div
          className="settings-card"
          style={{
            borderColor: "var(--danger)",
            background: "rgba(239, 68, 68, 0.08)",
            marginBottom: 14,
          }}
        >
          <div style={{ display: "flex", alignItems: "center", gap: 8, color: "var(--danger)", fontWeight: 600, fontSize: 13 }}>
            <ShieldAlert size={16} />
            <span>{t("settings.sync.quarantineTitle")}</span>
          </div>
          <div style={{ fontSize: 12, color: "var(--text-secondary)", marginTop: 6, fontFamily: "var(--font-mono)" }}>
            {status.quarantinedReason}
          </div>
        </div>
      )}

      {/* R2 Free-Tier Hard-Brake Pause Notice */}
      {status?.quotaPausedReason && (
        <div
          className="settings-card"
          style={{
            borderColor: "var(--warning, #d97706)",
            background: "rgba(217, 119, 6, 0.08)",
            marginBottom: 14,
          }}
        >
          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8, flexWrap: "wrap" }}>
            <div style={{ display: "flex", alignItems: "center", gap: 8, color: "var(--warning, #d97706)", fontWeight: 600, fontSize: 13 }}>
              <AlertTriangle size={15} />
              <span>{status.quotaPausedReason}</span>
            </div>
            {onOpenCloudflareSettings && (
              <button
                type="button"
                className="btn btn-sm"
                onClick={onOpenCloudflareSettings}
              >
                {t("settings.sync.quotaPausedLink")}
              </button>
            )}
          </div>
        </div>
      )}

      {/* Shamir 2-of-3 Recovery Kit Display (shown immediately after Genesis initialization) */}
      {shamirShares.length > 0 && (
        <div
          className="settings-card"
          style={{
            borderColor: "var(--warning, #d97706)",
            background: "rgba(217, 119, 6, 0.08)",
            marginBottom: 16,
          }}
        >
          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8, marginBottom: 6 }}>
            <div style={{ display: "flex", alignItems: "center", gap: 7, fontWeight: 700, fontSize: 13.5, color: "var(--warning, #d97706)" }}>
              <KeyRound size={15} />
              <span>{t("settings.sync.shamirBannerTitle")}</span>
            </div>
            <button
              type="button"
              className="btn btn-sm"
              onClick={() => {
                const sheet = [
                  "Gapacities v3 — 2-of-3 Shamir Owner Recovery Kit",
                  `Vault ID: ${status?.syncVaultIdHex ?? ""}`,
                  `Worker URL: ${status?.workerEndpoint ?? workerUrl}`,
                  "",
                  ...shamirShares.map((s, idx) => `Share #${idx + 1}: ${s}`),
                ].join("\n");
                void copyText(sheet, "all_shares");
              }}
            >
              {copiedKey === "all_shares" ? <Check size={13} /> : <Copy size={13} />}
              <span>{t("settings.sync.copyAllSharesBtn")}</span>
            </button>
          </div>
          <div style={{ fontSize: 12, color: "var(--text-secondary)", lineHeight: 1.55, marginBottom: 10 }}>
            {t("settings.sync.shamirBannerDesc")}
          </div>
          <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
            {shamirShares.map((share, i) => (
              <div
                key={i}
                style={{
                  display: "flex",
                  alignItems: "center",
                  justifyContent: "space-between",
                  gap: 8,
                  padding: "7px 10px",
                  borderRadius: "var(--radius-sm)",
                  background: "var(--bg-front)",
                  border: "1px solid var(--border-subtle)",
                  fontFamily: "var(--font-mono)",
                  fontSize: 11.5,
                }}
              >
                <span className="selectable" style={{ wordBreak: "break-all" }}>
                  <strong>Share #{i + 1}:</strong> {share}
                </span>
                <button
                  type="button"
                  className="btn btn-sm btn-ghost"
                  onClick={() => void copyText(share, `share_${i}`)}
                >
                  {copiedKey === `share_${i}` ? <Check size={12} /> : <Copy size={12} />}
                </button>
              </div>
            ))}
          </div>
        </div>
      )}

      {status?.initialized ? (
        <>
          {/* 1. Active Sync Status & Auto-Sync Controls */}
          <div className="settings-card" style={{ marginBottom: 14 }}>
            <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 12, flexWrap: "wrap", marginBottom: 12 }}>
              <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                <Cloud size={16} style={{ color: "var(--accent)" }} />
                <span style={{ fontWeight: 600, fontSize: 13.5 }}>
                  HEAD #{status.lastVerifiedHeadSeq} · Epoch #{status.currentKeyEpoch}
                </span>
                {pingResult?.ok && (
                  <span className="settings-nav-badge success">
                    {t("settings.sync.pingOk", { ms: pingResult.latencyMs })}
                  </span>
                )}
              </div>
              <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                <button
                  type="button"
                  className="btn btn-sm"
                  disabled={pinging || busy}
                  onClick={() => void handlePing(status.workerEndpoint)}
                >
                  {pinging ? <Loader2 size={13} className="spin" /> : <Wifi size={13} />}
                  <span>{t("settings.sync.pingBtn")}</span>
                </button>
                <button
                  type="button"
                  className="btn btn-sm btn-primary"
                  disabled={busy}
                  onClick={() => void handleSyncNow()}
                >
                  {busy ? <Loader2 size={13} className="spin" /> : <RefreshCw size={13} />}
                  <span>{busy ? t("settings.sync.syncingBtn") : t("settings.sync.syncNowBtn")}</span>
                </button>
              </div>
            </div>

            <div
              style={{
                display: "grid",
                gridTemplateColumns: "repeat(auto-fit, minmax(210px, 1fr))",
                gap: 8,
                padding: "10px 12px",
                borderRadius: "var(--radius-sm)",
                background: "var(--bg-el-subtle)",
                fontSize: 12,
                marginBottom: 12,
              }}
            >
              <div>
                <div style={{ color: "var(--text-muted)", fontSize: 11 }}>{t("settings.sync.vaultIdLabel")}</div>
                <div style={{ display: "flex", alignItems: "center", gap: 6, marginTop: 2 }}>
                  <code className="selectable" style={{ fontSize: 11 }}>
                    {status.syncVaultIdHex ? `${status.syncVaultIdHex.slice(0, 18)}…` : "—"}
                  </code>
                  {status.syncVaultIdHex && (
                    <button
                      type="button"
                      className="icon-btn"
                      style={{ width: 20, height: 20 }}
                      onClick={() => void copyText(status.syncVaultIdHex!, "vid")}
                      title={status.syncVaultIdHex}
                    >
                      {copiedKey === "vid" ? <Check size={11} /> : <Copy size={11} />}
                    </button>
                  )}
                </div>
              </div>
              <div>
                <div style={{ color: "var(--text-muted)", fontSize: 11 }}>{t("settings.sync.pendingOpsLabel")}</div>
                <div style={{ fontWeight: 600, marginTop: 2 }}>
                  {status.pendingOutboxOps} ops
                  {status.pendingConfidentialInboxPacks > 0 &&
                    ` (+${status.pendingConfidentialInboxPacks} confidential queued)`}
                </div>
              </div>
              <div>
                <div style={{ color: "var(--text-muted)", fontSize: 11 }}>{t("settings.sync.endpointLabel")}</div>
                <div className="selectable" style={{ fontFamily: "var(--font-mono)", fontSize: 11, marginTop: 2, overflow: "hidden", textOverflow: "ellipsis" }}>
                  {status.workerEndpoint}
                </div>
              </div>
            </div>

            <div className="settings-row" style={{ paddingTop: 4, borderTop: "1px solid var(--border-subtle)" }}>
              <div style={{ flex: 1 }}>
                <div className="settings-row-title">{t("settings.sync.autoLabel")}</div>
                <div className="settings-row-desc">{t("settings.sync.autoDesc")}</div>
              </div>
              <label className="switch">
                <input
                  type="checkbox"
                  checked={autoSyncEnabled}
                  onChange={(e) => onToggleAutoSync(e.target.checked)}
                />
                <span className="switch-slider" />
              </label>
            </div>
          </div>

          {/* 2. Pair Android / Secondary PC (QR + Zero-PSK Rendezvous + 6-Digit SAS) */}
          <div className="settings-card" style={{ marginBottom: 14 }}>
            <div style={{ display: "flex", alignItems: "center", gap: 7, fontWeight: 600, fontSize: 13.5, marginBottom: 4 }}>
              <QrCode size={15} style={{ color: "var(--accent)" }} />
              <span>{t("settings.sync.inviteSectionTitle")}</span>
            </div>
            <div style={{ fontSize: 12, color: "var(--text-secondary)", lineHeight: 1.55, marginBottom: 12 }}>
              {t("settings.sync.inviteSectionDesc")}
            </div>

            {/* Auto-Detected Incoming Join Request Banner */}
            {polledCandidate && (
              <div
                style={{
                  padding: 14,
                  borderRadius: "var(--radius-md)",
                  border: "1.5px solid var(--accent)",
                  background: "var(--bg-el-subtle)",
                  marginBottom: 12,
                }}
              >
                <div style={{ display: "flex", alignItems: "center", gap: 8, fontWeight: 700, fontSize: 13.5 }}>
                  <Smartphone size={16} style={{ color: "var(--accent)" }} />
                  <span>
                    {t("settings.sync.incomingJoinTitle")}: {polledCandidate.request.displayName} ({polledCandidate.request.platform})
                  </span>
                </div>
                <div style={{ fontSize: 11.5, color: "var(--text-secondary)", marginTop: 6 }}>
                  {t("settings.sync.sasVerifyLabel")}:
                </div>
                <div
                  style={{
                    fontFamily: "var(--font-mono)",
                    fontSize: 24,
                    fontWeight: 800,
                    letterSpacing: "0.14em",
                    color: "var(--accent)",
                    margin: "6px 0 12px",
                  }}
                >
                  {polledCandidate.sasCode}
                </div>
                <button
                  type="button"
                  className="btn btn-sm btn-primary"
                  disabled={busy}
                  onClick={() => void handleApproveCandidate(polledCandidate.request, null)}
                >
                  {busy ? <Loader2 size={13} className="spin" /> : <ShieldCheck size={14} />}
                  <span>{t("settings.sync.approveJoinBtn")}</span>
                </button>
              </div>
            )}

            <div style={{ display: "flex", flexWrap: "wrap", gap: 8 }}>
              <button
                type="button"
                className="btn btn-sm btn-primary"
                disabled={busy}
                onClick={() => void handleCreateInvite()}
              >
                <QrCode size={13} />
                <span>{t("settings.sync.generateInviteBtn")}</span>
              </button>
              {inviteBundle && (
                <button
                  type="button"
                  className="btn btn-sm"
                  onClick={() => void copyText(inviteBundle.compactCode, "invite_code")}
                >
                  {copiedKey === "invite_code" ? <Check size={13} /> : <Copy size={13} />}
                  <span>{t("settings.sync.copyInviteCodeBtn")}</span>
                </button>
              )}
            </div>

            {inviteBundle && (
              <div
                style={{
                  display: "flex",
                  gap: 16,
                  flexWrap: "wrap",
                  alignItems: "center",
                  marginTop: 14,
                  padding: 12,
                  borderRadius: "var(--radius-sm)",
                  background: "var(--bg-front)",
                  border: "1px solid var(--border-subtle)",
                }}
              >
                {qrSvg && (
                  <div
                    style={{
                      background: "#ffffff",
                      padding: 12,
                      borderRadius: 10,
                      boxShadow: "0 2px 8px rgba(0,0,0,0.16)",
                      flexShrink: 0,
                    }}
                  >
                    <svg
                      role="img"
                      aria-label={t("settings.sync.inviteSectionTitle")}
                      width={228}
                      height={228}
                      viewBox={`0 0 ${qrSvg.viewBoxSize} ${qrSvg.viewBoxSize}`}
                      shapeRendering="crispEdges"
                    >
                      <rect width={qrSvg.viewBoxSize} height={qrSvg.viewBoxSize} fill="#ffffff" />
                      <path d={qrSvg.pathD} fill="#000000" />
                    </svg>
                  </div>
                )}
                <div style={{ flex: 1, minWidth: 220 }}>
                  <div
                    className="selectable"
                    style={{
                      fontFamily: "var(--font-mono)",
                      fontSize: 11,
                      wordBreak: "break-all",
                      padding: "8px 10px",
                      borderRadius: "var(--radius-sm)",
                      background: "var(--bg-el-subtle)",
                      maxHeight: 92,
                      overflowY: "auto",
                    }}
                  >
                    {inviteBundle.compactCode}
                  </div>
                  {inviteBundle.relayRegistered ? (
                    <div style={{ display: "flex", alignItems: "center", gap: 6, fontSize: 11.5, color: "var(--text-muted)", marginTop: 8 }}>
                      <Loader2 size={12} className="spin" />
                      <span>{t("settings.sync.waitingJoinHint")}</span>
                    </div>
                  ) : (
                    <div style={{ display: "flex", alignItems: "center", gap: 6, fontSize: 11.5, color: "var(--warning, #d97706)", marginTop: 8 }}>
                      <AlertTriangle size={13} style={{ flexShrink: 0 }} />
                      <span>{t("settings.sync.relayUnregisteredWarn")}</span>
                    </div>
                  )}
                </div>
              </div>
            )}

            {/* Collapsible Manual Offline Fallback */}
            <div style={{ marginTop: 12 }}>
              <button
                type="button"
                className="btn btn-sm btn-ghost"
                style={{ padding: "2px 6px", fontSize: 11.5 }}
                onClick={() => setManualJoinOpen((v) => !v)}
              >
                {manualJoinOpen ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
                <span>{t("settings.sync.manualJoinToggle")}</span>
              </button>
              {manualJoinOpen && (
                <div style={{ marginTop: 8, display: "flex", flexDirection: "column", gap: 8 }}>
                  <textarea
                    rows={3}
                    className="form-input"
                    style={{ height: "auto", fontFamily: "var(--font-mono)", fontSize: 11.5, padding: 8 }}
                    placeholder='{"syncVaultIdHex": "...", "deviceId": "...", ...}'
                    value={manualJoinJson}
                    onChange={(e) => setManualJoinJson(e.target.value)}
                  />
                  <input
                    className="form-input"
                    style={{ fontFamily: "var(--font-mono)", fontSize: 11.5 }}
                    placeholder="Optional explicit pairingPskB64 (leave blank to use active invite)"
                    value={manualPskB64}
                    onChange={(e) => setManualPskB64(e.target.value)}
                  />
                  <div>
                    <button
                      type="button"
                      className="btn btn-sm"
                      disabled={busy || !manualJoinJson.trim()}
                      onClick={() => {
                        try {
                          const parsed = JSON.parse(manualJoinJson.trim()) as PairingJoinRequest;
                          void handleApproveCandidate(parsed, manualPskB64.trim() || null);
                        } catch (e) {
                          onToast(extractErrorMessage(e, lang), "error");
                        }
                      }}
                    >
                      <Check size={13} />
                      <span>{t("settings.sync.approveJoinBtn")}</span>
                    </button>
                  </div>
                </div>
              )}
            </div>
          </div>

          {/* 3. Registered Sync Devices & 1-Click Revocation */}
          <div className="settings-card">
            <div style={{ fontWeight: 600, fontSize: 13.5, marginBottom: 10 }}>
              {t("settings.sync.membersTitle")} ({activeMembers.length})
            </div>
            <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
              {activeMembers.map(renderMember)}
            </div>
            {revokedMembers.length > 0 && (
              <details key={status.syncVaultIdHex} style={{ marginTop: 12 }}>
                <summary style={{ cursor: "pointer", fontSize: 13, color: "var(--text-secondary)" }}>
                  {t("settings.sync.revokedMembersTitle")} ({revokedMembers.length})
                </summary>
                <div style={{ display: "flex", flexDirection: "column", gap: 8, marginTop: 8 }}>
                  {revokedMembers.map(renderMember)}
                </div>
              </details>
            )}
          </div>
        </>
      ) : (
        /* ==================== INITIAL SYNC SETUP WIZARD ==================== */
        <div className="settings-card">
          <div style={{ display: "flex", gap: 6, marginBottom: 16 }}>
            {(
              [
                [0, t("settings.sync.tab.init")],
                [1, t("settings.sync.tab.join")],
                [2, t("settings.sync.tab.recover")],
              ] as const
            ).map(([idx, label]) => (
              <button
                key={idx}
                type="button"
                className={`btn btn-sm ${setupTab === idx ? "btn-primary" : ""}`}
                style={{ flex: 1, justifyContent: "center" }}
                onClick={() => setSetupTab(idx)}
              >
                <span>{label}</span>
              </button>
            ))}
          </div>

          {setupTab === 0 && (
            <form onSubmit={handleInitGenesis} style={{ display: "flex", flexDirection: "column", gap: 12 }}>
              <div className="form-field">
                <label>{t("settings.sync.deviceNameLabel")}</label>
                <input
                  className="form-input"
                  value={deviceName}
                  onChange={(e) => setDeviceName(e.target.value)}
                  placeholder="Windows Studio"
                  required
                />
              </div>

              <div className="form-field">
                <label>{t("settings.sync.endpointLabel")}</label>
                <div style={{ display: "flex", gap: 8 }}>
                  <input
                    className="form-input"
                    style={{ flex: 1, fontFamily: "var(--font-mono)", fontSize: 12.5 }}
                    value={workerUrl}
                    onChange={(e) => setWorkerUrl(e.target.value)}
                    placeholder="https://gapacities-r2-sync-gate.<your-subdomain>.workers.dev"
                    required
                  />
                  <button
                    type="button"
                    className="btn btn-sm"
                    disabled={pinging || !workerUrl.trim()}
                    onClick={() => void handlePing()}
                  >
                    {pinging ? <Loader2 size={13} className="spin" /> : <Wifi size={13} />}
                    <span>{t("settings.sync.pingBtn")}</span>
                  </button>
                </div>
                {pingResult?.ok && (
                  <div style={{ display: "flex", alignItems: "center", gap: 6, fontSize: 11.5, color: "var(--success)", marginTop: 4 }}>
                    <CheckCircle2 size={13} />
                    <span>
                      {t("settings.sync.pingOk", { ms: pingResult.latencyMs })}
                      {pingResult.bootstrapProtected ? " · BOOTSTRAP_TOKEN Required" : ""}
                    </span>
                  </div>
                )}
              </div>

              {(showBootstrapField || pingResult?.bootstrapProtected) ? (
                <div className="form-field">
                  <label>{t("settings.sync.bootstrapTokenLabel")}</label>
                  <input
                    type="password"
                    className="form-input"
                    value={bootstrapToken}
                    onChange={(e) => setBootstrapToken(e.target.value)}
                    placeholder="BOOTSTRAP_TOKEN"
                  />
                  <div style={{ fontSize: 11.5, color: "var(--text-muted)", marginTop: 2 }}>
                    {t("settings.sync.bootstrapTokenHint")}
                  </div>
                </div>
              ) : (
                <div>
                  <button
                    type="button"
                    className="btn btn-sm btn-ghost"
                    style={{ padding: "2px 6px", fontSize: 11.5 }}
                    onClick={() => setShowBootstrapField(true)}
                  >
                    <KeyRound size={12} />
                    <span>{t("settings.sync.bootstrapTokenLabel")}</span>
                  </button>
                </div>
              )}

              <div>
                <button
                  type="submit"
                  className="btn btn-primary"
                  disabled={busy || !deviceName.trim() || !workerUrl.trim()}
                >
                  {busy ? <Loader2 size={14} className="spin" /> : <ShieldCheck size={14} />}
                  <span>{t("settings.sync.initBtn")}</span>
                </button>
              </div>
            </form>
          )}

          {setupTab === 1 && (
            <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
              <div className="form-field">
                <label>{t("settings.sync.deviceNameLabel")}</label>
                <input
                  className="form-input"
                  value={deviceName}
                  onChange={(e) => setDeviceName(e.target.value)}
                  placeholder="Windows Laptop"
                />
              </div>
              <div className="form-field">
                <label>{t("settings.sync.joinCodeLabel")}</label>
                <textarea
                  rows={3}
                  className="form-input"
                  style={{ height: "auto", fontFamily: "var(--font-mono)", fontSize: 11.5, padding: 8 }}
                  value={joinCodeInput}
                  onChange={(e) => setJoinCodeInput(e.target.value)}
                  placeholder="GAPB3-..."
                />
              </div>

              <div style={{ display: "flex", flexWrap: "wrap", gap: 8 }}>
                <button
                  type="button"
                  className="btn btn-sm btn-primary"
                  disabled={busy || !joinCodeInput.trim()}
                  onClick={() => void handlePrepareJoin()}
                >
                  {busy ? <Loader2 size={13} className="spin" /> : <QrCode size={13} />}
                  <span>{t("settings.sync.prepareJoinBtn")}</span>
                </button>

                <button
                  type="button"
                  className="btn btn-sm"
                  disabled={busy || (!preparedJoin && !status?.hasPendingJoin)}
                  onClick={() => void handleCompleteJoin()}
                >
                  <Check size={13} />
                  <span>{t("settings.sync.completeJoinBtn")}</span>
                </button>
              </div>

              {activeSas && (
                <div
                  style={{
                    padding: 12,
                    borderRadius: "var(--radius-sm)",
                    border: "1px solid var(--accent)",
                    background: "var(--bg-el-subtle)",
                  }}
                >
                  <div style={{ fontSize: 12, color: "var(--text-secondary)" }}>
                    {t("settings.sync.sasVerifyLabel")}:
                  </div>
                  <div
                    style={{
                      fontFamily: "var(--font-mono)",
                      fontSize: 24,
                      fontWeight: 800,
                      letterSpacing: "0.14em",
                      color: "var(--accent)",
                      marginTop: 4,
                    }}
                  >
                    {activeSas}
                  </div>
                </div>
              )}
            </div>
          )}

          {setupTab === 2 && (
            <form onSubmit={handleRecoverShamir} style={{ display: "flex", flexDirection: "column", gap: 10 }}>
              <div className="form-field">
                <label>Share A (GCRK3-...)</label>
                <input
                  className="form-input"
                  style={{ fontFamily: "var(--font-mono)", fontSize: 12 }}
                  value={recShareA}
                  onChange={(e) => setRecShareA(e.target.value)}
                  placeholder="GCRK3-..."
                  required
                />
              </div>
              <div className="form-field">
                <label>Share B (GCRK3-...)</label>
                <input
                  className="form-input"
                  style={{ fontFamily: "var(--font-mono)", fontSize: 12 }}
                  value={recShareB}
                  onChange={(e) => setRecShareB(e.target.value)}
                  placeholder="GCRK3-..."
                  required
                />
              </div>
              <div className="form-field">
                <label>{t("settings.sync.vaultIdLabel")} (64-char Hex)</label>
                <input
                  className="form-input"
                  style={{ fontFamily: "var(--font-mono)", fontSize: 12 }}
                  value={recVaultId}
                  onChange={(e) => setRecVaultId(e.target.value)}
                  placeholder="64-character hex Vault ID"
                  required
                />
              </div>
              <div className="form-field">
                <label>{t("settings.sync.endpointLabel")}</label>
                <input
                  className="form-input"
                  style={{ fontFamily: "var(--font-mono)", fontSize: 12 }}
                  value={workerUrl}
                  onChange={(e) => setWorkerUrl(e.target.value)}
                  placeholder="https://gapacities-r2-sync-gate.<your-subdomain>.workers.dev"
                  required
                />
              </div>
              <div>
                <button
                  type="submit"
                  className="btn btn-primary"
                  disabled={busy || !recShareA.trim() || !recShareB.trim() || !recVaultId.trim() || !workerUrl.trim()}
                >
                  {busy ? <Loader2 size={14} className="spin" /> : <AlertTriangle size={14} />}
                  <span>{t("settings.sync.recoverBtn")}</span>
                </button>
              </div>
            </form>
          )}
        </div>
      )}
    </div>
  );
};
