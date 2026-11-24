import React, { useCallback, useEffect, useRef, useState } from "react";
import { Filter, Plus, RotateCcw, Trash2 } from "lucide-react";
import { api, extractErrorMessage } from "../api/client";
import { useI18n } from "../i18n";
import type { DataViewMode, ObjectSummary, SavedQuery, SpaceBootstrap } from "../types/models";
import { DatabaseView } from "./DatabaseView";
import { StudioIcon } from "../components/Icon";

interface QueriesViewProps {
  bootstrap: SpaceBootstrap;
  initialQueryId?: string;
  onOpenObject: (objectId: string, opts?: { newTab?: boolean; sidePanel?: boolean }) => void;
  onBootstrapRefresh: () => void;
  onToast: (msg: string, kind?: "info" | "success" | "error") => void;
}

export const QueriesView: React.FC<QueriesViewProps> = ({
  bootstrap,
  initialQueryId,
  onOpenObject,
  onBootstrapRefresh,
  onToast,
}) => {
  const { t, typePlural } = useI18n();
  const [selectedId, setSelectedId] = useState<string | null>(
    initialQueryId || bootstrap.savedQueries[0]?.id || null,
  );
  const [creating, setCreating] = useState(false);
  const [name, setName] = useState("");
  const [desc, setDesc] = useState("");
  const [typeId, setTypeId] = useState("");
  const [tagId, setTagId] = useState("");
  const [viewMode, setViewMode] = useState<DataViewMode>("wall");

  const activeQuery: SavedQuery | undefined = bootstrap.savedQueries.find((q) => q.id === selectedId);

  const handleSaveQuery = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!name.trim()) return;
    try {
      const saved = await api.upsertSavedQuery({
        spaceId: bootstrap.activeSpace.id,
        name: name.trim(),
        description: desc.trim(),
        icon: "filter",
        viewMode,
        filterJson: {
          typeId: typeId || undefined,
          tagId: tagId || undefined,
          sortBy: "updated_at",
          sortDir: "desc",
        },
      });
      setCreating(false);
      setName("");
      setDesc("");
      setSelectedId(saved.id);
      onBootstrapRefresh();
      onToast(t("queries.toast.saved", { name: saved.name }), "success");
    } catch (err) {
      onToast(extractErrorMessage(err), "error");
    }
  };

  const handleDelete = async (qid: string) => {
    try {
      await api.deleteSavedQuery(qid);
      onBootstrapRefresh();
      setSelectedId(null);
      onToast(t("queries.toast.deleted"), "info");
    } catch (err) {
      onToast(extractErrorMessage(err), "error");
    }
  };

  return (
    <div style={{ display: "flex", height: "100%", overflow: "hidden" }}>
      {/* Queries Left List */}
      <div
        style={{
          width: 240,
          borderRight: "1px solid var(--border-subtle)",
          padding: 12,
          background: "var(--bg-canvas-subtle)",
          display: "flex",
          flexDirection: "column",
          gap: 8,
        }}
      >
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between" }}>
          <span style={{ fontWeight: 700, fontSize: 13.5, display: "inline-flex", alignItems: "center", gap: 6 }}>
            <Filter size={14} style={{ color: "#EC4899" }} /> {t("queries.title")}
          </span>
          <button className="btn btn-sm btn-primary" onClick={() => setCreating(true)}>
            <Plus size={13} /> {t("queries.newBtn")}
          </button>
        </div>

        {creating && (
          <form
            onSubmit={handleSaveQuery}
            style={{
              background: "var(--bg-card)",
              padding: 10,
              borderRadius: 10,
              boxShadow: "var(--shadow-card)",
            }}
          >
            <div className="form-field">
              <label>{t("queries.nameLabel")}</label>
              <input className="form-input" value={name} onChange={(e) => setName(e.target.value)} required />
            </div>
            <div className="form-field">
              <label>{t("queries.descLabel")}</label>
              <input className="form-input" value={desc} onChange={(e) => setDesc(e.target.value)} />
            </div>
            <div className="form-field">
              <label>{t("queries.objectTypeLabel")}</label>
              <select className="form-input" value={typeId} onChange={(e) => setTypeId(e.target.value)}>
                <option value="">{t("common.all")}</option>
                {bootstrap.objectTypes.map((ot) => (
                  <option key={ot.id} value={ot.id}>
                    {typePlural(ot)}
                  </option>
                ))}
              </select>
            </div>
            <div className="form-field">
              <label>{t("queries.tagLabel")}</label>
              <select className="form-input" value={tagId} onChange={(e) => setTagId(e.target.value)}>
                <option value="">{t("common.all")}</option>
                {bootstrap.tags.map((tg) => (
                  <option key={tg.id} value={tg.id}>
                    #{tg.name}
                  </option>
                ))}
              </select>
            </div>
            <div className="form-field">
              <label>{t("queries.defaultViewLabel")}</label>
              <select className="form-input" value={viewMode} onChange={(e) => setViewMode(e.target.value as DataViewMode)}>
                <option value="wall">{t("db.view.wall")}</option>
                <option value="gallery">{t("db.view.gallery")}</option>
                <option value="kanban">{t("db.view.kanban")}</option>
                <option value="list">{t("db.view.list")}</option>
                <option value="table">{t("db.view.table")}</option>
              </select>
            </div>
            <div style={{ display: "flex", gap: 6 }}>
              <button type="submit" className="btn btn-sm btn-primary" style={{ flex: 1 }}>
                {t("common.save")}
              </button>
              <button type="button" className="btn btn-sm" onClick={() => setCreating(false)}>
                {t("common.close")}
              </button>
            </div>
          </form>
        )}

        {bootstrap.savedQueries.map((q) => (
          <div
            key={q.id}
            className={`nav-item ${selectedId === q.id ? "active" : ""}`}
            onClick={() => setSelectedId(q.id)}
          >
            <StudioIcon name={q.icon} size={14} color="#EC4899" />
            <span className="nav-item-label">{q.name}</span>
            <button
              className="icon-btn"
              style={{ width: 20, height: 20 }}
              onClick={(e) => {
                e.stopPropagation();
                handleDelete(q.id);
              }}
              title={t("common.delete")}
            >
              <Trash2 size={12} />
            </button>
          </div>
        ))}
      </div>

      {/* Query Results */}
      <div style={{ flex: 1, minWidth: 0 }}>
        {activeQuery ? (
          <DatabaseView
            key={activeQuery.id}
            title={activeQuery.name}
            description={activeQuery.description}
            icon={activeQuery.icon}
            color="#EC4899"
            bootstrap={bootstrap}
            filterTypeId={activeQuery.filterJson.typeId}
            filterTagId={activeQuery.filterJson.tagId}
            filterCollectionId={activeQuery.filterJson.collectionId}
            objectType={
              activeQuery.filterJson.typeId
                ? bootstrap.objectTypes.find((ot) => ot.id === activeQuery.filterJson.typeId)
                : undefined
            }
            initialViewMode={activeQuery.viewMode}
            initialFilters={activeQuery.filterJson.filters}
            initialGroupBy={activeQuery.filterJson.groupBy}
            initialSortBy={activeQuery.filterJson.sortBy}
            initialSortDir={activeQuery.filterJson.sortDir}
            initialSearch={activeQuery.filterJson.search}
            initialPinnedOnly={activeQuery.filterJson.pinnedOnly}
            onBootstrapRefresh={onBootstrapRefresh}
            onOpenObject={onOpenObject}
            onToast={onToast}
          />
        ) : (
          <div className="empty-state">
            <p>{t("queries.empty")}</p>
          </div>
        )}
      </div>
    </div>
  );
};

interface TrashViewProps {
  bootstrap: SpaceBootstrap;
  onBootstrapRefresh: () => void;
  onToast: (msg: string, kind?: "info" | "success" | "error") => void;
}

export const TrashView: React.FC<TrashViewProps> = ({
  bootstrap,
  onBootstrapRefresh,
  onToast,
}) => {
  const { t, locale, typeName } = useI18n();
  const [items, setItems] = useState<ObjectSummary[]>([]);
  const loadSeqRef = useRef(0);

  const load = useCallback(() => {
    const seq = ++loadSeqRef.current;
    api
      .listObjects({
        spaceId: bootstrap.activeSpace.id,
        includeDeleted: true,
        sortBy: "updated_at",
        sortDir: "desc",
      })
      .then((res) => {
        if (loadSeqRef.current === seq) setItems(res);
      })
      .catch((e) => {
        if (loadSeqRef.current === seq) onToast(extractErrorMessage(e), "error");
      });
  }, [bootstrap.activeSpace.id, onToast]);

  useEffect(() => {
    load();
  }, [load]);

  const handleRestore = async (id: string) => {
    try {
      await api.restoreObject(id);
      load();
      onBootstrapRefresh();
      onToast(t("trash.toast.restored"), "success");
    } catch (e) {
      onToast(extractErrorMessage(e), "error");
    }
  };

  const handlePurge = async (id: string) => {
    try {
      await api.purgeObject(id);
      load();
      onBootstrapRefresh();
      onToast(t("trash.toast.purged"), "info");
    } catch (e) {
      onToast(extractErrorMessage(e), "error");
    }
  };

  return (
    <div style={{ display: "flex", flexDirection: "column", height: "100%", overflow: "hidden" }}>
      <div className="database-header">
        <div style={{ display: "flex", alignItems: "center", gap: 12 }}>
          <div
            style={{
              width: 40,
              height: 40,
              borderRadius: 11,
              background: "var(--danger-soft)",
              color: "var(--danger)",
              display: "flex",
              alignItems: "center",
              justifyContent: "center",
            }}
          >
            <Trash2 size={20} />
          </div>
          <div>
            <h1 style={{ margin: 0, fontSize: 22 }}>{t("trash.title")}</h1>
            <p style={{ margin: "2px 0 0", fontSize: 13, color: "var(--text-secondary)" }}>
              {t("trash.subtitle")}
            </p>
          </div>
        </div>
      </div>

      <div className="view-scroll">
        <div className="database-content" style={{ maxWidth: 860, margin: "0 auto" }}>
          {items.length === 0 ? (
            <div className="empty-state">{t("trash.empty")}</div>
          ) : (
            <div className="data-list">
              {items.map((o) => (
                <div
                  key={o.id}
                  className="data-list-row"
                  style={{ background: "var(--bg-card)", borderColor: "var(--border-subtle)" }}
                >
                  <StudioIcon name={o.typeIcon} size={15} color={o.typeColor} />
                  <div style={{ flex: 1 }}>
                    <div style={{ fontWeight: 600 }}>{o.title}</div>
                    <div style={{ fontSize: 12, color: "var(--text-muted)" }}>
                      {typeName(o.typeName, o.typeSlug)} ·{" "}
                      {t("trash.deletedAt", {
                        date: o.deletedAt ? new Date(o.deletedAt).toLocaleString(locale) : "",
                      })}
                    </div>
                  </div>
                  <button className="btn btn-sm" onClick={() => handleRestore(o.id)}>
                    <RotateCcw size={13} /> {t("common.restore")}
                  </button>
                  <button className="btn btn-sm btn-danger" onClick={() => handlePurge(o.id)}>
                    <Trash2 size={13} /> {t("trash.purge")}
                  </button>
                </div>
              ))}
            </div>
          )}
        </div>
      </div>
    </div>
  );
};
