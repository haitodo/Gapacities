import React, { useEffect, useMemo, useRef, useState } from "react";
import { AlertTriangle, CheckCircle2, Loader2, Trash2, X } from "lucide-react";
import { api, extractErrorMessage } from "../api/client";
import { useI18n } from "../i18n";
import type { DeleteSpaceResult, Space, SpaceDeletionSummary } from "../types/models";
import { flushAllPendingSaves } from "../utils/flushRegistry";
import { getTypeBadgeStyle } from "../utils/palette";
import { StudioIcon } from "./Icon";

export function isSpaceDeleteConfirmationMatched(input: string, spaceName: string): boolean {
  return spaceName.length > 0 && input === spaceName;
}

function formatBytes(n: number): string {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  if (n < 1024 * 1024 * 1024) return `${(n / (1024 * 1024)).toFixed(2)} MB`;
  return `${(n / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

interface DeleteSpaceConfirmModalProps {
  space: Space;
  totalSpaces: number;
  onClose: () => void;
  onDeleted: (result: DeleteSpaceResult, deletedSpaceName: string) => void;
  onToast: (msg: string, kind?: "info" | "success" | "error") => void;
}

export const DeleteSpaceConfirmModal: React.FC<DeleteSpaceConfirmModalProps> = ({
  space,
  totalSpaces,
  onClose,
  onDeleted,
  onToast,
}) => {
  const { t } = useI18n();
  const [step, setStep] = useState<1 | 2>(1);
  const [summary, setSummary] = useState<SpaceDeletionSummary | null>(null);
  const [loadingSummary, setLoadingSummary] = useState(true);
  const [confirmInput, setConfirmInput] = useState("");
  const [deleting, setDeleting] = useState(false);
  const inputRef = useRef<HTMLInputElement | null>(null);

  useEffect(() => {
    let alive = true;
    setLoadingSummary(true);
    api
      .getSpaceDeletionSummary(space.id)
      .then((res) => {
        if (alive) setSummary(res);
      })
      .catch((err) => {
        if (alive) onToast(extractErrorMessage(err), "error");
      })
      .finally(() => {
        if (alive) setLoadingSummary(false);
      });
    return () => {
      alive = false;
    };
  }, [space.id, onToast]);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        if (!deleting) onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [deleting, onClose]);

  useEffect(() => {
    if (step === 2) {
      requestAnimationFrame(() => inputRef.current?.focus());
    }
  }, [step]);

  const effectiveSpaceName = summary?.spaceName ?? space.name;
  const canDelete = summary ? summary.canDelete : totalSpaces > 1;
  const isMatched = isSpaceDeleteConfirmationMatched(confirmInput, effectiveSpaceName);

  const statChips = useMemo(() => {
    if (!summary) return [];
    const items: string[] = [];
    if (summary.objectCount > 0) {
      items.push(t("settings.space.deleteModal.statObjects", { count: summary.objectCount }));
    }
    if (summary.trashCount > 0) {
      items.push(t("settings.space.deleteModal.statTrash", { count: summary.trashCount }));
    }
    if (summary.fileAssetCount > 0) {
      items.push(
        t("settings.space.deleteModal.statFiles", {
          count: summary.fileAssetCount,
          size: formatBytes(summary.blobDiskBytes),
        }),
      );
    }
    if (summary.customTypeCount > 0) {
      items.push(t("settings.space.deleteModal.statTypes", { count: summary.customTypeCount }));
    }
    if (summary.tagCount > 0) {
      items.push(t("settings.space.deleteModal.statTags", { count: summary.tagCount }));
    }
    if (summary.collectionCount > 0) {
      items.push(
        t("settings.space.deleteModal.statCollections", { count: summary.collectionCount }),
      );
    }
    if (summary.templateCount > 0) {
      items.push(t("settings.space.deleteModal.statTemplates", { count: summary.templateCount }));
    }
    return items;
  }, [summary, t]);

  const handleConfirmDelete = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!canDelete || !isMatched || deleting) return;
    setDeleting(true);
    try {
      await flushAllPendingSaves(1500).catch(() => {});
      const result = await api.deleteSpace({
        spaceId: space.id,
        confirmName: confirmInput,
      });
      onDeleted(result, effectiveSpaceName);
    } catch (err) {
      onToast(extractErrorMessage(err), "error");
      setDeleting(false);
    }
  };

  return (
    <div
      className="modal-backdrop delete-space-backdrop"
      onClick={() => {
        if (!deleting) onClose();
      }}
    >
      <div
        className="modal-card delete-space-modal"
        role="dialog"
        aria-modal="true"
        aria-labelledby="delete-space-modal-title"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="delete-space-modal-header">
          <div style={{ display: "flex", alignItems: "center", gap: 8, minWidth: 0 }}>
            <AlertTriangle size={16} style={{ color: "var(--danger)", flexShrink: 0 }} />
            <span
              id="delete-space-modal-title"
              style={{
                fontWeight: 700,
                fontSize: 14.5,
                overflow: "hidden",
                textOverflow: "ellipsis",
                whiteSpace: "nowrap",
              }}
            >
              {t("settings.space.deleteModal.title", { name: effectiveSpaceName })}
            </span>
          </div>
          <div style={{ display: "flex", alignItems: "center", gap: 8, flexShrink: 0 }}>
            <span className="delete-space-step-badge">
              {t("settings.space.deleteModal.stepBadge", { current: step, total: 2 })}
            </span>
            <button
              type="button"
              className="icon-btn"
              disabled={deleting}
              onClick={onClose}
              title={t("common.closeEsc")}
            >
              <X size={15} />
            </button>
          </div>
        </div>

        {/* Target Space Identity Banner */}
        <div className="delete-space-identity">
          <div className="delete-space-identity-icon" style={getTypeBadgeStyle(space.color)}>
            <StudioIcon name={space.icon} size={18} color={space.color} />
          </div>
          <div style={{ minWidth: 0, flex: 1 }}>
            <div
              style={{
                fontWeight: 700,
                fontSize: 14.5,
                color: "var(--text-primary)",
                overflow: "hidden",
                textOverflow: "ellipsis",
                whiteSpace: "nowrap",
              }}
            >
              {effectiveSpaceName}
            </div>
            {space.description.trim() && (
              <div
                style={{
                  fontSize: 12,
                  color: "var(--text-muted)",
                  marginTop: 2,
                  overflow: "hidden",
                  textOverflow: "ellipsis",
                  whiteSpace: "nowrap",
                }}
              >
                {space.description}
              </div>
            )}
          </div>
        </div>

        {step === 1 ? (
          <div className="delete-space-modal-body">
            {!canDelete && (
              <div className="delete-space-warning-banner">
                <AlertTriangle size={15} style={{ flexShrink: 0, marginTop: 1 }} />
                <span>{t("settings.space.cannotDeleteLast")}</span>
              </div>
            )}

            <div className="delete-space-summary-box">
              <div style={{ fontSize: 12.5, fontWeight: 600, color: "var(--text-primary)", marginBottom: 10 }}>
                {t("settings.space.deleteModal.willDeleteTitle")}
              </div>
              {loadingSummary ? (
                <div
                  style={{
                    display: "flex",
                    alignItems: "center",
                    gap: 8,
                    fontSize: 12.5,
                    color: "var(--text-muted)",
                    padding: "4px 0",
                  }}
                >
                  <Loader2 size={14} className="spin" />
                  <span>{t("settings.space.deleteModal.loadingSummary")}</span>
                </div>
              ) : statChips.length > 0 ? (
                <div className="delete-space-stats">
                  {statChips.map((chip) => (
                    <span key={chip} className="delete-space-stat-chip">
                      {chip}
                    </span>
                  ))}
                </div>
              ) : (
                <div style={{ fontSize: 12.5, color: "var(--text-muted)" }}>
                  {t("settings.space.deleteModal.emptySpace")}
                </div>
              )}
            </div>

            <div style={{ fontSize: 12, color: "var(--text-muted)", lineHeight: 1.55 }}>
              {t("settings.space.deleteModal.snapshotNote")}
            </div>

            <div className="delete-space-modal-actions">
              <button type="button" className="btn btn-sm" onClick={onClose}>
                {t("common.cancel")}
              </button>
              <button
                type="button"
                className="btn btn-sm btn-danger"
                disabled={!canDelete || loadingSummary}
                onClick={() => {
                  setConfirmInput("");
                  setStep(2);
                }}
              >
                {t("settings.space.deleteModal.proceedBtn")}
              </button>
            </div>
          </div>
        ) : (
          <form onSubmit={handleConfirmDelete} className="delete-space-modal-body">
            <div className="delete-space-warning-banner">
              <AlertTriangle size={15} style={{ flexShrink: 0, marginTop: 1 }} />
              <span>{t("settings.space.deleteModal.warningBanner")}</span>
            </div>

            <div className="form-field" style={{ marginBottom: 4 }}>
              <label
                htmlFor="delete-space-confirm-input"
                style={{
                  fontSize: 13,
                  color: "var(--text-primary)",
                  fontWeight: 500,
                  marginBottom: 8,
                  lineHeight: 1.5,
                }}
              >
                {t("settings.space.deleteModal.confirmPrompt", { name: effectiveSpaceName })}
              </label>

              <div className="delete-space-target-name-row">
                <code className="delete-space-target-chip">{effectiveSpaceName}</code>
                {isMatched && (
                  <CheckCircle2
                    size={15}
                    style={{ color: "var(--success)", flexShrink: 0 }}
                    aria-hidden="true"
                  />
                )}
              </div>

              <input
                ref={inputRef}
                id="delete-space-confirm-input"
                type="text"
                className={`form-input delete-space-confirm-input ${
                  confirmInput.length > 0 && !isMatched ? "is-mismatch" : ""
                } ${isMatched ? "is-matched" : ""}`}
                value={confirmInput}
                onChange={(e) => setConfirmInput(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && e.nativeEvent.isComposing) {
                    e.preventDefault();
                  }
                }}
                placeholder={t("settings.space.deleteModal.inputPlaceholder")}
                autoComplete="off"
                autoCorrect="off"
                autoCapitalize="off"
                spellCheck={false}
                disabled={deleting}
              />

              {confirmInput.length > 0 && !isMatched && (
                <div style={{ fontSize: 11.5, color: "var(--danger)", marginTop: 6 }}>
                  {t("settings.space.deleteModal.mismatchHint")}
                </div>
              )}
            </div>

            <div className="delete-space-modal-actions">
              <button
                type="button"
                className="btn btn-sm"
                disabled={deleting}
                onClick={() => {
                  setConfirmInput("");
                  setStep(1);
                }}
              >
                {t("settings.space.deleteModal.backBtn")}
              </button>
              <button
                type="submit"
                className="btn btn-sm btn-danger-solid"
                disabled={!canDelete || !isMatched || deleting}
              >
                {deleting ? (
                  <>
                    <Loader2 size={13} className="spin" />{" "}
                    {t("settings.space.deleteModal.deletingBtn")}
                  </>
                ) : (
                  <>
                    <Trash2 size={13} /> {t("settings.space.deleteModal.finalDeleteBtn")}
                  </>
                )}
              </button>
            </div>
          </form>
        )}
      </div>
    </div>
  );
};
