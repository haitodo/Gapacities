import React, { useEffect, useRef, useState } from "react";
import {
  Calendar,
  CheckSquare,
  CircleDashed,
  DatabaseBackup,
  Globe,
  Hash,
  Home,
  Languages,
  Lock,
  Moon,
  Network,
  Pin,
  Plus,
  Search,
  Settings,
  Sparkles,
} from "lucide-react";
import { api } from "../api/client";
import type { ObjectTemplateSummary, ObjectType, SearchHit, SpaceBootstrap } from "../types/models";
import { useI18n } from "../i18n";
import { StudioIcon } from "./Icon";
import { getTagBadgeStyle, getTypeBadgeStyle } from "../utils/palette";
import { looksLikeUrl } from "../utils/url";

interface CommandPaletteProps {
  bootstrap: SpaceBootstrap;
  passphraseEnabled: boolean;
  onClose: () => void;
  onOpenObject: (id: string, opts?: { newTab?: boolean; sidePanel?: boolean }) => void;
  onOpenType: (typeId: string) => void;
  onOpenTag: (tagId: string, opts?: { newTab?: boolean }) => void;
  onOpenAddWeblink: (initialUrl?: string) => void;
  onCreateWithTitle: (typeId: string, title: string) => void;
  onCreateFromTemplate?: (templateId: string) => void;
  onOpenTemplate?: (templateId: string, opts?: { newTab?: boolean }) => void;
  onAction: (action: string) => void;
}

type PaletteEntry =
  | { kind: "weblink_url"; key: string; url: string }
  | { kind: "hit"; key: string; hit: SearchHit }
  | { kind: "create_inline"; key: string; objectType: ObjectType; title: string }
  | { kind: "use_template"; key: string; template: ObjectTemplateSummary; objectType?: ObjectType }
  | { kind: "edit_template"; key: string; template: ObjectTemplateSummary; objectType?: ObjectType }
  | { kind: "nav_type"; key: string; objectType: ObjectType }
  | {
      kind: "nav_tag";
      key: string;
      tagId: string;
      name: string;
      color: string;
      description: string;
      pinned: boolean;
      objectCount: number;
    }
  | {
      kind: "action";
      key: string;
      id: string;
      label: string;
      desc: string;
      shortcut?: string;
      icon: React.ReactNode;
    };

export const CommandPalette: React.FC<CommandPaletteProps> = ({
  bootstrap,
  passphraseEnabled,
  onClose,
  onOpenObject,
  onOpenType,
  onOpenTag,
  onOpenAddWeblink,
  onCreateWithTitle,
  onCreateFromTemplate,
  onOpenTemplate,
  onAction,
}) => {
  const { t, typeName, typePlural } = useI18n();
  const [query, setQuery] = useState("");
  const [hits, setHits] = useState<SearchHit[]>([]);
  const [selectedIndex, setSelectedIndex] = useState(0);
  const [latencyMs, setLatencyMs] = useState<number | null>(null);
  const listRef = useRef<HTMLDivElement | null>(null);
  const searchSeqRef = useRef(0);

  const trimmed = query.trim();
  const lower = trimmed.toLowerCase();
  const isUrl = looksLikeUrl(trimmed);
  const isHashMode = trimmed.startsWith("#");

  useEffect(() => {
    // Skip backend FTS IPC completely in #tag or URL capture modes
    if (isHashMode || isUrl) {
      setSelectedIndex(0);
      return;
    }
    const seq = ++searchSeqRef.current;
    const runSearch = () => {
      const t0 = performance.now();
      api
        .searchObjects(bootstrap.activeSpace.id, trimmed, 14)
        .then((res) => {
          if (searchSeqRef.current !== seq) return;
          setHits(res);
          setSelectedIndex(0);
          setLatencyMs(Math.max(0.1, performance.now() - t0));
        })
        .catch(() => {});
    };
    if (!trimmed) {
      runSearch();
      return;
    }
    const id = window.setTimeout(runSearch, 140);
    return () => window.clearTimeout(id);
  }, [trimmed, isHashMode, isUrl, bootstrap.activeSpace.id]);

  // Keep selected row visible when navigating with arrows
  useEffect(() => {
    const el = listRef.current?.querySelector<HTMLElement>(`[data-cmd-idx="${selectedIndex}"]`);
    el?.scrollIntoView({ block: "nearest" });
  }, [selectedIndex]);

  const entries: PaletteEntry[] = [];

  // 1. Auto-detected URL -> Instant Add Weblink at top!
  if (isUrl) {
    entries.push({ kind: "weblink_url", key: "weblink_url", url: trimmed });
  }

  // 1.5. `#` Prefix -> Priority Tag Search Mode (instant jump even with hundreds of tags!)
  const matchedTags = (() => {
    if (!trimmed || isUrl) return [];
    const tagQ = isHashMode ? lower.slice(1).trim() : lower;
    return bootstrap.tags
      .filter((tg) => {
        if (!tagQ) return isHashMode;
        return (
          tg.name.toLowerCase().includes(tagQ) ||
          tg.description.toLowerCase().includes(tagQ)
        );
      })
      .slice(0, isHashMode ? 24 : 8);
  })();

  if (isHashMode) {
    for (const tg of matchedTags) {
      entries.push({
        kind: "nav_tag",
        key: `tag_${tg.id}`,
        tagId: tg.id,
        name: tg.name,
        color: tg.color,
        description: tg.description,
        pinned: tg.pinned,
        objectCount: tg.objectCount,
      });
    }
  }

  // 2. Search hits
  if (!isHashMode) {
    for (const h of hits) {
      entries.push({ kind: "hit", key: `hit_${h.objectId}`, hit: h });
    }
  }

  // 3. Matching Object Types & Tags (when searching)
  if (trimmed && !isUrl && !isHashMode) {
    for (const ot of bootstrap.objectTypes) {
      if (
        ot.name.toLowerCase().includes(lower) ||
        ot.pluralName.toLowerCase().includes(lower) ||
        typeName(ot).toLowerCase().includes(lower) ||
        typePlural(ot).toLowerCase().includes(lower)
      ) {
        entries.push({ kind: "nav_type", key: `type_${ot.id}`, objectType: ot });
      }
    }
    for (const tg of matchedTags) {
      entries.push({
        kind: "nav_tag",
        key: `tag_${tg.id}`,
        tagId: tg.id,
        name: tg.name,
        color: tg.color,
        description: tg.description,
        pinned: tg.pinned,
        objectCount: tg.objectCount,
      });
    }
  }

  // 4. Instant Create from Query (Capacities signature!)
  if (trimmed && !isUrl && !isHashMode) {
    const quickTypes = bootstrap.objectTypes
      .filter((t) => ["page", "concept", "task", "project", "book"].includes(t.slug))
      .slice(0, 3);
    for (const ot of quickTypes) {
      entries.push({
        kind: "create_inline",
        key: `create_${ot.id}`,
        objectType: ot,
        title: trimmed,
      });
    }

    // 4.5. Matching Templates -> Create from Template or Edit in Template Studio
    const matchedTemplates = (bootstrap.templates || [])
      .filter((tpl) => {
        const ot = bootstrap.objectTypes.find((x) => x.id === tpl.typeId);
        const otLabel = ot ? typeName(ot).toLowerCase() : "";
        return (
          tpl.name.toLowerCase().includes(lower) ||
          tpl.description.toLowerCase().includes(lower) ||
          otLabel.includes(lower) ||
          "template".includes(lower) ||
          "テンプレート".includes(lower)
        );
      })
      .slice(0, 5);
    for (const tpl of matchedTemplates) {
      const ot = bootstrap.objectTypes.find((x) => x.id === tpl.typeId);
      if (onCreateFromTemplate && ot?.slug !== "daily_note") {
        entries.push({
          kind: "use_template",
          key: `use_tpl_${tpl.id}`,
          template: tpl,
          objectType: ot,
        });
      }
      if (onOpenTemplate) {
        entries.push({
          kind: "edit_template",
          key: `edit_tpl_${tpl.id}`,
          template: tpl,
          objectType: ot,
        });
      }
    }
  }

  // 5. Studio Actions
  const allActions: Extract<PaletteEntry, { kind: "action" }>[] = [
    { kind: "action", key: "act_home", id: "home", label: t("cmd.action.home.label"), desc: t("cmd.action.home.desc"), shortcut: "Ctrl+Shift+H", icon: <Home size={14} /> },
    { kind: "action", key: "act_weblink", id: "add_weblink", label: t("cmd.action.weblink.label"), desc: t("cmd.action.weblink.desc"), icon: <Globe size={14} /> },
    { kind: "action", key: "act_new", id: "quick_create", label: t("cmd.action.new.label"), desc: t("cmd.action.new.desc"), shortcut: "Ctrl+U", icon: <Plus size={14} /> },
    { kind: "action", key: "act_today", id: "today", label: t("cmd.action.today.label"), desc: t("cmd.action.today.desc"), icon: <Calendar size={14} /> },
    { kind: "action", key: "act_tasks", id: "tasks", label: t("cmd.action.tasks.label"), desc: t("cmd.action.tasks.desc"), icon: <CheckSquare size={14} /> },
    { kind: "action", key: "act_graph", id: "graph", label: t("cmd.action.graph.label"), desc: t("cmd.action.graph.desc"), icon: <Network size={14} /> },
    { kind: "action", key: "act_tags", id: "tags", label: t("cmd.action.tags.label"), desc: t("cmd.action.tags.desc"), icon: <Hash size={14} /> },
    { kind: "action", key: "act_focus", id: "focus", label: t("cmd.action.focus.label"), desc: t("cmd.action.focus.desc"), icon: <CircleDashed size={14} /> },
    { kind: "action", key: "act_theme", id: "theme", label: t("cmd.action.theme.label"), desc: t("cmd.action.theme.desc"), icon: <Moon size={14} /> },
    { kind: "action", key: "act_lang", id: "language", label: t("cmd.action.language.label"), desc: t("cmd.action.language.desc"), icon: <Languages size={14} /> },
    { kind: "action", key: "act_snap", id: "snapshot", label: t("cmd.action.snapshot.label"), desc: t("cmd.action.snapshot.desc"), icon: <DatabaseBackup size={14} /> },
    { kind: "action", key: "act_settings", id: "settings", label: t("cmd.action.settings.label"), desc: t("cmd.action.settings.desc"), shortcut: "Ctrl+,", icon: <Settings size={14} /> },
    ...(passphraseEnabled
      ? [{ kind: "action" as const, key: "act_lock", id: "lock", label: t("cmd.action.lock.label"), desc: t("cmd.action.lock.desc"), shortcut: "Ctrl+Shift+L", icon: <Lock size={14} /> }]
      : []),
  ];
  const rawActions = isHashMode
    ? allActions.filter((a) => a.id === "tags")
    : allActions.filter(
        (a) =>
          trimmed === "" ||
          a.label.toLowerCase().includes(lower) ||
          a.desc.toLowerCase().includes(lower),
      );

  for (const a of rawActions) {
    entries.push(a);
  }

  const executeEntry = (entry: PaletteEntry, mods?: { newTab?: boolean; sidePanel?: boolean }) => {
    if (entry.kind === "weblink_url") {
      onClose();
      onOpenAddWeblink(entry.url);
    } else if (entry.kind === "hit") {
      onOpenObject(entry.hit.objectId, mods);
      onClose();
    } else if (entry.kind === "nav_type") {
      onOpenType(entry.objectType.id);
      onClose();
    } else if (entry.kind === "nav_tag") {
      onOpenTag(entry.tagId, { newTab: mods?.newTab });
      onClose();
    } else if (entry.kind === "create_inline") {
      onCreateWithTitle(entry.objectType.id, entry.title);
      onClose();
    } else if (entry.kind === "use_template") {
      onCreateFromTemplate?.(entry.template.id);
      onClose();
    } else if (entry.kind === "edit_template") {
      onOpenTemplate?.(entry.template.id, { newTab: mods?.newTab });
      onClose();
    } else if (entry.kind === "action") {
      onAction(entry.id);
      onClose();
    }
  };

  const handleKeyDown = (e: React.KeyboardEvent) => {
    if (e.nativeEvent.isComposing) return;
    if (e.key === "Escape") {
      e.preventDefault();
      onClose();
    } else if (e.key === "ArrowDown" && entries.length > 0) {
      e.preventDefault();
      setSelectedIndex((i) => (i + 1) % entries.length);
    } else if (e.key === "ArrowUp" && entries.length > 0) {
      e.preventDefault();
      setSelectedIndex((i) => (i - 1 + entries.length) % entries.length);
    } else if (e.key === "Enter" && entries.length > 0) {
      e.preventDefault();
      const chosen = entries[selectedIndex] || entries[0];
      if (chosen) {
        executeEntry(chosen, {
          newTab: e.ctrlKey || e.metaKey,
          sidePanel: e.shiftKey,
        });
      }
    }
  };

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div className="modal-card" onClick={(e) => e.stopPropagation()} onKeyDown={handleKeyDown}>
        <div className="cmd-input-row">
          <Search size={16} style={{ color: "var(--text-muted)", flexShrink: 0 }} />
          <input
            autoFocus
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder={t("cmd.placeholder")}
          />
          {latencyMs !== null && (
            <span style={{ fontSize: 11, color: "var(--text-muted)", fontFamily: "var(--font-mono)" }}>
              {latencyMs.toFixed(1)}ms
            </span>
          )}
          <span className="kbd">ESC</span>
        </div>

        <div className="cmd-list" ref={listRef}>
          {entries.length === 0 ? (
            <div className="empty-state" style={{ padding: "28px 12px" }}>
              {t("cmd.empty")}
            </div>
          ) : (
            entries.map((entry, i) => {
              const prevKind = i > 0 ? entries[i - 1].kind : null;
              let heading: string | null = null;
              if (entry.kind === "weblink_url") heading = t("cmd.heading.weblink");
              else if (entry.kind === "hit" && prevKind !== "hit")
                heading = trimmed ? t("cmd.heading.searchResults", { count: hits.length }) : t("cmd.heading.recent");
              else if (isHashMode && entry.kind === "nav_tag" && prevKind !== "nav_tag")
                heading = t("cmd.heading.tags", { count: matchedTags.length });
              else if ((entry.kind === "nav_type" || entry.kind === "nav_tag") && prevKind !== "nav_type" && prevKind !== "nav_tag")
                heading = t("cmd.heading.jump");
              else if (entry.kind === "create_inline" && prevKind !== "create_inline")
                heading = t("cmd.heading.createNew");
              else if (
                (entry.kind === "use_template" || entry.kind === "edit_template") &&
                prevKind !== "use_template" &&
                prevKind !== "edit_template"
              )
                heading = t("cmd.group.templates");
              else if (entry.kind === "action" && prevKind !== "action")
                heading = t("cmd.heading.commands");

              return (
                <React.Fragment key={entry.key}>
                  {heading && (
                    <div className="popover-heading" style={i > 0 ? { marginTop: 6 } : undefined}>
                      {heading}
                    </div>
                  )}
                  <button
                    data-cmd-idx={i}
                    className={`cmd-row ${selectedIndex === i ? "selected" : ""}`}
                    onMouseEnter={() => setSelectedIndex(i)}
                    onClick={(e) =>
                      executeEntry(entry, {
                        newTab: e.ctrlKey || e.metaKey,
                        sidePanel: e.shiftKey,
                      })
                    }
                  >
                    {entry.kind === "weblink_url" ? (
                      <>
                        <span
                          className="type-icon-pill"
                          style={getTypeBadgeStyle("#DB2777")}
                        >
                          <Globe size={13} />
                        </span>
                        <div style={{ flex: 1, minWidth: 0 }}>
                          <div className="cmd-row-title">
                            {t("cmd.weblinkCaptureTitle")}
                          </div>
                          <div className="cmd-row-sub">
                            {entry.url}
                          </div>
                        </div>
                        <span className="kbd">Enter</span>
                      </>
                    ) : entry.kind === "hit" ? (
                      <>
                        <span
                          className="type-icon-pill"
                          style={getTypeBadgeStyle(entry.hit.typeColor)}
                        >
                          <StudioIcon name={entry.hit.typeIcon} size={13} color={entry.hit.typeColor} />
                        </span>
                        <div style={{ flex: 1, minWidth: 0 }}>
                          <div className="cmd-row-title">{entry.hit.title}</div>
                          {entry.hit.snippet && (
                            <div className="cmd-row-sub">
                              {entry.hit.snippet}
                            </div>
                          )}
                        </div>
                        <span
                          className="badge-pill"
                          style={getTypeBadgeStyle(entry.hit.typeColor)}
                        >
                          {typeName(entry.hit.typeName)}
                        </span>
                      </>
                    ) : entry.kind === "nav_type" ? (
                      <>
                        <span
                          className="type-icon-pill"
                          style={getTypeBadgeStyle(entry.objectType.color)}
                        >
                          <StudioIcon name={entry.objectType.icon} size={13} color={entry.objectType.color} />
                        </span>
                        <div className="cmd-row-title" style={{ flex: 1, minWidth: 0 }}>
                          {t("cmd.openTypeList", { name: typePlural(entry.objectType) })}
                        </div>
                        <span className="nav-item-count">{entry.objectType.objectCount}</span>
                      </>
                    ) : entry.kind === "nav_tag" ? (
                      <>
                        <span
                          className="type-icon-pill"
                          style={getTagBadgeStyle(entry.color)}
                        >
                          <Hash size={13} />
                        </span>
                        <div style={{ flex: 1, minWidth: 0 }}>
                          <div className="cmd-row-title" style={{ display: "flex", alignItems: "center", gap: 6 }}>
                            <span>{t("cmd.viewTagObjects", { name: entry.name })}</span>
                            {entry.pinned && <Pin size={11} style={{ color: "var(--text-muted)" }} />}
                          </div>
                          {entry.description && (
                            <div className="cmd-row-sub">
                              {entry.description}
                            </div>
                          )}
                        </div>
                        <span className="nav-item-count">{entry.objectCount}</span>
                      </>
                    ) : entry.kind === "create_inline" ? (
                      <>
                        <span
                          className="type-icon-pill"
                          style={getTypeBadgeStyle(entry.objectType.color)}
                        >
                          <Plus size={13} />
                        </span>
                        <div style={{ flex: 1, minWidth: 0, fontSize: 13.5, lineHeight: 1.38 }}>
                          {t("cmd.createAsPrefix")}
                          <strong>{entry.title}</strong>
                          {t("cmd.createAsMiddle")}
                          <strong>{typeName(entry.objectType)}</strong>
                          {t("cmd.createAsSuffix")}
                        </div>
                      </>
                    ) : entry.kind === "use_template" ? (
                      <>
                        <span
                          className="type-icon-pill"
                          style={getTypeBadgeStyle(
                            entry.template.coverColor || entry.objectType?.color || "#6366F1",
                          )}
                        >
                          <StudioIcon
                            name={entry.template.icon || entry.objectType?.icon || "sparkles"}
                            size={13}
                            color={
                              entry.template.coverColor || entry.objectType?.color || "#6366F1"
                            }
                          />
                        </span>
                        <div style={{ flex: 1, minWidth: 0 }}>
                          <div className="cmd-row-title">
                            {t("cmd.template.createFrom", {
                              type: entry.objectType ? typeName(entry.objectType) : "",
                              name: entry.template.name,
                            })}
                          </div>
                          {entry.template.description && (
                            <div className="cmd-row-sub">{entry.template.description}</div>
                          )}
                        </div>
                      </>
                    ) : entry.kind === "edit_template" ? (
                      <>
                        <span className="type-icon-pill" style={getTypeBadgeStyle("#6366F1")}>
                          <Sparkles size={13} />
                        </span>
                        <div style={{ flex: 1, minWidth: 0 }}>
                          <div className="cmd-row-title">
                            {t("cmd.template.edit", { name: entry.template.name })}
                          </div>
                          <div className="cmd-row-sub">{ t("template.studio.badge") }</div>
                        </div>
                      </>
                    ) : (
                      <>
                        <span className="type-icon-pill" style={{ background: "var(--bg-input)" }}>
                          {entry.icon}
                        </span>
                        <div style={{ flex: 1, minWidth: 0 }}>
                          <div className="cmd-row-title">{entry.label}</div>
                          <div className="cmd-row-sub" style={{ fontSize: 11.5 }}>{entry.desc}</div>
                        </div>
                        {entry.shortcut && <span className="kbd">{entry.shortcut}</span>}
                      </>
                    )}
                  </button>
                </React.Fragment>
              );
            })
          )}
        </div>

        <div
          style={{
            padding: "8px 16px",
            borderTop: "1px solid var(--border-subtle)",
            display: "flex",
            justifyContent: "space-between",
            fontSize: 11.5,
            color: "var(--text-muted)",
            background: "var(--bg-canvas-subtle)",
          }}
        >
          <span>{t("cmd.footer.hints")}</span>
          <span>{t("cmd.footer.engine")}</span>
        </div>
      </div>
    </div>
  );
};
