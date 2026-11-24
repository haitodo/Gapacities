import React, { useCallback, useEffect, useRef, useState } from "react";
import { AlertTriangle, DatabaseBackup, KeyRound, Lock, RefreshCw, RotateCcw, ShieldCheck, Upload } from "lucide-react";
import { api, extractErrorMessage } from "../api/client";
import { useI18n } from "../i18n";
import type { BackupSnapshotInfo, SecurityStatus } from "../types/models";
import { clearImageAssetCache } from "../utils/mediaCache";
import { clearMentionTypeMetaCache } from "./BlockEditor";

interface VaultLockScreenProps {
  securityStatus?: SecurityStatus | null;
  onUnlocked: (status: SecurityStatus) => void;
}

export const VaultLockScreen: React.FC<VaultLockScreenProps> = ({ securityStatus, onUnlocked }) => {
  const { lang, setLang, t } = useI18n();
  const [passphrase, setPassphrase] = useState("");
  const [recoveryModeUi, setRecoveryModeUi] = useState(false);
  const [recoveryKey, setRecoveryKey] = useState("");
  const [newPass, setNewPass] = useState("");
  const [confirmNewPass, setConfirmNewPass] = useState("");
  const [nextMode, setNextMode] = useState<"two_factor" | "passphrase">("two_factor");
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  const isTwoFactor = securityStatus?.protectionMode === "two_factor";
  const hasRecoveryKey = Boolean(securityStatus?.hasRecoveryKey);

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    setError(null);
    setSubmitting(true);
    try {
      const status = await api.unlockVault(passphrase);
      setPassphrase("");
      onUnlocked(status);
    } catch (err) {
      setError(extractErrorMessage(err));
    } finally {
      setSubmitting(false);
    }
  };

  const handleRecoverySubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    setError(null);
    if (!recoveryKey.trim()) return;
    if (newPass.length > 0) {
      if (newPass.length < 8) {
        setError(t("settings.security.toast.minLength"));
        return;
      }
      if (newPass !== confirmNewPass) {
        setError(t("settings.security.toast.mismatch"));
        return;
      }
    }
    setSubmitting(true);
    try {
      const status = await api.recoverVaultWithKey(
        recoveryKey.trim(),
        newPass.length > 0 ? newPass : null,
        newPass.length > 0 ? nextMode : null,
      );
      setRecoveryKey("");
      setNewPass("");
      setConfirmNewPass("");
      onUnlocked(status);
    } catch (err) {
      setError(extractErrorMessage(err));
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div className="lock-screen">
      <div className="lock-card" style={{ position: "relative", maxWidth: recoveryModeUi ? 480 : undefined }}>
        <div style={{ position: "absolute", top: 12, right: 12 }}>
          <div className="segmented">
            <button
              type="button"
              className={`seg-btn ${lang === "en" ? "active" : ""}`}
              style={{ height: 22, padding: "0 8px", fontSize: 11 }}
              onClick={() => setLang("en")}
            >
              English
            </button>
            <button
              type="button"
              className={`seg-btn ${lang === "ja" ? "active" : ""}`}
              style={{ height: 22, padding: "0 8px", fontSize: 11 }}
              onClick={() => setLang("ja")}
            >
              日本語
            </button>
          </div>
        </div>
        <div
          style={{
            width: 56,
            height: 56,
            borderRadius: 16,
            background: "var(--accent-soft)",
            color: "var(--accent)",
            display: "flex",
            alignItems: "center",
            justifyContent: "center",
            margin: "10px auto 16px",
          }}
        >
          {recoveryModeUi ? <KeyRound size={26} /> : <Lock size={26} />}
        </div>
        <h2 style={{ margin: "0 0 6px", fontFamily: "var(--font-display)" }}>
          {recoveryModeUi ? t("lock.recoveryTitle") : t("lock.title")}
        </h2>
        <p style={{ margin: "0 0 20px", fontSize: 13, color: "var(--text-secondary)" }}>
          {recoveryModeUi
            ? t("lock.recoveryDesc")
            : isTwoFactor
              ? t("lock.descTwoFactor")
              : t("lock.descPassphrase")}
        </p>

        {!recoveryModeUi ? (
          <form onSubmit={handleSubmit}>
            <input
              type="password"
              autoFocus
              className="form-input"
              style={{ width: "100%", marginBottom: 12, textAlign: "center" }}
              value={passphrase}
              onChange={(e) => setPassphrase(e.target.value)}
              placeholder={t("lock.placeholder")}
            />
            {error && (
              <div style={{ color: "var(--danger)", fontSize: 12.5, marginBottom: 12 }}>{error}</div>
            )}
            <button
              type="submit"
              className="btn btn-primary"
              style={{ width: "100%", height: 38 }}
              disabled={submitting || !passphrase}
            >
              {submitting
                ? isTwoFactor
                  ? t("lock.derivingTwoFactor")
                  : t("lock.verifying")
                : t("lock.unlock")}
            </button>
          </form>
        ) : (
          <form onSubmit={handleRecoverySubmit} style={{ textAlign: "left" }}>
            <div className="form-field" style={{ marginBottom: 10 }}>
              <label>{t("lock.recoveryKeyLabel")}</label>
              <input
                type="text"
                autoFocus
                className="form-input"
                style={{ width: "100%", fontFamily: "var(--font-mono)", fontSize: 12.5, letterSpacing: "0.04em" }}
                value={recoveryKey}
                onChange={(e) => setRecoveryKey(e.target.value)}
                placeholder={t("lock.recoveryKeyPlaceholder")}
                spellCheck={false}
                autoComplete="off"
              />
            </div>
            <div className="form-field" style={{ marginBottom: 8 }}>
              <label>{t("lock.recoveryNewPassLabel")}</label>
              <input
                type="password"
                className="form-input"
                style={{ width: "100%", marginBottom: 6 }}
                value={newPass}
                onChange={(e) => setNewPass(e.target.value)}
                placeholder={t("lock.recoveryNewPassPlaceholder")}
              />
              {newPass.length > 0 && (
                <>
                  <input
                    type="password"
                    className="form-input"
                    style={{ width: "100%", marginBottom: 8 }}
                    value={confirmNewPass}
                    onChange={(e) => setConfirmNewPass(e.target.value)}
                    placeholder={t("lock.recoveryConfirmPlaceholder")}
                  />
                  <div className="segmented" style={{ width: "100%", marginBottom: 4 }}>
                    <button
                      type="button"
                      className={`seg-btn ${nextMode === "two_factor" ? "active" : ""}`}
                      style={{ flex: 1, fontSize: 11.5 }}
                      onClick={() => setNextMode("two_factor")}
                    >
                      2FA (DPAPI × Argon2id)
                    </button>
                    <button
                      type="button"
                      className={`seg-btn ${nextMode === "passphrase" ? "active" : ""}`}
                      style={{ flex: 1, fontSize: 11.5 }}
                      onClick={() => setNextMode("passphrase")}
                    >
                      Argon2id
                    </button>
                  </div>
                </>
              )}
            </div>
            {error && (
              <div style={{ color: "var(--danger)", fontSize: 12.5, marginBottom: 10 }}>{error}</div>
            )}
            <button
              type="submit"
              className="btn btn-primary"
              style={{ width: "100%", height: 38 }}
              disabled={submitting || !recoveryKey.trim()}
            >
              {submitting ? t("lock.recoverySubmitting") : t("lock.recoverySubmit")}
            </button>
          </form>
        )}

        {hasRecoveryKey && (
          <div style={{ marginTop: 12 }}>
            <button
              type="button"
              className="btn btn-ghost btn-sm"
              style={{ fontSize: 12, color: "var(--accent)" }}
              onClick={() => {
                setError(null);
                setRecoveryModeUi((v) => !v);
              }}
            >
              {recoveryModeUi ? t("lock.backToPassphrase") : t("lock.useRecoveryKey")}
            </button>
          </div>
        )}

        <div
          style={{
            marginTop: 14,
            display: "inline-flex",
            alignItems: "center",
            gap: 5,
            fontSize: 11.5,
            color: "var(--text-muted)",
          }}
        >
          <ShieldCheck size={13} />
          {isTwoFactor
            ? "ChaCha20-Poly1305 Full-DB · DPAPI × Argon2id (HKDF) · VirtualLock + Zeroize"
            : "ChaCha20-Poly1305 Full-DB · Argon2id · AES-256-GCM · VirtualLock + Zeroize"}
        </div>
      </div>
    </div>
  );
};

interface VaultRecoveryScreenProps {
  securityStatus: SecurityStatus;
  onRecovered: () => void;
}

function formatBytes(n: number): string {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${(n / (1024 * 1024)).toFixed(2)} MB`;
}

export const VaultRecoveryScreen: React.FC<VaultRecoveryScreenProps> = ({
  securityStatus,
  onRecovered,
}) => {
  const { lang, setLang, t } = useI18n();
  const [snapshots, setSnapshots] = useState<BackupSnapshotInfo[]>([]);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const [archivePass, setArchivePass] = useState("");
  const [message, setMessage] = useState<{ kind: "error" | "info"; text: string } | null>(null);
  const loadSeqRef = useRef(0);

  const loadSnapshots = useCallback(async () => {
    const seq = ++loadSeqRef.current;
    setLoading(true);
    try {
      const list = await api.listSnapshots(false);
      if (loadSeqRef.current === seq) setSnapshots(list);
    } catch (err) {
      if (loadSeqRef.current === seq) {
        setMessage({ kind: "error", text: extractErrorMessage(err) });
      }
    } finally {
      if (loadSeqRef.current === seq) setLoading(false);
    }
  }, []);

  useEffect(() => {
    void loadSnapshots();
  }, [loadSnapshots]);

  const handleRestoreSnapshot = async (filename: string) => {
    setBusy(true);
    setMessage(null);
    try {
      await api.restoreSnapshot(filename);
      clearImageAssetCache();
      clearMentionTypeMetaCache();
      onRecovered();
    } catch (err) {
      setMessage({ kind: "error", text: extractErrorMessage(err) });
    } finally {
      setBusy(false);
    }
  };

  const handleImportArchive = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!archivePass) {
      setMessage({ kind: "error", text: t("recovery.enterPassphrase") });
      return;
    }
    setBusy(true);
    setMessage(null);
    try {
      const ok = await api.importEncryptedBackupDialog(archivePass);
      if (ok) {
        setArchivePass("");
        clearImageAssetCache();
        clearMentionTypeMetaCache();
        onRecovered();
      }
    } catch (err) {
      setMessage({ kind: "error", text: extractErrorMessage(err) });
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="lock-screen">
      <div className="lock-card" style={{ maxWidth: 620, width: "92%", textAlign: "left" }}>
        <div style={{ display: "flex", alignItems: "flex-start", justifyContent: "space-between", gap: 12, marginBottom: 14 }}>
          <div style={{ display: "flex", alignItems: "center", gap: 12 }}>
            <div
              style={{
                width: 44,
                height: 44,
                borderRadius: 12,
                background: "var(--danger-soft)",
                color: "var(--danger)",
                display: "flex",
                alignItems: "center",
                justifyContent: "center",
                flexShrink: 0,
              }}
            >
              <AlertTriangle size={22} />
            </div>
            <div>
              <h2 style={{ margin: 0, fontSize: 18, fontFamily: "var(--font-display)" }}>
                {t("recovery.title")}
              </h2>
              <p style={{ margin: "3px 0 0", fontSize: 12.5, color: "var(--text-secondary)" }}>
                {t("recovery.subtitle")}
              </p>
            </div>
          </div>
          <div className="segmented" style={{ flexShrink: 0 }}>
            <button
              type="button"
              className={`seg-btn ${lang === "en" ? "active" : ""}`}
              style={{ height: 22, padding: "0 8px", fontSize: 11 }}
              onClick={() => setLang("en")}
            >
              English
            </button>
            <button
              type="button"
              className={`seg-btn ${lang === "ja" ? "active" : ""}`}
              style={{ height: 22, padding: "0 8px", fontSize: 11 }}
              onClick={() => setLang("ja")}
            >
              日本語
            </button>
          </div>
        </div>

        {securityStatus.recoveryError && (
          <div
            style={{
              padding: "10px 12px",
              borderRadius: 8,
              background: "var(--danger-soft)",
              color: "var(--danger)",
              fontSize: 12,
              fontFamily: "var(--font-mono)",
              marginBottom: 14,
              wordBreak: "break-word",
            }}
          >
            {securityStatus.recoveryError}
          </div>
        )}

        {message && (
          <div
            style={{
              padding: "8px 12px",
              borderRadius: 8,
              background: message.kind === "error" ? "var(--danger-soft)" : "var(--accent-soft)",
              color: message.kind === "error" ? "var(--danger)" : "var(--accent)",
              fontSize: 12.5,
              marginBottom: 12,
            }}
          >
            {message.text}
          </div>
        )}

        <div style={{ marginBottom: 16 }}>
          <div
            style={{
              display: "flex",
              alignItems: "center",
              justifyContent: "space-between",
              marginBottom: 8,
            }}
          >
            <div style={{ display: "flex", alignItems: "center", gap: 6, fontWeight: 650, fontSize: 13 }}>
              <DatabaseBackup size={14} /> {t("recovery.snapshotsHeading", { count: snapshots.length })}
            </div>
            <button type="button" className="btn btn-sm" onClick={loadSnapshots} disabled={loading || busy}>
              <RefreshCw size={12} /> {t("common.refresh")}
            </button>
          </div>

          {loading ? (
            <div style={{ fontSize: 12.5, color: "var(--text-muted)", padding: "12px 0" }}>
              {t("recovery.searchingSnapshots")}
            </div>
          ) : snapshots.length === 0 ? (
            <div
              style={{
                fontSize: 12.5,
                color: "var(--text-muted)",
                padding: 12,
                borderRadius: 8,
                border: "1px dashed var(--border-base)",
              }}
            >
              {t("recovery.noSnapshots")}
            </div>
          ) : (
            <div style={{ display: "flex", flexDirection: "column", gap: 6, maxHeight: 220, overflowY: "auto" }}>
              {snapshots.map((snap) => (
                <div
                  key={snap.filename}
                  style={{
                    display: "flex",
                    alignItems: "center",
                    justifyContent: "space-between",
                    gap: 10,
                    padding: "8px 10px",
                    borderRadius: 8,
                    border: "1px solid var(--border-base)",
                    background: "var(--bg-front)",
                    fontSize: 12,
                  }}
                >
                  <div style={{ minWidth: 0 }}>
                    <div style={{ fontWeight: 600, fontFamily: "var(--font-mono)", fontSize: 11.5 }}>
                      {snap.filename}
                    </div>
                    <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                      {snap.kind} · {formatBytes(snap.sizeBytes)} ·{" "}
                      {snap.verified ? t("recovery.verified") : t("recovery.unverified")}
                    </div>
                  </div>
                  <button
                    type="button"
                    className="btn btn-sm btn-primary"
                    disabled={busy}
                    onClick={() => handleRestoreSnapshot(snap.filename)}
                  >
                    <RotateCcw size={12} /> {t("recovery.restoreSnapshot")}
                  </button>
                </div>
              ))}
            </div>
          )}
        </div>

        <form
          onSubmit={handleImportArchive}
          style={{
            borderTop: "1px solid var(--border-subtle)",
            paddingTop: 14,
          }}
        >
          <div style={{ fontWeight: 650, fontSize: 13, marginBottom: 6 }}>
            {t("recovery.archiveHeading")}
          </div>
          <div style={{ display: "flex", gap: 8, alignItems: "center" }}>
            <input
              type="password"
              className="form-input"
              style={{ flex: 1, height: 32, fontSize: 12.5 }}
              value={archivePass}
              onChange={(e) => setArchivePass(e.target.value)}
              placeholder={t("recovery.archivePlaceholder")}
            />
            <button type="submit" className="btn btn-sm" disabled={busy || !archivePass}>
              <Upload size={13} /> {t("recovery.chooseArchive")}
            </button>
          </div>
        </form>
      </div>
    </div>
  );
};
