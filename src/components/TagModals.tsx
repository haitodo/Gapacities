import React, { useEffect, useMemo, useState } from "react";
import { AlertTriangle, ArrowRight, Check, GitMerge, Hash, Pin, Search, Trash2, X } from "lucide-react";
import { api, extractErrorMessage } from "../api/client";
import { useI18n } from "../i18n";
import type { Tag } from "../types/models";
import { CAPACITIES_PALETTE, getTagBadgeStyle } from "../utils/palette";

function useEscapeClose(onClose: () => void) {
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        onClose();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);
}

// ==================== TAG CREATE / EDIT MODAL ====================
export const TagEditModal: React.FC<{
  spaceId: string;
  existingTags: Tag[];
  tag?: Tag | null;
  initialName?: string;
  onClose: () => void;
  onSaved: (tag: Tag, isNew: boolean) => void;
  onToast: (msg: string, kind?: "info" | "success" | "error") => void;
}> = ({ spaceId, existingTags, tag, initialName = "", onClose, onSaved, onToast }) => {
  const { t, colorLabel } = useI18n();
  useEscapeClose(onClose);

  const isEdit = Boolean(tag);
  const [name, setName] = useState(tag?.name ?? initialName.replace(/^#/, ""));
  const [description, setDescription] = useState(tag?.description ?? "");
  const [color, setColor] = useState(
    tag?.color ?? CAPACITIES_PALETTE[existingTags.length % CAPACITIES_PALETTE.length]?.hex ?? "#2563EB",
  );
  const [pinned, setPinned] = useState(tag?.pinned ?? false);
  const [saving, setSaving] = useState(false);

  const cleanedName = name.trim().replace(/^#/, "");
  const isDuplicate = useMemo(() => {
    if (!cleanedName) return false;
    const lower = cleanedName.toLowerCase();
    return existingTags.some(
      (tg) => tg.id !== tag?.id && tg.name.toLowerCase() === lower,
    );
  }, [cleanedName, existingTags, tag?.id]);

  const isRenaming = Boolean(tag && cleanedName && cleanedName !== tag.name);

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!cleanedName || isDuplicate || saving) return;
    setSaving(true);
    try {
      if (tag) {
        const updated = await api.updateTag({
          id: tag.id,
          name: cleanedName,
          color,
          description: description.trim(),
          pinned,
        });
        onToast(t("tags.toast.updated", { name: updated.name }), "success");
        onSaved(updated, false);
      } else {
        const created = await api.createTag({
          spaceId,
          name: cleanedName,
          color,
          description: description.trim(),
          pinned,
        });
        onToast(t("tags.toast.created", { name: created.name }), "success");
        onSaved(created, true);
      }
      onClose();
    } catch (err) {
      onToast(extractErrorMessage(err), "error");
    } finally {
      setSaving(false);
    }
  };

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div className="modal-card" onClick={(e) => e.stopPropagation()} style={{ width: 480 }}>
        <div className="tag-modal-header">
          <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
            <span className="type-icon-pill" style={getTagBadgeStyle(color)}>
              <Hash size={13} />
            </span>
            <span style={{ fontWeight: 700, fontSize: 14.5 }}>
              {isEdit ? t("tags.modal.editTitle") : t("tags.modal.createTitle")}
            </span>
          </div>
          <button type="button" className="icon-btn" onClick={onClose} title={t("common.closeEsc")}>
            <X size={15} />
          </button>
        </div>

        <form onSubmit={handleSubmit} style={{ padding: 18 }}>
          {/* Live Tag Chip Preview */}
          <div className="tag-preview-banner">
            <span
              className="tag-chip tag-preview-chip"
              style={getTagBadgeStyle(color)}
            >
              <Hash size={12.5} />
              <span>{cleanedName || t("tags.modal.nameLabel")}</span>
              {pinned && <Pin size={11} style={{ marginLeft: 2, opacity: 0.85 }} />}
            </span>
            {tag && (
              <span style={{ fontSize: 11.5, color: "var(--text-muted)" }}>
                {t("tags.objectCount", { count: tag.objectCount })}
              </span>
            )}
          </div>

          <div className="form-field">
            <label>{t("tags.modal.nameLabel")}</label>
            <input
              autoFocus
              className="form-input"
              maxLength={60}
              value={name}
              onChange={(e) => setName(e.target.value)}
              placeholder={t("tags.modal.namePlaceholder")}
              required
            />
            {isDuplicate && (
              <div className="tag-form-error">{t("tags.modal.duplicateError")}</div>
            )}
            {isRenaming && !isDuplicate && tag && (
              <div className="tag-form-hint">
                {t("tags.modal.renameSyncNote", { name: tag.name })}
              </div>
            )}
          </div>

          <div className="form-field">
            <label>{t("tags.modal.descLabel")}</label>
            <textarea
              className="form-input"
              rows={2}
              maxLength={300}
              style={{ height: "auto", minHeight: 62, padding: "8px 10px", resize: "vertical" }}
              value={description}
              onChange={(e) => setDescription(e.target.value)}
              placeholder={t("tags.modal.descPlaceholder")}
            />
          </div>

          <div className="form-field">
            <label>{t("tags.modal.colorLabel")}</label>
            <div className="tag-color-grid">
              {CAPACITIES_PALETTE.map((opt) => {
                const selected = color.toLowerCase() === opt.hex.toLowerCase();
                return (
                  <button
                    type="button"
                    key={opt.key}
                    className={`tag-color-swatch ${selected ? "selected" : ""}`}
                    style={{ background: opt.hex }}
                    title={colorLabel(opt.key, opt.label)}
                    onClick={() => setColor(opt.hex)}
                  >
                    {selected && <Check size={12} color="#ffffff" strokeWidth={3} />}
                  </button>
                );
              })}
            </div>
          </div>

          <label className="tag-pin-toggle-row">
            <input
              type="checkbox"
              checked={pinned}
              onChange={(e) => setPinned(e.target.checked)}
            />
            <div style={{ flex: 1 }}>
              <div style={{ fontSize: 13, fontWeight: 550, color: "var(--text-primary)", display: "flex", alignItems: "center", gap: 5 }}>
                <Pin size={12.5} />
                <span>{t("tags.modal.pinLabel")}</span>
              </div>
              <div style={{ fontSize: 11.5, color: "var(--text-muted)", marginTop: 2 }}>
                {t("tags.modal.pinHint")}
              </div>
            </div>
          </label>

          <div style={{ display: "flex", justifyContent: "flex-end", gap: 8, marginTop: 18 }}>
            <button type="button" className="btn btn-sm" onClick={onClose}>
              {t("common.cancel")}
            </button>
            <button
              type="submit"
              className="btn btn-sm btn-primary"
              disabled={!cleanedName || isDuplicate || saving}
            >
              {isEdit ? t("common.save") : t("common.create")}
            </button>
          </div>
        </form>
      </div>
    </div>
  );
};

// ==================== TAG MERGE MODAL ====================
export const TagMergeModal: React.FC<{
  sourceTag: Tag;
  allTags: Tag[];
  onClose: () => void;
  onMerged: (sourceTag: Tag, targetTag: Tag) => void;
  onToast: (msg: string, kind?: "info" | "success" | "error") => void;
}> = ({ sourceTag, allTags, onClose, onMerged, onToast }) => {
  const { t } = useI18n();
  useEscapeClose(onClose);

  const [query, setQuery] = useState("");
  const [targetId, setTargetId] = useState<string>("");
  const [merging, setMerging] = useState(false);

  const candidates = useMemo(() => {
    const q = query.trim().replace(/^#/, "").toLowerCase();
    return allTags
      .filter((tg) => tg.id !== sourceTag.id)
      .filter((tg) => {
        if (!q) return true;
        return (
          tg.name.toLowerCase().includes(q) ||
          tg.description.toLowerCase().includes(q)
        );
      });
  }, [allTags, sourceTag.id, query]);

  const selectedTarget = useMemo(
    () => allTags.find((tg) => tg.id === targetId) ?? null,
    [allTags, targetId],
  );

  const handleConfirm = async () => {
    if (!selectedTarget || merging) return;
    setMerging(true);
    try {
      const merged = await api.mergeTags({
        sourceTagId: sourceTag.id,
        targetTagId: selectedTarget.id,
      });
      onToast(
        t("tags.toast.merged", { source: sourceTag.name, target: merged.name }),
        "success",
      );
      onMerged(sourceTag, merged);
      onClose();
    } catch (err) {
      onToast(extractErrorMessage(err), "error");
    } finally {
      setMerging(false);
    }
  };

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div className="modal-card" onClick={(e) => e.stopPropagation()} style={{ width: 500 }}>
        <div className="tag-modal-header">
          <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
            <GitMerge size={15} style={{ color: "var(--accent)" }} />
            <span style={{ fontWeight: 700, fontSize: 14.5 }}>{t("tags.merge.title")}</span>
          </div>
          <button type="button" className="icon-btn" onClick={onClose} title={t("common.closeEsc")}>
            <X size={15} />
          </button>
        </div>

        <div style={{ padding: 18 }}>
          <div className="form-field">
            <label>{t("tags.merge.sourceLabel")}</label>
            <div className="tag-merge-source-box">
              <span className="tag-chip" style={getTagBadgeStyle(sourceTag.color)}>
                <Hash size={11.5} />
                <span>{sourceTag.name}</span>
              </span>
              <span style={{ fontSize: 12, color: "var(--text-muted)" }}>
                {t("tags.objectCount", { count: sourceTag.objectCount })}
              </span>
            </div>
          </div>

          <div className="form-field">
            <label>{t("tags.merge.targetLabel")}</label>
            <div className="search-input-wrap" style={{ width: "100%", height: 32, marginBottom: 8 }}>
              <Search size={13} style={{ color: "var(--text-muted)" }} />
              <input
                autoFocus
                type="text"
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder={t("tags.merge.searchPlaceholder")}
              />
              {query && (
                <button
                  type="button"
                  className="icon-btn"
                  style={{ width: 18, height: 18 }}
                  onClick={() => setQuery("")}
                >
                  <X size={11} />
                </button>
              )}
            </div>

            <div className="tag-merge-target-list">
              {candidates.length === 0 ? (
                <div style={{ padding: "18px 12px", textAlign: "center", fontSize: 12.5, color: "var(--text-muted)" }}>
                  {t("tags.merge.noTargets")}
                </div>
              ) : (
                candidates.map((tg) => {
                  const active = tg.id === targetId;
                  return (
                    <button
                      type="button"
                      key={tg.id}
                      className={`tag-merge-option ${active ? "selected" : ""}`}
                      onClick={() => setTargetId(tg.id)}
                    >
                      <span className="tag-chip" style={getTagBadgeStyle(tg.color)}>
                        <Hash size={11} />
                        <span>{tg.name}</span>
                      </span>
                      <span className="tag-merge-option-desc">
                        {tg.description || ""}
                      </span>
                      <span className="nav-item-count">{tg.objectCount}</span>
                      {active && <Check size={14} style={{ color: "var(--accent)", flexShrink: 0 }} />}
                    </button>
                  );
                })
              )}
            </div>
          </div>

          {selectedTarget && (
            <div className="tag-merge-preview">
              <div style={{ display: "flex", alignItems: "center", gap: 8, marginBottom: 6, flexWrap: "wrap" }}>
                <span className="tag-chip" style={getTagBadgeStyle(sourceTag.color)}>
                  #{sourceTag.name}
                </span>
                <ArrowRight size={14} style={{ color: "var(--text-muted)" }} />
                <span className="tag-chip" style={getTagBadgeStyle(selectedTarget.color)}>
                  #{selectedTarget.name}
                </span>
              </div>
              <div style={{ fontSize: 12, lineHeight: 1.5, color: "var(--text-secondary)" }}>
                {t("tags.merge.summary", {
                  source: sourceTag.name,
                  sourceCount: sourceTag.objectCount,
                  target: selectedTarget.name,
                  targetCount: selectedTarget.objectCount,
                })}
              </div>
            </div>
          )}

          <div style={{ display: "flex", justifyContent: "flex-end", gap: 8, marginTop: 18 }}>
            <button type="button" className="btn btn-sm" onClick={onClose}>
              {t("common.cancel")}
            </button>
            <button
              type="button"
              className="btn btn-sm btn-primary"
              disabled={!selectedTarget || merging}
              onClick={handleConfirm}
            >
              <GitMerge size={13.5} />
              <span>{t("tags.merge.confirmBtn")}</span>
            </button>
          </div>
        </div>
      </div>
    </div>
  );
};

// ==================== TAG DELETE CONFIRM MODAL ====================
export const TagDeleteModal: React.FC<{
  tag: Tag;
  onClose: () => void;
  onDeleted: (tag: Tag) => void;
  onToast: (msg: string, kind?: "info" | "success" | "error") => void;
}> = ({ tag, onClose, onDeleted, onToast }) => {
  const { t } = useI18n();
  useEscapeClose(onClose);

  const [deleting, setDeleting] = useState(false);

  const handleDelete = async () => {
    if (deleting) return;
    setDeleting(true);
    try {
      await api.deleteTag(tag.id);
      onToast(t("tags.toast.deleted", { name: tag.name }), "info");
      onDeleted(tag);
      onClose();
    } catch (err) {
      onToast(extractErrorMessage(err), "error");
    } finally {
      setDeleting(false);
    }
  };

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div className="modal-card" onClick={(e) => e.stopPropagation()} style={{ width: 430 }}>
        <div className="tag-modal-header">
          <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
            <AlertTriangle size={15} style={{ color: "var(--danger)" }} />
            <span style={{ fontWeight: 700, fontSize: 14.5 }}>{t("tags.delete.title")}</span>
          </div>
          <button type="button" className="icon-btn" onClick={onClose} title={t("common.closeEsc")}>
            <X size={15} />
          </button>
        </div>

        <div style={{ padding: 18 }}>
          <div style={{ marginBottom: 12 }}>
            <span className="tag-chip" style={getTagBadgeStyle(tag.color)}>
              <Hash size={11.5} />
              <span>{tag.name}</span>
            </span>
          </div>
          <p style={{ margin: 0, fontSize: 13, lineHeight: 1.6, color: "var(--text-secondary)" }}>
            {tag.objectCount > 0
              ? t("tags.delete.message", { name: tag.name, count: tag.objectCount })
              : t("tags.delete.unusedMessage", { name: tag.name })}
          </p>

          <div style={{ display: "flex", justifyContent: "flex-end", gap: 8, marginTop: 20 }}>
            <button type="button" className="btn btn-sm" onClick={onClose}>
              {t("common.cancel")}
            </button>
            <button
              type="button"
              className="btn btn-sm btn-danger"
              disabled={deleting}
              onClick={handleDelete}
            >
              <Trash2 size={13.5} />
              <span>{t("common.delete")}</span>
            </button>
          </div>
        </div>
      </div>
    </div>
  );
};
