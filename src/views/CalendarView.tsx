import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Calendar as CalendarIcon,
  CheckSquare,
  ChevronLeft,
  ChevronRight,
  ExternalLink,
  FilePlus2,
  Link2,
  Settings2,
  Sparkles,
} from "lucide-react";
import { api, extractErrorMessage } from "../api/client";
import type {
  BlockInput,
  CalendarDayDetail,
  CalendarDaySummary,
  ObjectDetail,
  ObjectDraftPreview,
  ObjectTemplateSummary,
  SpaceBootstrap,
} from "../types/models";
import { BlockEditor, type BlockEditorHandle } from "../components/BlockEditor";
import { StudioIcon } from "../components/Icon";
import { MediaImage } from "../components/MediaImage";
import { addDaysYmd, getLocalTodayYmd, parseYmd, toLocalYmd } from "../utils/dates";
import {
  formatFullDate,
  formatMonthYear,
  formatPaddedDailyHeading,
  formatThreeDayDate,
  useI18n,
} from "../i18n";
import { getTypeBadgeStyle } from "../utils/palette";
import { resolveObjectTypeUiConfig, type EditorPreferences } from "../utils/preferences";

interface CalendarViewProps {
  bootstrap: SpaceBootstrap;
  initialDate?: string;
  initialView?: "day" | "three_days" | "week" | "month";
  initialSubTab?: "daily_note" | "date_references" | "created_today";
  jumpTick?: number;
  editorPrefs?: EditorPreferences;
  onOpenObject: (objectId: string, opts?: { newTab?: boolean; sidePanel?: boolean }) => void;
  onOpenTypeSettings?: (typeId: string) => void;
  onDailyDetailLoaded: (detail: ObjectDetail | null) => void;
  onOpenAddWeblink?: (initialUrl?: string) => void;
  onBootstrapRefresh: () => void;
  onToast: (msg: string, kind?: "info" | "success" | "error") => void;
}

function buildMonthGrid42(year: number, monthIndex: number): string[] {
  const first = new Date(year, monthIndex, 1);
  const start = new Date(first);
  start.setDate(first.getDate() - first.getDay());
  return Array.from({ length: 42 }, (_, i) => {
    const cur = new Date(start);
    cur.setDate(start.getDate() + i);
    return toLocalYmd(cur);
  });
}

export const CalendarView: React.FC<CalendarViewProps> = ({
  bootstrap,
  initialDate,
  initialView = "day",
  initialSubTab = "daily_note",
  jumpTick = 0,
  editorPrefs,
  onOpenObject,
  onOpenTypeSettings,
  onDailyDetailLoaded,
  onOpenAddWeblink,
  onBootstrapRefresh,
  onToast,
}) => {
  const { lang, t, typeName, weekdays } = useI18n();
  const todayStr = getLocalTodayYmd();
  const [selectedDate, setSelectedDate] = useState(initialDate || todayStr);
  const [mode, setMode] = useState<"day" | "three_days" | "week" | "month">(initialView);
  const [daySubTab, setDaySubTab] = useState<"daily_note" | "date_references" | "created_today">(
    initialSubTab,
  );

  useEffect(() => {
    if (initialDate) setSelectedDate(initialDate);
  }, [initialDate, jumpTick]);

  useEffect(() => {
    if (initialView) setMode(initialView);
  }, [initialView, jumpTick]);

  useEffect(() => {
    if (initialSubTab) setDaySubTab(initialSubTab);
  }, [initialSubTab]);

  // Mini-calendar independent month browsing in Day mode
  const [miniMonth, setMiniMonth] = useState<{ year: number; month: number }>(() => {
    const d = parseYmd(initialDate || todayStr);
    return { year: d.getFullYear(), month: d.getMonth() };
  });

  const [rangeSummaries, setRangeSummaries] = useState<Map<string, CalendarDaySummary>>(new Map());
  const [dayDetail, setDayDetail] = useState<CalendarDayDetail | null>(null);
  const [dailyDraftPreview, setDailyDraftPreview] = useState<ObjectDraftPreview | null>(null);
  const [loadingDay, setLoadingDay] = useState(false);
  const [dailyRemountKey, setDailyRemountKey] = useState(0);
  const selectedDateRef = useRef(selectedDate);
  selectedDateRef.current = selectedDate;
  const dayDetailRef = useRef<CalendarDayDetail | null>(dayDetail);
  dayDetailRef.current = dayDetail;
  const dailyDraftPreviewRef = useRef<ObjectDraftPreview | null>(dailyDraftPreview);
  dailyDraftPreviewRef.current = dailyDraftPreview;
  const dailyMaterializeRef = useRef<{
    date: string;
    promise: Promise<ObjectDetail | null>;
  } | null>(null);
  const dailyEditorRef = useRef<BlockEditorHandle | null>(null);
  const rangeSeqRef = useRef(0);
  const daySeqRef = useRef(0);

  // Keep mini-calendar synced when selectedDate jumps to a different month
  useEffect(() => {
    const d = parseYmd(selectedDate);
    setMiniMonth((cur) =>
      cur.year === d.getFullYear() && cur.month === d.getMonth()
        ? cur
        : { year: d.getFullYear(), month: d.getMonth() },
    );
  }, [selectedDate]);

  // Derive exact [start, end] range key so clicking days within the same month never refetches the 42-day overview
  const selectedYearMonth = selectedDate.slice(0, 7);
  const rangeBounds = useMemo(() => {
    if (mode === "day") {
      const cells = buildMonthGrid42(miniMonth.year, miniMonth.month);
      return { start: cells[0], end: cells[cells.length - 1] };
    }
    if (mode === "month") {
      const [yStr, mStr] = selectedYearMonth.split("-");
      const cells = buildMonthGrid42(Number(yStr), Number(mStr) - 1);
      return { start: cells[0], end: cells[cells.length - 1] };
    }
    const base = parseYmd(selectedDate);
    if (mode === "week") {
      const s = new Date(base);
      s.setDate(base.getDate() - base.getDay());
      const start = toLocalYmd(s);
      return { start, end: addDaysYmd(start, 6) };
    }
    return { start: addDaysYmd(selectedDate, -1), end: addDaysYmd(selectedDate, 1) };
  }, [
    mode,
    miniMonth.year,
    miniMonth.month,
    mode === "month" ? selectedYearMonth : mode === "day" ? "" : selectedDate,
  ]);

  // Load range overview (with request-generation guard against out-of-order responses)
  useEffect(() => {
    const seq = ++rangeSeqRef.current;
    api
      .getCalendarRange(bootstrap.activeSpace.id, rangeBounds.start, rangeBounds.end)
      .then((list) => {
        if (rangeSeqRef.current !== seq) return;
        const m = new Map<string, CalendarDaySummary>();
        list.forEach((item) => m.set(item.date, item));
        setRangeSummaries(m);
      })
      .catch(() => {});
  }, [bootstrap.activeSpace.id, rangeBounds.start, rangeBounds.end]);

  // Load detailed day view — never writes to DB until the user actually edits (Draft-First for Today & all dates!)
  useEffect(() => {
    if (mode !== "day") return;
    const seq = ++daySeqRef.current;
    const targetDate = selectedDate;
    const spaceId = bootstrap.activeSpace.id;
    setLoadingDay(true);
    setDailyDraftPreview(null);
    api
      .getCalendarDay(spaceId, targetDate)
      .then(async (d) => {
        if (daySeqRef.current !== seq) return;
        if (d.dailyNote) {
          setDayDetail(d);
          setDailyDraftPreview(null);
          onDailyDetailLoaded(d.dailyNote);
          return;
        }
        try {
          const preview = await api.previewObjectDraft({
            spaceId,
            dailyDate: targetDate,
          });
          if (daySeqRef.current !== seq) return;
          setDayDetail(d);
          setDailyDraftPreview(preview);
          onDailyDetailLoaded(null);
        } catch {
          if (daySeqRef.current !== seq) return;
          setDayDetail(d);
          setDailyDraftPreview(null);
          onDailyDetailLoaded(null);
        }
      })
      .catch((e) => {
        if (daySeqRef.current === seq) onToast(extractErrorMessage(e), "error");
      })
      .finally(() => {
        if (daySeqRef.current === seq) setLoadingDay(false);
      });
  }, [bootstrap.activeSpace.id, selectedDate, mode]);

  const dailyType = useMemo(
    () => bootstrap.objectTypes.find((ot) => ot.slug === "daily_note") ?? null,
    [bootstrap.objectTypes],
  );
  const dailyTypeRef = useRef(dailyType);
  dailyTypeRef.current = dailyType;

  // Single-flight lazy persistence: creates the Daily Note in SQLite on first real edit inside BlockEditor
  const ensureDailyNotePersisted = useCallback(
    async (blocks: BlockInput[]): Promise<ObjectDetail | null> => {
      const targetDate = selectedDateRef.current;
      const spaceId = bootstrap.activeSpace.id;

      if (dayDetailRef.current?.date === targetDate && dayDetailRef.current.dailyNote) {
        return dayDetailRef.current.dailyNote;
      }
      if (dailyMaterializeRef.current?.date === targetDate) {
        return dailyMaterializeRef.current.promise;
      }

      const preview = dailyDraftPreviewRef.current;
      const previewObj =
        preview && preview.detail.object.dailyDate === targetDate ? preview.detail.object : null;
      const typeId = previewObj?.typeId || dailyTypeRef.current?.id;
      if (!typeId) return null;

      const work = (async (): Promise<ObjectDetail | null> => {
        const applyPersisted = (persisted: ObjectDetail) => {
          if (selectedDateRef.current === targetDate) {
            setDayDetail((prev) =>
              prev
                ? { ...prev, dailyNote: persisted }
                : { date: targetDate, dailyNote: persisted, createdToday: [], dateReferences: [] },
            );
            setDailyDraftPreview(null);
            onDailyDetailLoaded(persisted);
          }
          setRangeSummaries((prev) => {
            const next = new Map(prev);
            const existing = next.get(targetDate);
            next.set(targetDate, {
              date: targetDate,
              dailyNoteId: persisted.object.id,
              hasDailyContent: persisted.object.wordCount > 0,
              createdCount: existing?.createdCount ?? 0,
              referenceCount: existing?.referenceCount ?? 0,
              openTaskCount: existing?.openTaskCount ?? 0,
            });
            return next;
          });
          onBootstrapRefresh();
        };

        try {
          const created = await api.createObject(
            {
              spaceId,
              typeId,
              title: previewObj?.title || formatPaddedDailyHeading(parseYmd(targetDate), lang),
              subtitle: previewObj?.subtitle || undefined,
              icon: previewObj?.icon || "calendar",
              coverColor: previewObj?.coverColor || "#D97706",
              coverMediaId: previewObj?.coverMediaId || undefined,
              dailyDate: targetDate,
              properties: previewObj?.properties || {},
              tagIds: previewObj?.tagIds || [],
              collectionIds: previewObj?.collectionIds || [],
              initialBlocks: blocks,
            },
            {
              skipDefaultTemplate: true,
              wideMode: previewObj?.wideMode ?? false,
            },
          );
          applyPersisted(created);
          return created;
        } catch (err) {
          // Graceful fallback if another tab/panel concurrently created this day's Daily Note
          try {
            const existing = await api.getOrCreateDailyNote(spaceId, targetDate);
            const updated = await api.saveObjectBlocks(
              existing.object.id,
              blocks,
              existing.object.revision,
            );
            applyPersisted(updated);
            return updated;
          } catch {
            throw err;
          }
        } finally {
          if (dailyMaterializeRef.current?.date === targetDate) {
            dailyMaterializeRef.current = null;
          }
        }
      })();

      dailyMaterializeRef.current = { date: targetDate, promise: work };
      return work;
    },
    [bootstrap.activeSpace.id, lang, onDailyDetailLoaded, onBootstrapRefresh],
  );

  const stepPeriod = (dir: -1 | 1) => {
    if (mode === "month") {
      const d = parseYmd(selectedDate);
      const nextMonth = new Date(d.getFullYear(), d.getMonth() + dir, 1);
      setSelectedDate(toLocalYmd(nextMonth));
    } else if (mode === "week") {
      setSelectedDate(addDaysYmd(selectedDate, dir * 7));
    } else if (mode === "three_days") {
      setSelectedDate(addDaysYmd(selectedDate, dir * 3));
    } else {
      setSelectedDate(addDaysYmd(selectedDate, dir));
    }
  };

  const stepMiniMonth = (dir: -1 | 1) => {
    setMiniMonth((cur) => {
      const d = new Date(cur.year, cur.month + dir, 1);
      return { year: d.getFullYear(), month: d.getMonth() };
    });
  };

  const baseDate = useMemo(() => parseYmd(selectedDate), [selectedDate]);
  const headerLabel =
    mode === "month"
      ? formatMonthYear(baseDate.getFullYear(), baseDate.getMonth(), lang)
      : formatFullDate(baseDate, lang);

  const buildGridDates = (): string[] => {
    if (mode === "month") {
      return buildMonthGrid42(baseDate.getFullYear(), baseDate.getMonth());
    }
    if (mode === "week") {
      const start = new Date(baseDate);
      start.setDate(baseDate.getDate() - baseDate.getDay());
      return Array.from({ length: 7 }, (_, i) => addDaysYmd(toLocalYmd(start), i));
    }
    return [addDaysYmd(selectedDate, -1), selectedDate, addDaysYmd(selectedDate, 1)];
  };

  const miniCalDates = useMemo(
    () => buildMonthGrid42(miniMonth.year, miniMonth.month),
    [miniMonth.year, miniMonth.month],
  );

  // Merge unique created & referenced items for the right-column compact activity card
  const dailyContextItems = useMemo(() => {
    if (!dayDetail) return [];
    const seen = new Set<string>();
    const combined = [...dayDetail.createdToday, ...dayDetail.dateReferences];
    return combined.filter((item) => {
      if (seen.has(item.id)) return false;
      seen.add(item.id);
      return true;
    });
  }, [dayDetail]);

  const knownObjectsForDaily = useMemo(
    () => [
      ...(dayDetail?.dailyNote?.outgoingLinks ?? []),
      ...bootstrap.pinnedObjects,
      ...bootstrap.recentObjects,
    ],
    [dayDetail?.dailyNote?.outgoingLinks, bootstrap.pinnedObjects, bootstrap.recentObjects],
  );

  const handleDailySaved = useCallback(
    (updated: ObjectDetail) => {
      const targetDate = updated.object.dailyDate ?? selectedDateRef.current;
      setDayDetail((prev) =>
        prev &&
        (prev.dailyNote?.object.id === updated.object.id || prev.date === targetDate)
          ? { ...prev, dailyNote: updated }
          : prev,
      );
      setDailyDraftPreview(null);
      setRangeSummaries((prev) => {
        const next = new Map(prev);
        const existing = next.get(targetDate);
        next.set(targetDate, {
          date: targetDate,
          dailyNoteId: updated.object.id,
          hasDailyContent: updated.object.wordCount > 0,
          createdCount: existing?.createdCount ?? 0,
          referenceCount: existing?.referenceCount ?? 0,
          openTaskCount: existing?.openTaskCount ?? 0,
        });
        return next;
      });
      onDailyDetailLoaded(updated);
    },
    [onDailyDetailLoaded],
  );

  const dailyTemplates = useMemo(
    () =>
      dailyType
        ? (bootstrap.templates || []).filter((tpl) => tpl.typeId === dailyType.id)
        : [],
    [bootstrap.templates, dailyType],
  );
  const recommendedDailyTplId = useMemo(() => {
    if (!dailyType) return null;
    const cfg = resolveObjectTypeUiConfig(dailyType);
    const wdKey = String(baseDate.getDay());
    const wkTid = cfg.weekdayTemplateIds?.[wdKey];
    if (wkTid && dailyTemplates.some((x) => x.id === wkTid)) return wkTid;
    if (
      dailyType.defaultTemplateId &&
      dailyTemplates.some((x) => x.id === dailyType.defaultTemplateId)
    ) {
      return dailyType.defaultTemplateId;
    }
    return null;
  }, [dailyType, dailyTemplates, baseDate]);

  const activeDailyBlocks =
    dayDetail?.dailyNote?.blocks ?? dailyDraftPreview?.detail.blocks ?? [];
  const isDailyEmpty =
    activeDailyBlocks.length === 0 ||
    (activeDailyBlocks.length === 1 &&
      activeDailyBlocks[0].blockType === "paragraph" &&
      activeDailyBlocks[0].content.trim() === "");

  const handleApplyDailyTemplate = async (tpl: ObjectTemplateSummary) => {
    const targetDate = selectedDate;
    try {
      let updated: ObjectDetail;
      if (dayDetail?.dailyNote) {
        await dailyEditorRef.current?.flush();
        updated = await api.applyTemplateToObject({
          objectId: dayDetail.dailyNote.object.id,
          templateId: tpl.id,
          mode: "replace",
        });
      } else {
        updated = await api.createObjectFromTemplate(tpl.id, null, targetDate);
      }
      if (selectedDateRef.current === targetDate) {
        setDayDetail((prev) =>
          prev
            ? { ...prev, dailyNote: updated }
            : { date: targetDate, dailyNote: updated, createdToday: [], dateReferences: [] },
        );
        setDailyDraftPreview(null);
        setDailyRemountKey((k) => k + 1);
        onDailyDetailLoaded(updated);
      }
      setRangeSummaries((prev) => {
        const next = new Map(prev);
        const existing = next.get(targetDate);
        next.set(targetDate, {
          date: targetDate,
          dailyNoteId: updated.object.id,
          hasDailyContent: updated.object.wordCount > 0,
          createdCount: existing?.createdCount ?? 0,
          referenceCount: existing?.referenceCount ?? 0,
          openTaskCount: existing?.openTaskCount ?? 0,
        });
        return next;
      });
      onBootstrapRefresh();
      onToast(t("object.toast.templateApplied", { name: tpl.name }), "success");
    } catch (e) {
      onToast(extractErrorMessage(e, lang), "error");
    }
  };

  return (
    <div style={{ display: "flex", flexDirection: "column", height: "100%", overflow: "hidden" }}>
      {/* Calendar Topbar */}
      <div className="view-topbar">
        <div style={{ display: "flex", alignItems: "center", gap: 9 }}>
          <CalendarIcon size={15} style={{ color: "var(--text-muted)" }} />
          <span style={{ fontWeight: 600, fontSize: 14 }}>{headerLabel}</span>
          <div style={{ display: "flex", alignItems: "center", gap: 2 }}>
            <button className="icon-btn" onClick={() => stepPeriod(-1)} title={t("calendar.prevTooltip")}>
              <ChevronLeft size={15} />
            </button>
            <button
              className={`btn btn-sm ${selectedDate === todayStr ? "btn-subtle" : ""}`}
              style={{ height: 24, padding: "0 9px", fontSize: 12 }}
              onClick={() => setSelectedDate(todayStr)}
            >
              {t("common.today")}
            </button>
            <button className="icon-btn" onClick={() => stepPeriod(1)} title={t("calendar.nextTooltip")}>
              <ChevronRight size={15} />
            </button>
          </div>
        </div>

        <div className="segmented">
          {(
            [
              ["day", t("calendar.mode.day")],
              ["three_days", t("calendar.mode.threeDays")],
              ["week", t("calendar.mode.week")],
              ["month", t("calendar.mode.month")],
            ] as const
          ).map(([id, label]) => (
            <button
              key={id}
              className={`seg-btn ${mode === id ? "active" : ""}`}
              onClick={() => setMode(id)}
            >
              {label}
            </button>
          ))}
        </div>
      </div>

      <div className="view-scroll">
        <div className="calendar-shell">
          {mode === "day" ? (
            /* Capacities Authentic 2-Column Daily Note + Interactive Mini-Calendar Layout */
            <div className="cal-day-layout">
              {/* Left Column: Calm Daily Note Paper Sheet */}
              <div className="daily-paper-sheet">
                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 10, marginBottom: 4 }}>
                  <span
                    className="object-type-chip"
                    style={getTypeBadgeStyle("#D97706")}
                  >
                    <CalendarIcon size={11.5} />
                    <span>{t("calendar.dailyNoteBadge")}</span>
                  </span>
                  {dayDetail?.dailyNote && (
                    <button
                      className="btn btn-sm btn-ghost"
                      style={{ height: 24, fontSize: 12 }}
                      onClick={() => onOpenObject(dayDetail.dailyNote!.object.id)}
                    >
                      <ExternalLink size={12.5} /> {t("calendar.openFullPage")}
                    </button>
                  )}
                </div>

                <h1
                  style={{
                    margin: "6px 0 14px",
                    fontSize: 28,
                    fontWeight: 700,
                    letterSpacing: "-0.025em",
                    fontFamily: "var(--font-display)",
                    lineHeight: 1.25,
                  }}
                >
                  {dayDetail?.dailyNote
                    ? dayDetail.dailyNote.object.title
                    : formatPaddedDailyHeading(baseDate, lang)}
                </h1>

                {/* Capacities Clean Underline Sub-Tabs */}
                <div className="cap-tab-bar" style={{ padding: 0, marginBottom: 18 }}>
                  <button
                    className={`cap-tab ${daySubTab === "daily_note" ? "active" : ""}`}
                    onClick={() => setDaySubTab("daily_note")}
                  >
                    {t("calendar.tab.dailyNote")}
                  </button>
                  <button
                    className={`cap-tab ${daySubTab === "date_references" ? "active" : ""}`}
                    onClick={() => setDaySubTab("date_references")}
                  >
                    <Link2 size={12.5} /> {t("calendar.tab.dateReferences", { count: dayDetail?.dateReferences.length ?? 0 })}
                  </button>
                  <button
                    className={`cap-tab ${daySubTab === "created_today" ? "active" : ""}`}
                    onClick={() => setDaySubTab("created_today")}
                  >
                    <FilePlus2 size={12.5} /> {t("calendar.tab.createdToday", { count: dayDetail?.createdToday.length ?? 0 })}
                  </button>
                </div>

                {loadingDay ? (
                  <div className="empty-state">{t("common.loading")}</div>
                ) : daySubTab === "daily_note" ? (
                  <>
                    {(() => {
                      const persistedDaily = dayDetail?.dailyNote ?? null;
                      const isDailyDraft = !persistedDaily;
                      const editorObjectId = persistedDaily
                        ? persistedDaily.object.id
                        : `draft:daily:${selectedDate}`;
                      const editorBlocks = persistedDaily
                        ? persistedDaily.blocks
                        : dailyDraftPreview?.detail.blocks ?? [
                            {
                              id: `draft_blk_${selectedDate}`,
                              objectId: editorObjectId,
                              position: 0,
                              blockType: "paragraph" as const,
                              content: "",
                              props: {},
                              createdAt: "",
                              updatedAt: "",
                            },
                          ];
                      const editorAssetRefs = persistedDaily
                        ? persistedDaily.assetRefs
                        : dailyDraftPreview?.detail.assetRefs;
                      const draftTplId = isDailyDraft
                        ? dailyDraftPreview?.sourceTemplateId ?? null
                        : null;
                      return (
                        <BlockEditor
                          key={`${selectedDate}:${dailyRemountKey}`}
                          ref={dailyEditorRef}
                          objectId={editorObjectId}
                          spaceId={bootstrap.activeSpace.id}
                          isDraft={isDailyDraft}
                          assetOwnerKind={draftTplId ? "template" : "object"}
                          assetOwnerId={draftTplId ?? editorObjectId}
                          currentTypeId={dailyType?.id}
                          initialBlocks={editorBlocks}
                          assetRefs={editorAssetRefs}
                          revision={persistedDaily?.object.revision}
                          objectTypes={bootstrap.objectTypes}
                          templates={bootstrap.templates}
                          tags={bootstrap.tags}
                          editorPrefs={editorPrefs}
                          knownObjects={knownObjectsForDaily}
                          onBootstrapRefresh={onBootstrapRefresh}
                          onOpenAddWeblink={onOpenAddWeblink}
                          onEnsurePersisted={ensureDailyNotePersisted}
                          onSaved={handleDailySaved}
                          onOpenObject={onOpenObject}
                          onToast={onToast}
                        />
                      );
                    })()}

                    {isDailyEmpty && dailyTemplates.length > 0 && (
                      <div className="template-starter-bar">
                        <span className="template-starter-label">
                          <Sparkles size={12.5} />
                          <span>{t("template.starter.label")}</span>
                        </span>
                        {dailyTemplates.map((tpl) => {
                          const isRec = recommendedDailyTplId === tpl.id;
                          const col = tpl.coverColor || dailyType?.color || "#D97706";
                          return (
                            <button
                              key={tpl.id}
                              type="button"
                              className={`template-starter-chip ${isRec ? "recommended" : ""}`}
                              onClick={() => void handleApplyDailyTemplate(tpl)}
                            >
                              <StudioIcon name={tpl.icon || "calendar"} size={12.5} color={col} />
                              <span>{tpl.name}</span>
                              {isRec && (
                                <span
                                  style={{
                                    fontSize: 10,
                                    fontWeight: 600,
                                    color: "var(--accent)",
                                  }}
                                >
                                  ★
                                </span>
                              )}
                            </button>
                          );
                        })}
                        {dailyType && onOpenTypeSettings && (
                          <button
                            type="button"
                            className="btn btn-sm btn-ghost"
                            style={{ height: 25, fontSize: 11.5 }}
                            onClick={() => onOpenTypeSettings(dailyType.id)}
                          >
                            <Settings2 size={12} /> {t("template.starter.manage")}
                          </button>
                        )}
                      </div>
                    )}
                  </>
                ) : daySubTab === "date_references" ? (
                  dayDetail && dayDetail.dateReferences.length > 0 ? (
                    <div className="data-list">
                      {dayDetail.dateReferences.map((o) => (
                        <div
                          key={o.id}
                          className="data-list-row"
                          onClick={(e) =>
                            onOpenObject(o.id, { newTab: e.ctrlKey || e.metaKey, sidePanel: e.shiftKey })
                          }
                        >
                          {o.coverMediaId ? (
                            <MediaImage mediaId={o.coverMediaId} alt="" className="list-row-thumb" />
                          ) : (
                            <span
                              className="type-icon-pill"
                              style={getTypeBadgeStyle(o.typeColor)}
                            >
                              <StudioIcon name={o.typeIcon} size={12.5} color={o.typeColor} />
                            </span>
                          )}
                          <div style={{ flex: 1, minWidth: 0 }}>
                            <div style={{ fontWeight: 600 }}>{o.title}</div>
                            <div style={{ fontSize: 12, color: "var(--text-muted)", overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                              {o.subtitle || o.excerpt}
                            </div>
                          </div>
                          <span className="badge-pill" style={getTypeBadgeStyle(o.typeColor)}>
                            {typeName(o.typeName, o.typeSlug)}
                          </span>
                        </div>
                      ))}
                    </div>
                  ) : (
                    <div className="empty-state">{t("calendar.emptyDateRefs")}</div>
                  )
                ) : dayDetail && dayDetail.createdToday.length > 0 ? (
                  <div className="data-list">
                    {dayDetail.createdToday.map((o) => (
                      <div
                        key={o.id}
                        className="data-list-row"
                        onClick={(e) =>
                          onOpenObject(o.id, { newTab: e.ctrlKey || e.metaKey, sidePanel: e.shiftKey })
                        }
                      >
                        {o.coverMediaId ? (
                          <MediaImage mediaId={o.coverMediaId} alt="" className="list-row-thumb" />
                        ) : (
                          <span
                            className="type-icon-pill"
                            style={getTypeBadgeStyle(o.typeColor)}
                          >
                            <StudioIcon name={o.typeIcon} size={12.5} color={o.typeColor} />
                          </span>
                        )}
                        <div style={{ flex: 1, minWidth: 0 }}>
                          <div style={{ fontWeight: 600 }}>{o.title}</div>
                          <div style={{ fontSize: 12, color: "var(--text-muted)", overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                            {o.subtitle || o.excerpt}
                          </div>
                        </div>
                        <span className="badge-pill" style={getTypeBadgeStyle(o.typeColor)}>
                          {typeName(o.typeName, o.typeSlug)}
                        </span>
                      </div>
                    ))}
                  </div>
                ) : (
                  <div className="empty-state">{t("calendar.emptyCreatedToday")}</div>
                )}
              </div>

              {/* Right Column: Sticky Interactive Monthly Mini-Calendar & Daily Activity */}
              <aside className="mini-cal-card">
                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", marginBottom: 10 }}>
                  <span style={{ fontWeight: 600, fontSize: 13.5, color: "var(--text-primary)" }}>
                    {formatMonthYear(miniMonth.year, miniMonth.month, lang)}
                  </span>
                  <div style={{ display: "flex", alignItems: "center", gap: 2 }}>
                    <button className="icon-btn" style={{ width: 24, height: 24 }} onClick={() => stepMiniMonth(-1)} title={t("calendar.prevMonthTooltip")}>
                      <ChevronLeft size={14} />
                    </button>
                    <button
                      className="btn btn-sm btn-ghost"
                      style={{ height: 22, padding: "0 6px", fontSize: 11 }}
                      onClick={() => {
                        setSelectedDate(todayStr);
                        const tDate = parseYmd(todayStr);
                        setMiniMonth({ year: tDate.getFullYear(), month: tDate.getMonth() });
                      }}
                    >
                      {t("common.today")}
                    </button>
                    <button className="icon-btn" style={{ width: 24, height: 24 }} onClick={() => stepMiniMonth(1)} title={t("calendar.nextMonthTooltip")}>
                      <ChevronRight size={14} />
                    </button>
                  </div>
                </div>

                {/* Weekday Headers */}
                <div className="mini-cal-grid" style={{ marginBottom: 4 }}>
                  {weekdays.map((wd) => (
                    <div
                      key={wd}
                      style={{
                        fontSize: 10.5,
                        fontWeight: 600,
                        color: "var(--text-muted)",
                        padding: "3px 0",
                      }}
                    >
                      {wd}
                    </div>
                  ))}
                </div>

                {/* 42-Day Interactive Grid */}
                <div className="mini-cal-grid">
                  {miniCalDates.map((dStr) => {
                    const dObj = parseYmd(dStr);
                    const sum = rangeSummaries.get(dStr);
                    const isSel = dStr === selectedDate;
                    const isToday = dStr === todayStr;
                    const isOtherMonth = dObj.getMonth() !== miniMonth.month;
                    const hasActivity = Boolean(
                      sum?.hasDailyContent || (sum?.createdCount ?? 0) > 0 || (sum?.referenceCount ?? 0) > 0,
                    );
                    return (
                      <button
                        key={dStr}
                        type="button"
                        className={`mini-cal-day ${isOtherMonth ? "other-month" : ""} ${
                          isSel ? "selected" : isToday ? "today" : ""
                        }`}
                        onClick={() => setSelectedDate(dStr)}
                        title={
                          [
                            dStr,
                            sum?.hasDailyContent ? t("calendar.miniCalHasDaily") : null,
                            (sum?.createdCount ?? 0) > 0 ? t("calendar.miniCalCreatedCount", { count: sum!.createdCount }) : null,
                            (sum?.referenceCount ?? 0) > 0 ? t("calendar.miniCalRefCount", { count: sum!.referenceCount }) : null,
                          ]
                            .filter(Boolean)
                            .join(" · ")
                        }
                      >
                        <span>{dObj.getDate()}</span>
                        {hasActivity && <span className="mini-cal-dot" />}
                      </button>
                    );
                  })}
                </div>

                {/* Daily Activity Summary beneath Mini-Calendar */}
                <div style={{ marginTop: 14, paddingTop: 12, borderTop: "1px solid var(--border-subtle)" }}>
                  <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", marginBottom: 8 }}>
                    <span style={{ fontSize: 11.5, fontWeight: 600, color: "var(--text-muted)" }}>
                      {t("calendar.activityHeading")}
                    </span>
                    <span style={{ fontSize: 11, color: "var(--text-muted)" }}>
                      {dailyContextItems.length}
                    </span>
                  </div>
                  {dailyContextItems.length === 0 ? (
                    <div style={{ fontSize: 12, color: "var(--text-muted)", lineHeight: 1.5 }}>
                      {t("calendar.activityEmpty")}
                    </div>
                  ) : (
                    <div style={{ display: "flex", flexDirection: "column", gap: 2 }}>
                      {dailyContextItems.slice(0, 6).map((item) => (
                        <button
                          key={item.id}
                          type="button"
                          className="nav-item"
                          style={{ height: 27, padding: "0 6px", fontSize: 12.5 }}
                          onClick={(e) =>
                            onOpenObject(item.id, {
                              newTab: e.ctrlKey || e.metaKey,
                              sidePanel: e.shiftKey,
                            })
                          }
                        >
                          <StudioIcon name={item.icon || item.typeIcon} size={12.5} color={item.typeColor} />
                          <span className="nav-item-label">{item.title}</span>
                        </button>
                      ))}
                    </div>
                  )}
                </div>
              </aside>
            </div>
          ) : (
            <>
              {mode !== "three_days" && (
                <div className="calendar-grid-month" style={{ marginBottom: 4 }}>
                  {weekdays.map((wd) => (
                    <div key={wd} className="cal-weekday-hdr">
                      {wd}
                    </div>
                  ))}
                </div>
              )}
              <div
                className="calendar-grid-month"
                style={mode === "three_days" ? { gridTemplateColumns: "repeat(3, 1fr)" } : undefined}
              >
                {buildGridDates().map((dStr) => {
                  const dObj = parseYmd(dStr);
                  const sum = rangeSummaries.get(dStr);
                  const isToday = dStr === todayStr;
                  const otherMonth = mode === "month" && dObj.getMonth() !== baseDate.getMonth();
                  return (
                    <div
                      key={dStr}
                      className={`cal-day-cell ${isToday ? "today" : ""} ${otherMonth ? "other-month" : ""}`}
                      style={mode !== "month" ? { minHeight: 220 } : undefined}
                      onClick={() => {
                        setSelectedDate(dStr);
                        setMode("day");
                      }}
                    >
                      <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between" }}>
                        <span
                          style={{
                            fontWeight: isToday ? 700 : 550,
                            fontSize: 13,
                            color: "var(--text-primary)",
                          }}
                        >
                          {mode === "three_days"
                            ? formatThreeDayDate(dObj, lang)
                            : dObj.getDate()}
                        </span>
                        {sum?.hasDailyContent && (
                          <span
                            style={{
                              width: 6,
                              height: 6,
                              borderRadius: "50%",
                              background: "var(--success)",
                            }}
                            title={t("calendar.cellHasDaily")}
                          />
                        )}
                      </div>

                      {sum && (
                        <div style={{ display: "flex", flexDirection: "column", gap: 4, marginTop: 4 }}>
                          {sum.hasDailyContent && (
                            <span
                              className="badge-pill"
                              style={{ ...getTypeBadgeStyle("#D97706"), width: "fit-content" }}
                            >
                              {t("calendar.dailyNoteBadge")}
                            </span>
                          )}
                          {sum.createdCount > 0 && (
                            <span
                              className="badge-pill"
                              style={{ background: "var(--bg-el-subtle)", color: "var(--text-secondary)", width: "fit-content" }}
                            >
                              {t("calendar.cellCreated", { count: sum.createdCount })}
                            </span>
                          )}
                          {sum.referenceCount > 0 && (
                            <span
                              className="badge-pill"
                              style={{ background: "var(--accent-soft)", color: "var(--accent)", width: "fit-content" }}
                            >
                              <Link2 size={10} /> {t("calendar.cellRef", { count: sum.referenceCount })}
                            </span>
                          )}
                          {sum.openTaskCount > 0 && (
                            <span
                              className="badge-pill"
                              style={{ background: "var(--success-soft)", color: "var(--success)", width: "fit-content" }}
                            >
                              <CheckSquare size={10} /> {t("calendar.cellOpen", { count: sum.openTaskCount })}
                            </span>
                          )}
                        </div>
                      )}
                    </div>
                  );
                })}
              </div>
            </>
          )}
        </div>
      </div>
    </div>
  );
};
