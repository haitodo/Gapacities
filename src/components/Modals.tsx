import React, { useEffect, useMemo, useState } from "react";
import { Globe, Plus, X } from "lucide-react";
import { api, extractErrorMessage } from "../api/client";
import type { ObjectType, SpaceBootstrap } from "../types/models";
import { useI18n } from "../i18n";
import { CURATED_COLORS, StudioIcon } from "./Icon";
import { looksLikeUrl } from "../utils/url";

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

// ==================== QUICK CREATE OBJECT (Ctrl+U) ====================
export const QuickCreateModal: React.FC<{
  bootstrap: SpaceBootstrap;
  defaultTypeId?: string;
  onClose: () => void;
  onCreated: (objectId: string) => void;
  onOpenDraft?: (spec: {
    typeId: string;
    templateId?: string;
    skipDefaultTemplate?: boolean;
  }) => void;
  onSwitchToWeblink: (initialUrl?: string) => void;
  onToast: (msg: string, kind?: "info" | "success" | "error") => void;
}> = ({
  bootstrap,
  defaultTypeId,
  onClose,
  onCreated,
  onOpenDraft,
  onSwitchToWeblink,
  onToast,
}) => {
  const { t, typeName } = useI18n();
  useEscapeClose(onClose);

  const creatable = bootstrap.objectTypes.filter((t) => t.slug !== "daily_note");
  const [typeId, setTypeId] = useState(
    defaultTypeId || creatable.find((t) => t.slug === "page")?.id || creatable[0]?.id || "",
  );
  const [title, setTitle] = useState("");
  const [creating, setCreating] = useState(false);

  const selectedType = creatable.find((t) => t.id === typeId);
  const templates = useMemo(
    () => (bootstrap.templates || []).filter((tpl) => tpl.typeId === typeId),
    [bootstrap.templates, typeId],
  );
  const [selectedTemplateId, setSelectedTemplateId] = useState<string>(
    () => selectedType?.defaultTemplateId || "",
  );
  const isUrl = looksLikeUrl(title);

  useEffect(() => {
    if (!typeId) return;
    const ot = creatable.find((x) => x.id === typeId);
    const defId = ot?.defaultTemplateId || "";
    const hasDef = Boolean(
      defId && (bootstrap.templates || []).some((tpl) => tpl.typeId === typeId && tpl.id === defId),
    );
    setSelectedTemplateId(hasDef ? defId : "");
  }, [typeId, bootstrap.templates]);

  // If user clicks Weblink pill, jump directly to the rich Add Weblink dialog!
  const handleSelectType = (ot: ObjectType) => {
    if (ot.slug === "weblink") {
      onSwitchToWeblink(isUrl ? title.trim() : undefined);
      return;
    }
    setTypeId(ot.id);
  };

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (isUrl || selectedType?.slug === "weblink") {
      onSwitchToWeblink(isUrl ? title.trim() : undefined);
      return;
    }
    if (!typeId || creating) return;
    if (!title.trim() && onOpenDraft) {
      onOpenDraft({
        typeId,
        templateId: selectedTemplateId || undefined,
        skipDefaultTemplate: !selectedTemplateId,
      });
      onClose();
      return;
    }
    setCreating(true);
    try {
      const chosenTpl = templates.find((x) => x.id === selectedTemplateId);
      const fallbackTitle =
        title.trim() || (chosenTpl && !chosenTpl.defaultTitle.trim() ? t("common.untitled") : null);
      const detail = selectedTemplateId
        ? await api.createObjectFromTemplate(selectedTemplateId, fallbackTitle)
        : await api.createObject(
            {
              spaceId: bootstrap.activeSpace.id,
              typeId,
              title: title.trim() || t("common.untitled"),
            },
            { skipDefaultTemplate: true },
          );
      onCreated(detail.object.id);
      onClose();
    } catch (err) {
      onToast(extractErrorMessage(err), "error");
    } finally {
      setCreating(false);
    }
  };

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div className="modal-card" onClick={(e) => e.stopPropagation()} style={{ width: 540 }}>
        <div
          style={{
            padding: "14px 18px",
            borderBottom: "1px solid var(--border-subtle)",
            display: "flex",
            justifyContent: "space-between",
            alignItems: "center",
          }}
        >
          <span style={{ fontWeight: 700, fontSize: 14.5 }}>{t("modal.quickCreate.title")}</span>
          <button className="icon-btn" onClick={onClose} title={t("common.closeEsc")}>
            <X size={15} />
          </button>
        </div>

        <form onSubmit={submit} style={{ padding: 18 }}>
          <div style={{ marginBottom: 14 }}>
            <label
              style={{
                display: "block",
                fontSize: 11.5,
                fontWeight: 600,
                color: "var(--text-muted)",
                marginBottom: 8,
              }}
            >
              {t("modal.quickCreate.selectType")}
            </label>
            <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
              {creatable.map((ot) => {
                const active = ot.id === typeId && !isUrl;
                return (
                  <button
                    type="button"
                    key={ot.id}
                    onClick={() => handleSelectType(ot)}
                    style={{
                      display: "inline-flex",
                      alignItems: "center",
                      gap: 6,
                      padding: "6px 11px",
                      borderRadius: 8,
                      border: active ? `1.5px solid ${ot.color}` : "1px solid var(--border-default)",
                      background: active ? `${ot.color}18` : "var(--bg-card)",
                      color: active ? ot.color : "var(--text-primary)",
                      fontSize: 12.5,
                      fontWeight: active ? 600 : 500,
                      cursor: "pointer",
                      transition: "all 110ms ease",
                    }}
                  >
                    <StudioIcon name={ot.icon} size={13} color={ot.color} />
                    {typeName(ot)}
                  </button>
                );
              })}
            </div>
          </div>

          {templates.length > 0 && !isUrl && (
            <div className="form-field" style={{ marginBottom: 12 }}>
              <label>{t("modal.quickCreate.templateLabel")}</label>
              <select
                className="form-input"
                value={selectedTemplateId}
                onChange={(e) => setSelectedTemplateId(e.target.value)}
              >
                <option value="">{t("modal.quickCreate.blankOption")}</option>
                {templates.map((tpl) => (
                  <option key={tpl.id} value={tpl.id}>
                    {tpl.name}
                    {selectedType?.defaultTemplateId === tpl.id
                      ? ` ${t("modal.quickCreate.defaultSuffix")}`
                      : ""}
                  </option>
                ))}
              </select>
            </div>
          )}

          <div className="form-field" style={{ marginBottom: 6 }}>
            <label>{t("modal.quickCreate.titleLabel")}</label>
            <input
              autoFocus
              className="form-input"
              value={title}
              onChange={(e) => setTitle(e.target.value)}
              onPaste={(e) => {
                const pasted = e.clipboardData.getData("text").trim();
                if (looksLikeUrl(pasted)) {
                  e.preventDefault();
                  onSwitchToWeblink(pasted);
                }
              }}
              placeholder={t("modal.quickCreate.titlePlaceholder")}
            />
          </div>

          {isUrl && (
            <div
              style={{
                marginTop: 10,
                padding: "9px 12px",
                borderRadius: 9,
                background: "var(--accent-soft)",
                color: "var(--accent)",
                fontSize: 12.5,
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                gap: 8,
              }}
            >
              <span style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                <Globe size={14} /> {t("modal.quickCreate.urlDetected")}
              </span>
              <span className="kbd">Enter</span>
            </div>
          )}

          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8, marginTop: 16 }}>
            <span style={{ fontSize: 11.5, color: "var(--text-muted)" }}>
              <span className="kbd">Enter</span> {t("modal.quickCreate.hintCreate")} · <span className="kbd">Esc</span> {t("modal.quickCreate.hintClose")}
            </span>
            <div style={{ display: "flex", gap: 8 }}>
              <button type="button" className="btn btn-sm" onClick={onClose}>
                {t("common.cancel")}
              </button>
              <button type="submit" className="btn btn-sm btn-primary" disabled={creating}>
                <Plus size={14} /> {isUrl ? t("modal.quickCreate.openWeblink") : t("modal.quickCreate.createAndOpen")}
              </button>
            </div>
          </div>
        </form>
      </div>
    </div>
  );
};

// ==================== SIMPLE ENTITY CREATOR (SPACE / TAG / COLLECTION) ====================
export const SimpleCreateModal: React.FC<{
  kind: "space" | "tag" | "collection";
  spaceId: string;
  onClose: () => void;
  onCreated: (createdId?: string) => void;
  onToast: (msg: string, kind?: "info" | "success" | "error") => void;
}> = ({ kind, spaceId, onClose, onCreated, onToast }) => {
  const { t } = useI18n();
  useEscapeClose(onClose);

  const [name, setName] = useState("");
  const [desc, setDesc] = useState("");
  const [color, setColor] = useState(CURATED_COLORS[0]);

  const titles = {
    space: t("modal.simple.space"),
    tag: t("modal.simple.tag"),
    collection: t("modal.simple.collection"),
  };

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    try {
      if (kind === "space") {
        const sp = await api.createSpace({ name, description: desc, color, icon: "sparkles" });
        onCreated(sp.id);
      } else if (kind === "tag") {
        await api.createTag({ spaceId, name: name.replace(/^#/, ""), description: desc, color });
        onCreated();
      } else {
        await api.createCollection({ spaceId, name, description: desc, color, icon: "layers" });
        onCreated();
      }
      onClose();
      onToast(t("common.created"), "success");
    } catch (err) {
      onToast(extractErrorMessage(err), "error");
    }
  };

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div className="modal-card" onClick={(e) => e.stopPropagation()} style={{ width: 440 }}>
        <div
          style={{
            padding: "14px 18px",
            borderBottom: "1px solid var(--border-subtle)",
            display: "flex",
            justifyContent: "space-between",
            alignItems: "center",
          }}
        >
          <span style={{ fontWeight: 700 }}>{titles[kind]}</span>
          <button className="icon-btn" onClick={onClose} title={t("common.closeEsc")}>
            <X size={15} />
          </button>
        </div>
        <form onSubmit={handleSubmit} style={{ padding: 18 }}>
          <div className="form-field">
            <label>{t("modal.simple.name")}</label>
            <input autoFocus className="form-input" value={name} onChange={(e) => setName(e.target.value)} required />
          </div>
          <div className="form-field">
            <label>{t("modal.simple.description")}</label>
            <input className="form-input" value={desc} onChange={(e) => setDesc(e.target.value)} />
          </div>
          <div style={{ display: "flex", gap: 6, flexWrap: "wrap", marginBottom: 16 }}>
            {CURATED_COLORS.map((c) => (
              <button
                type="button"
                key={c}
                onClick={() => setColor(c)}
                style={{
                  width: 24,
                  height: 24,
                  borderRadius: "50%",
                  background: c,
                  border: color === c ? "2.5px solid var(--text-primary)" : "none",
                  cursor: "pointer",
                }}
              />
            ))}
          </div>
          <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
            <button type="button" className="btn btn-sm" onClick={onClose}>
              {t("common.cancel")}
            </button>
            <button type="submit" className="btn btn-sm btn-primary">
              {t("common.create")}
            </button>
          </div>
        </form>
      </div>
    </div>
  );
};

// ==================== KEYBOARD SHORTCUTS CHEAT SHEET (Ctrl+Shift+B) ====================
export const ShortcutsModal: React.FC<{ onClose: () => void }> = ({ onClose }) => {
  const { t } = useI18n();
  useEscapeClose(onClose);

  const groups = [
    {
      title: t("shortcuts.group.nav"),
      items: [
        ["Ctrl + K / Ctrl + P", t("shortcuts.item.cmdPalette")],
        ["Ctrl + Shift + H", t("shortcuts.item.home")],
        ["Ctrl + U", t("shortcuts.item.quickCreate")],
        ["Ctrl + T / Ctrl + W", t("shortcuts.item.tabs")],
        ["Alt + ← / Alt + →", t("shortcuts.item.history")],
        ["Ctrl + Click", t("shortcuts.item.ctrlClick")],
        ["Shift + Click", t("shortcuts.item.shiftClick")],
        ["Ctrl + \\", t("shortcuts.item.sidebar")],
      ],
    },
    {
      title: t("shortcuts.group.editor"),
      items: [
        ["/", t("shortcuts.item.slash")],
        ["@ / [[", t("shortcuts.item.mention")],
        ["#", t("shortcuts.item.tag")],
        ["+", t("shortcuts.item.plus")],
        ["Ctrl + V", t("shortcuts.item.paste")],
        ["Ctrl + Z / Ctrl + Shift + Z", t("shortcuts.item.undo")],
        ["Tab / Shift + Tab", t("shortcuts.item.indent")],
        ["Ctrl + B / I / E", t("shortcuts.item.format")],
        ["Alt + ↑ / ↓", t("shortcuts.item.moveBlock")],
        ["Ctrl + Enter", t("shortcuts.item.toggleTodo")],
        ["Ctrl + Shift + Click → Ctrl + G", t("shortcuts.item.groupBlocks")],
        ["Ctrl + ,", t("shortcuts.item.settings")],
        ["Ctrl + Shift + L", t("shortcuts.item.lock")],
      ],
    },
  ];

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div className="modal-card wide" onClick={(e) => e.stopPropagation()}>
        <div
          style={{
            padding: "14px 20px",
            borderBottom: "1px solid var(--border-subtle)",
            display: "flex",
            justifyContent: "space-between",
            alignItems: "center",
          }}
        >
          <span style={{ fontWeight: 700, fontSize: 15 }}>{t("shortcuts.modalTitle")}</span>
          <button className="icon-btn" onClick={onClose} title={t("common.closeEsc")}>
            <X size={15} />
          </button>
        </div>
        <div style={{ padding: 20, display: "grid", gridTemplateColumns: "1fr 1fr", gap: 22, overflowY: "auto" }}>
          {groups.map((g) => (
            <div key={g.title}>
              <div style={{ fontSize: 12, fontWeight: 700, color: "var(--accent)", marginBottom: 10 }}>
                {g.title}
              </div>
              {g.items.map(([key, desc]) => (
                <div
                  key={key}
                  style={{
                    display: "flex",
                    justifyContent: "space-between",
                    alignItems: "center",
                    gap: 10,
                    padding: "6px 0",
                    borderBottom: "1px solid var(--border-subtle)",
                    fontSize: 12.5,
                  }}
                >
                  <span style={{ color: "var(--text-secondary)" }}>{desc}</span>
                  <span className="kbd" style={{ flexShrink: 0 }}>
                    {key}
                  </span>
                </div>
              ))}
            </div>
          ))}
        </div>
      </div>
    </div>
  );
};
