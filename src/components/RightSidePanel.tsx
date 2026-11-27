import React, { useEffect, useState } from "react";
import {
  ArrowLeftRight,
  BarChart2,
  ExternalLink,
  Link2,
  ListTree,
  Network,
  Paperclip,
  Tag as TagIcon,
  X,
} from "lucide-react";
import { api, extractErrorMessage } from "../api/client";
import type { ObjectDetail, SidePanelItem, Tag } from "../types/models";
import { useI18n } from "../i18n";
import { enqueueObjectSave, notifyObjectUpdated, subscribeObjectUpdated } from "../utils/flushRegistry";
import { StudioIcon } from "./Icon";
import { MediaImage } from "./MediaImage";
import { getTagBadgeStyle, getTypeBadgeStyle } from "../utils/palette";
import { stripInlineFormattingToPlainText } from "../editor/serializer";

interface RightSidePanelProps {
  items: SidePanelItem[];
  activeObject: ObjectDetail | null;
  allTags: Tag[];
  spaceId: string;
  width?: number;
  onCloseItem: (id: string) => void;
  onSwapWithMain: (objectId: string) => void;
  onOpenObject: (objectId: string, inSidePanel?: boolean) => void;
  onOpenTag: (tagId: string) => void;
  onAddInspector: () => void;
  onAddLocalGraph: (objectId: string) => void;
}

function renderSidePanelText(
  text: string,
  onOpenObject: (id: string) => void,
): React.ReactNode {
  const re = /@\[\[([^|\]]+)\|([^\]]+)\]\]/g;
  const parts: React.ReactNode[] = [];
  let last = 0;
  let m: RegExpExecArray | null;
  let key = 0;
  while ((m = re.exec(text)) !== null) {
    if (m.index > last) parts.push(stripInlineFormattingToPlainText(text.slice(last, m.index)));
    const targetId = m[1];
    const label = m[2];
    parts.push(
      <button
        key={`sp_m_${key++}`}
        type="button"
        className="inline-mention"
        style={{ fontSize: 13 }}
        onClick={() => onOpenObject(targetId)}
      >
        <Link2 size={11} style={{ color: "var(--text-muted)" }} />
        <span>{label}</span>
      </button>,
    );
    last = m.index + m[0].length;
  }
  if (last < text.length) parts.push(stripInlineFormattingToPlainText(text.slice(last)));
  return parts;
}

const SidePanelObjectPane: React.FC<{
  objectId: string;
  onSwap: () => void;
  onClose: () => void;
  onOpenObject: (id: string) => void;
}> = ({ objectId, onSwap, onClose, onOpenObject }) => {
  const { lang, t, typeName } = useI18n();
  const [detail, setDetail] = useState<ObjectDetail | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);

  useEffect(() => {
    let alive = true;
    setLoadError(null);
    api
      .getObjectDetail(objectId)
      .then((d) => {
        if (alive) {
          setDetail(d);
          setLoadError(null);
        }
      })
      .catch((e) => {
        if (alive) {
          setDetail(null);
          setLoadError(extractErrorMessage(e, lang));
        }
      });
    const unsub = subscribeObjectUpdated((updated) => {
      if (alive && updated.object.id === objectId) {
        setDetail((prev) =>
          prev && updated.object.revision < prev.object.revision ? prev : updated,
        );
        setLoadError(null);
      }
    });
    return () => {
      alive = false;
      unsub();
    };
  }, [objectId, lang]);

  if (!detail) {
    return (
      <div className="sidepanel-pane">
        <div className="sidepanel-pane-hdr">
          <span style={{ color: loadError ? "var(--danger)" : "var(--text-muted)" }}>
            {loadError ? t("object.notFound") : t("common.loading")}
          </span>
          <button className="icon-btn" onClick={onClose} title={t("common.close")}>
            <X size={13} />
          </button>
        </div>
        {loadError && (
          <div className="sidepanel-pane-body" style={{ fontSize: 12, color: "var(--text-muted)" }}>
            {loadError}
          </div>
        )}
      </div>
    );
  }

  const obj = detail.object;
  const weblinkUrl = typeof obj.properties?.url === "string" ? obj.properties.url : "";

  const handleToggleTodo = async (blockId: string, nextChecked: boolean) => {
    await enqueueObjectSave(obj.id, async () => {
      try {
        await api.toggleTask("block", obj.id, blockId, nextChecked);
        const fresh = await api.getObjectDetail(obj.id);
        setDetail(fresh);
        notifyObjectUpdated(fresh);
      } catch {
        // ignore
      }
    });
  };

  return (
    <div className="sidepanel-pane">
      <div className="sidepanel-pane-hdr">
        <div style={{ display: "flex", alignItems: "center", gap: 6, minWidth: 0 }}>
          <StudioIcon name={obj.icon || obj.typeIcon} size={13} color={obj.typeColor} />
          <span className="nav-item-label">{obj.title}</span>
        </div>
        <div style={{ display: "flex", alignItems: "center", gap: 2 }}>
          <button className="icon-btn" onClick={onSwap} title={t("sidepanel.swapTooltip")}>
            <ArrowLeftRight size={13} />
          </button>
          <button className="icon-btn" onClick={onClose} title={t("common.close")}>
            <X size={13} />
          </button>
        </div>
      </div>
      <div className="sidepanel-pane-body selectable">
        {obj.coverMediaId && (
          <div style={{ marginBottom: 10, borderRadius: 8, overflow: "hidden", maxHeight: 126 }}>
            <MediaImage
              mediaId={obj.coverMediaId}
              scope={{
                spaceId: obj.spaceId,
                ownerKind: "object",
                ownerId: obj.id,
                assetId: obj.coverMediaId,
              }}
              alt={obj.title}
              style={{ width: "100%", height: 118, objectFit: "cover", display: "block" }}
            />
          </div>
        )}

        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 6, marginBottom: 6 }}>
          <span
            className="object-type-chip"
            style={getTypeBadgeStyle(obj.typeColor)}
          >
            <StudioIcon name={obj.typeIcon} size={11} color={obj.typeColor} />
            {typeName(obj.typeName, obj.typeSlug)}
          </span>
          {obj.typeSlug === "weblink" && weblinkUrl && (
            <button
              className="btn btn-sm btn-ghost"
              style={{ height: 22, fontSize: 11 }}
              onClick={() => api.openExternalUrl(weblinkUrl).catch(() => {})}
            >
              <ExternalLink size={11} /> {t("common.open")}
            </button>
          )}
        </div>

        <h3 style={{ margin: "4px 0 6px", fontSize: 16.5 }}>{obj.title}</h3>
        {obj.subtitle && (
          <p style={{ margin: "0 0 12px", fontSize: 12.5, color: "var(--text-secondary)", lineHeight: 1.5 }}>
            {obj.subtitle}
          </p>
        )}

        <div style={{ display: "flex", flexDirection: "column", gap: 7, fontSize: 13.5 }}>
          {detail.blocks.map((b) => {
            if (b.blockType === "divider") return <hr key={b.id} className="block-divider" />;
            if (b.blockType === "image" && typeof b.props.mediaId === "string") {
              return (
                <MediaImage
                  key={b.id}
                  mediaId={b.props.mediaId}
                  scope={{
                    spaceId: obj.spaceId,
                    ownerKind: "object",
                    ownerId: obj.id,
                    assetId: b.props.mediaId,
                  }}
                  alt=""
                  style={{ width: "100%", borderRadius: 8, maxHeight: 190, objectFit: "cover" }}
                />
              );
            }
            if (b.blockType === "attachment" && typeof b.props.assetId === "string") {
              const summary = detail.assetRefs?.[b.props.assetId];
              return (
                <div
                  key={b.id}
                  style={{
                    display: "flex",
                    alignItems: "center",
                    gap: 7,
                    padding: "6px 9px",
                    borderRadius: 7,
                    border: "1px solid var(--border-base)",
                    background: "var(--bg-canvas-subtle)",
                    fontSize: 12,
                  }}
                >
                  <Paperclip size={12.5} style={{ color: "var(--text-muted)", flexShrink: 0 }} />
                  <span style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                    {summary?.displayName || b.props.assetId.slice(0, 12)}
                  </span>
                </div>
              );
            }
            if (
              b.blockType === "heading1" ||
              b.blockType === "heading2" ||
              b.blockType === "heading3" ||
              b.blockType === "heading4"
            ) {
              return (
                <div key={b.id} style={{ fontWeight: 650, marginTop: 6 }}>
                  {renderSidePanelText(b.content, onOpenObject)}
                </div>
              );
            }
            if (b.blockType === "table") {
              const hdrs = Array.isArray(b.props.headers) ? (b.props.headers as string[]) : [];
              const rws = Array.isArray(b.props.rows) ? (b.props.rows as string[][]) : [];
              if (hdrs.length > 0) {
                return (
                  <div key={b.id} className="table-block-scroll" style={{ margin: "2px 0" }}>
                    <table className="pm-markdown-table" style={{ fontSize: 11.5 }}>
                      <thead>
                        <tr>
                          {hdrs.map((h, ci) => (
                            <th key={ci} style={{ padding: "4px 8px" }}>
                              {renderSidePanelText(String(h || ""), onOpenObject)}
                            </th>
                          ))}
                        </tr>
                      </thead>
                      <tbody>
                        {rws.map((r, ri) => (
                          <tr key={ri}>
                            {hdrs.map((_, ci) => (
                              <td key={ci} style={{ padding: "4px 8px" }}>
                                {renderSidePanelText(String(r?.[ci] || ""), onOpenObject)}
                              </td>
                            ))}
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                );
              }
            }
            if (b.blockType === "todo") {
              const checked = Boolean(b.props.checked);
              return (
                <label
                  key={b.id}
                  style={{
                    display: "flex",
                    alignItems: "flex-start",
                    gap: 7,
                    color: checked ? "var(--text-muted)" : undefined,
                    cursor: "pointer",
                  }}
                >
                  <input
                    type="checkbox"
                    checked={checked}
                    onChange={(e) => handleToggleTodo(b.id, e.target.checked)}
                    style={{ marginTop: 4, accentColor: "var(--text-primary)", cursor: "pointer" }}
                  />
                  <span style={{ textDecoration: checked ? "line-through" : undefined }}>
                    {renderSidePanelText(b.content, onOpenObject)}
                  </span>
                </label>
              );
            }
            if (b.blockType === "code") {
              return (
                <pre
                  key={b.id}
                  style={{
                    background: "var(--bg-code)",
                    padding: 8,
                    borderRadius: 6,
                    fontFamily: "var(--font-mono)",
                    fontSize: 11.5,
                    overflowX: "auto",
                    margin: 0,
                  }}
                >
                  {b.content}
                </pre>
              );
            }
            if (!b.content.trim()) return null;
            return (
              <p key={b.id} style={{ margin: 0, color: "var(--text-primary)", whiteSpace: "pre-wrap", lineHeight: 1.55 }}>
                {renderSidePanelText(b.content, onOpenObject)}
              </p>
            );
          })}
        </div>

        {detail.backlinks.length > 0 && (
          <div style={{ marginTop: 16, paddingTop: 10, borderTop: "1px solid var(--border-subtle)" }}>
            <div style={{ fontSize: 11.5, fontWeight: 600, color: "var(--text-muted)", marginBottom: 6 }}>
              {t("sidepanel.backlinksCount", { count: detail.backlinks.length })}
            </div>
            {detail.backlinks.map((bl, idx) => (
              <div
                key={`${bl.sourceObjectId}-${idx}`}
                className="backlink-card"
                style={{ padding: "7px 10px" }}
                onClick={() => onOpenObject(bl.sourceObjectId)}
              >
                <div style={{ fontSize: 12.5, fontWeight: 600 }}>{bl.sourceTitle}</div>
                <div style={{ fontSize: 11.5, color: "var(--text-secondary)" }}>
                  {bl.contextSnippet}
                </div>
              </div>
            ))}
          </div>
        )}
      </div>
    </div>
  );
};

const SidePanelLocalGraphPane: React.FC<{
  targetObjectId?: string;
  activeObject: ObjectDetail | null;
  onClose: () => void;
  onOpenObject: (id: string) => void;
}> = ({ targetObjectId, activeObject, onClose, onOpenObject }) => {
  const { t } = useI18n();
  const [fetchedDetail, setFetchedDetail] = useState<ObjectDetail | null>(null);
  const needsFetch = Boolean(targetObjectId && activeObject?.object.id !== targetObjectId);

  useEffect(() => {
    if (!targetObjectId || !needsFetch) {
      setFetchedDetail(null);
      return;
    }
    let alive = true;
    api
      .getObjectDetail(targetObjectId)
      .then((d) => {
        if (alive) setFetchedDetail(d);
      })
      .catch(() => {
        if (alive) setFetchedDetail(null);
      });
    const unsub = subscribeObjectUpdated((updated) => {
      if (alive && updated.object.id === targetObjectId) {
        setFetchedDetail((prev) =>
          prev && updated.object.revision < prev.object.revision ? prev : updated,
        );
      }
    });
    return () => {
      alive = false;
      unsub();
    };
  }, [targetObjectId, needsFetch]);

  const targetDetail = targetObjectId
    ? activeObject?.object.id === targetObjectId
      ? activeObject
      : fetchedDetail
    : activeObject;

  return (
    <div className="sidepanel-pane">
      <div className="sidepanel-pane-hdr">
        <span style={{ display: "inline-flex", alignItems: "center", gap: 6, minWidth: 0 }}>
          <Network size={13} style={{ flexShrink: 0 }} />
          <span className="nav-item-label">
            {targetDetail && targetObjectId
              ? `${t("sidepanel.connections")}: ${targetDetail.object.title}`
              : t("sidepanel.connections")}
          </span>
        </span>
        <button className="icon-btn" onClick={onClose} title={t("common.close")}>
          <X size={13} />
        </button>
      </div>
      <div className="sidepanel-pane-body">
        {targetDetail ? (
          <>
            <div style={{ fontSize: 11.5, fontWeight: 550, color: "var(--text-muted)", marginBottom: 6 }}>
              {t("sidepanel.outgoingCount", { count: targetDetail.outgoingLinks.length })}
            </div>
            {targetDetail.outgoingLinks.length === 0 ? (
              <div style={{ fontSize: 12, color: "var(--text-muted)", marginBottom: 12 }}>
                {t("sidepanel.noOutgoing")}
              </div>
            ) : (
              targetDetail.outgoingLinks.map((o) => (
                <button
                  key={o.id}
                  className="nav-item"
                  onClick={() => onOpenObject(o.id)}
                >
                  <StudioIcon name={o.typeIcon} size={13} color={o.typeColor} />
                  <span className="nav-item-label">{o.title}</span>
                </button>
              ))
            )}
            <div style={{ fontSize: 11.5, fontWeight: 550, color: "var(--text-muted)", margin: "12px 0 6px" }}>
              {t("sidepanel.backlinksCount", { count: targetDetail.backlinks.length })}
            </div>
            {targetDetail.backlinks.length === 0 ? (
              <div style={{ fontSize: 12, color: "var(--text-muted)" }}>{t("sidepanel.noBacklinks")}</div>
            ) : (
              targetDetail.backlinks.map((bl, idx) => (
                <button
                  key={`${bl.sourceObjectId}-${idx}`}
                  className="nav-item"
                  onClick={() => onOpenObject(bl.sourceObjectId)}
                >
                  <StudioIcon name={bl.sourceTypeIcon} size={13} color={bl.sourceTypeColor} />
                  <span className="nav-item-label">{bl.sourceTitle}</span>
                </button>
              ))
            )}
          </>
        ) : (
          <div style={{ fontSize: 12.5, color: "var(--text-muted)" }}>
            {t("sidepanel.openObjectForConnections")}
          </div>
        )}
      </div>
    </div>
  );
};

export const RightSidePanel: React.FC<RightSidePanelProps> = ({
  items,
  activeObject,
  allTags,
  width,
  onCloseItem,
  onSwapWithMain,
  onOpenObject,
  onOpenTag,
}) => {
  const { t, locale } = useI18n();
  const headings = activeObject
    ? activeObject.blocks.filter(
        (b) =>
          (b.blockType === "heading1" ||
            b.blockType === "heading2" ||
            b.blockType === "heading3" ||
            b.blockType === "heading4") &&
          b.content.trim().length > 0,
      )
    : [];

  const charCount = activeObject
    ? activeObject.blocks.reduce((sum, b) => sum + b.content.length, 0)
    : 0;

  const assignedTags = activeObject
    ? activeObject.object.tagIds
        .map((id) => allTags.find((t) => t.id === id))
        .filter((t): t is Tag => Boolean(t))
    : [];

  const scrollToHeading = (blockId: string) => {
    const el = document.querySelector(`[data-block-id="${blockId}"]`);
    if (el) {
      el.scrollIntoView({ behavior: "smooth", block: "center" });
      el.classList.add("block-flash");
      window.setTimeout(() => el.classList.remove("block-flash"), 1100);
    }
  };

  return (
    <aside className="right-sidepanel" style={width ? { width } : undefined}>
      <div className="sidepanel-stack">
        {items.length === 0 ? (
          <div className="empty-state" style={{ padding: "40px 18px" }}>
            <p style={{ fontSize: 13, margin: "0 0 6px" }}>{t("sidepanel.emptyTitle")}</p>
            <p style={{ fontSize: 12, margin: 0 }}>
              {t("sidepanel.emptyHintBefore")}
              <strong>{t("sidepanel.emptyHintBold")}</strong>
              {t("sidepanel.emptyHintAfter")}
            </p>
          </div>
        ) : (
          items.map((item) => {
            if (item.kind === "object") {
              return (
                <SidePanelObjectPane
                  key={item.id}
                  objectId={item.objectId}
                  onSwap={() => onSwapWithMain(item.objectId)}
                  onClose={() => onCloseItem(item.id)}
                  onOpenObject={(id) => onOpenObject(id, false)}
                />
              );
            }

            if (item.kind === "local_graph") {
              return (
                <SidePanelLocalGraphPane
                  key={item.id}
                  targetObjectId={item.objectId}
                  activeObject={activeObject}
                  onClose={() => onCloseItem(item.id)}
                  onOpenObject={(id) => onOpenObject(id, false)}
                />
              );
            }

            // Capacities Unified Object Sidebar (Outline + Objects & Tags + Stats stacked cleanly!)
            return (
              <div key={item.id} className="sidepanel-pane">
                <div className="sidepanel-pane-hdr">
                  <span style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                    <ListTree size={13} /> {t("sidepanel.outlineAndInfo")}
                  </span>
                  <button className="icon-btn" onClick={() => onCloseItem(item.id)} title={t("common.close")}>
                    <X size={13} />
                  </button>
                </div>
                <div className="sidepanel-pane-body">
                  {!activeObject ? (
                    <div style={{ fontSize: 12.5, color: "var(--text-muted)" }}>
                      {t("sidepanel.openNoteForOutline")}
                    </div>
                  ) : (
                    <div style={{ display: "flex", flexDirection: "column", gap: 18 }}>
                      {/* 1. Outline */}
                      <div>
                        <div className="inspector-section-title">
                          <ListTree size={13} style={{ color: "var(--text-muted)" }} />
                          <span>{t("sidepanel.outline")}</span>
                        </div>
                        {headings.length === 0 ? (
                          <div style={{ fontSize: 12, color: "var(--text-muted)" }}>
                            {t("sidepanel.outlineEmpty")}
                          </div>
                        ) : (
                          <div style={{ display: "flex", flexDirection: "column", gap: 1 }}>
                            {headings.map((h) => (
                              <button
                                key={h.id}
                                type="button"
                                className="outline-item-btn"
                                style={{
                                  paddingLeft:
                                    h.blockType === "heading4"
                                      ? 30
                                      : h.blockType === "heading3"
                                        ? 22
                                        : h.blockType === "heading2"
                                          ? 12
                                          : 4,
                                  fontWeight: h.blockType === "heading1" ? 550 : 400,
                                }}
                                onClick={() => scrollToHeading(h.id)}
                              >
                                {stripInlineFormattingToPlainText(h.content)}
                              </button>
                            ))}
                          </div>
                        )}
                      </div>

                      {/* 2. Objects & Tags (just like Capacities Object Sidebar!) */}
                      <div style={{ paddingTop: 12, borderTop: "1px solid var(--border-subtle)" }}>
                        <div className="inspector-section-title">
                          <TagIcon size={12.5} style={{ color: "var(--text-muted)" }} />
                          <span>{t("sidepanel.objectsAndTags")}</span>
                        </div>
                        {assignedTags.length > 0 && (
                          <div style={{ display: "flex", flexWrap: "wrap", gap: 4, marginBottom: 8 }}>
                            {assignedTags.map((tg) => (
                              <button
                                key={tg.id}
                                type="button"
                                className="tag-chip"
                                style={getTagBadgeStyle(tg.color)}
                                onClick={() => onOpenTag(tg.id)}
                              >
                                {tg.name}
                              </button>
                            ))}
                          </div>
                        )}
                        {activeObject.outgoingLinks.length > 0 ? (
                          <div style={{ display: "flex", flexDirection: "column", gap: 2 }}>
                            {activeObject.outgoingLinks.map((o) => (
                              <button
                                key={o.id}
                                className="nav-item"
                                style={{ height: 26, fontSize: 12.5 }}
                                onClick={() => onOpenObject(o.id, false)}
                              >
                                <StudioIcon name={o.typeIcon} size={12} color={o.typeColor} />
                                <span className="nav-item-label">{o.title}</span>
                              </button>
                            ))}
                          </div>
                        ) : assignedTags.length === 0 ? (
                          <div style={{ fontSize: 12, color: "var(--text-muted)" }}>{t("sidepanel.noLinksOrTags")}</div>
                        ) : null}
                      </div>

                      {/* 3. Stats (Right-aligned tabular figures, matching Capacities!) */}
                      <div style={{ paddingTop: 12, borderTop: "1px solid var(--border-subtle)" }}>
                        <div className="inspector-section-title">
                          <BarChart2 size={13} style={{ color: "var(--text-muted)" }} />
                          <span>{t("sidepanel.stats")}</span>
                        </div>
                        <div className="inspector-stat-row">
                          <span>{t("sidepanel.words")}</span>
                          <strong>{activeObject.object.wordCount}</strong>
                        </div>
                        <div className="inspector-stat-row">
                          <span>{t("sidepanel.characters")}</span>
                          <strong>{charCount.toLocaleString(locale)}</strong>
                        </div>
                        <div className="inspector-stat-row">
                          <span>{t("sidepanel.blocks")}</span>
                          <strong>{activeObject.blocks.length}</strong>
                        </div>
                        <div className="inspector-stat-row">
                          <span>{t("sidepanel.backlinks")}</span>
                          <strong>{activeObject.backlinks.length}</strong>
                        </div>
                        <div className="inspector-stat-row" style={{ marginTop: 6, paddingTop: 6, borderTop: "1px solid var(--border-subtle)" }}>
                          <span>{t("sidepanel.createdAt")}</span>
                          <strong>{new Date(activeObject.object.createdAt).toLocaleDateString(locale)}</strong>
                        </div>
                        <div className="inspector-stat-row">
                          <span>{t("sidepanel.lastUpdated")}</span>
                          <strong>{new Date(activeObject.object.updatedAt).toLocaleDateString(locale)}</strong>
                        </div>
                      </div>
                    </div>
                  )}
                </div>
              </div>
            );
          })
        )}
      </div>
    </aside>
  );
};
