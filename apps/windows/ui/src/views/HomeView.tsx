import React, {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import {
  ArrowRight,
  CalendarDays,
  Check,
  CheckCircle2,
  CheckSquare,
  ChevronDown,
  ChevronRight,
  ChevronUp,
  Compass,
  Flame,
  History,
  Layers,
  LayoutGrid,
  Link2,
  List as ListIcon,
  Lock,
  Palette,
  PenLine,
  Pin,
  Plus,
  Sparkles,
} from "lucide-react";
import { api, extractErrorMessage } from "../api/client";
import { formatFullDate, isUntitledTitle, useI18n } from "../i18n";
import type {
  AggregatedTask,
  AppRoute,
  ObjectSummary,
  ObjectType,
  SpaceBootstrap,
  SpaceDashboard,
} from "../types/models";
import { StudioIcon } from "../components/Icon";
import { formatShortDate, getLocalTodayYmd, parseYmd } from "../utils/dates";
import {
  HOME_TYPES_COLLAPSED_ROWS,
  buildFallbackTypeActivities,
  buildHeatmapGrid,
  computeHomeTypesRowLimit,
  computePeriodActiveDayCounts,
  computeTypeDistribution,
  computeTypeGridColumnCount,
  getHeatmapClickSubTab,
  getTimeOfDayGreetingKey,
  parseGridTrackCount,
  sortObjectTypesForHome,
  type HeatmapCell,
  type HeatmapPeriod,
} from "../utils/homeMetrics";
import {
  getTagBadgeStyle,
  getTypeBadgeStyle,
  resolveColorKey,
} from "../utils/palette";
import {
  HEATMAP_COLOR_OPTIONS,
  type HeatmapColorId,
  type HeatmapMode,
  type HeatmapRangeMode,
  type HomePreferences,
  type HomeRecentTab,
} from "../utils/preferences";

interface HomeViewProps {
  bootstrap: SpaceBootstrap;
  homePrefs: HomePreferences;
  onChangeHomePrefs: (patch: Partial<HomePreferences>) => void;
  onNavigate: (route: AppRoute, opts?: { newTab?: boolean }) => void;
  onOpenObject: (objectId: string, opts?: { newTab?: boolean; sidePanel?: boolean }) => void;
  onJumpToday: () => void;
  onQuickCreate: () => void;
  onQuickCreateType: (ot: ObjectType) => void;
  onOpenTypeStudio: () => void;
  onBootstrapRefresh: () => void;
  onToast: (msg: string, kind?: "info" | "success" | "error") => void;
}

interface HoveredTooltipState {
  date: string;
  dateLabel: string;
  breakdown: string;
  anchorX: number;
  anchorY: number;
  bodyWidth: number;
}

interface PreparedHeatmapCell {
  cell: HeatmapCell;
  colIdx: number;
  rowIdx: number;
  dateLabel: string;
  breakdown: string;
  ariaLabel: string;
}

interface ActivityHeatmapSectionProps {
  spaceId: string;
  activityDays: SpaceDashboard["activityDays"] | undefined;
  availableYears: SpaceDashboard["availableYears"] | undefined;
  todayYmd: string;
  heatmapMode: HeatmapMode;
  heatmapRangeMode: HeatmapRangeMode;
  heatmapColor: HeatmapColorId;
  onChangeHomePrefs: (patch: Partial<HomePreferences>) => void;
  onNavigate: (route: AppRoute, opts?: { newTab?: boolean }) => void;
}

const ActivityHeatmapSection: React.FC<ActivityHeatmapSectionProps> = React.memo(
  ({
    spaceId,
    activityDays,
    availableYears,
    todayYmd,
    heatmapMode,
    heatmapRangeMode,
    heatmapColor,
    onChangeHomePrefs,
    onNavigate,
  }) => {
    const { lang, locale, t, colorLabel, weekdays } = useI18n();
    const [colorPickerOpen, setColorPickerOpen] = useState(false);
    const [periodMenuOpen, setPeriodMenuOpen] = useState(false);
    const [viewedPastYear, setViewedPastYear] = useState<number | null>(null);
    const [hoveredTooltip, setHoveredTooltip] = useState<HoveredTooltipState | null>(null);
    const colorPickerRef = useRef<HTMLDivElement | null>(null);
    const periodMenuRef = useRef<HTMLDivElement | null>(null);
    const heatmapBodyRef = useRef<HTMLDivElement | null>(null);
    const tooltipRef = useRef<HTMLDivElement | null>(null);

    const currentYear = useMemo(() => parseYmd(todayYmd).getFullYear(), [todayYmd]);

    useEffect(() => {
      setViewedPastYear(null);
      setPeriodMenuOpen(false);
      setHoveredTooltip(null);
    }, [spaceId]);

    useLayoutEffect(() => {
      const tipEl = tooltipRef.current;
      if (!tipEl || !hoveredTooltip) return;
      const tipW = tipEl.offsetWidth;
      const maxLeft = Math.max(0, hoveredTooltip.bodyWidth - tipW);
      const clampedLeft = Math.max(0, Math.min(maxLeft, hoveredTooltip.anchorX - tipW / 2));
      const arrowMargin = Math.min(14, tipW / 2);
      const arrowX = Math.max(
        arrowMargin,
        Math.min(tipW - arrowMargin, hoveredTooltip.anchorX - clampedLeft),
      );
      tipEl.style.left = `${clampedLeft}px`;
      tipEl.style.setProperty("--hm-tip-arrow-x", `${arrowX}px`);
    }, [hoveredTooltip]);

    useEffect(() => {
      if (!colorPickerOpen && !periodMenuOpen) return;
      const onPointerDown = (e: MouseEvent) => {
        const target = e.target as Node;
        if (colorPickerOpen && colorPickerRef.current && !colorPickerRef.current.contains(target)) {
          setColorPickerOpen(false);
        }
        if (periodMenuOpen && periodMenuRef.current && !periodMenuRef.current.contains(target)) {
          setPeriodMenuOpen(false);
        }
      };
      const onKeyDown = (e: KeyboardEvent) => {
        if (e.key === "Escape") {
          setColorPickerOpen(false);
          setPeriodMenuOpen(false);
        }
      };
      window.addEventListener("mousedown", onPointerDown);
      window.addEventListener("keydown", onKeyDown);
      return () => {
        window.removeEventListener("mousedown", onPointerDown);
        window.removeEventListener("keydown", onKeyDown);
      };
    }, [colorPickerOpen, periodMenuOpen]);

    const periodCounts = useMemo(
      () => computePeriodActiveDayCounts(activityDays ?? [], availableYears, todayYmd, heatmapMode),
      [activityDays, availableYears, todayYmd, heatmapMode],
    );

    const activePeriod: HeatmapPeriod =
      viewedPastYear !== null && periodCounts.years.includes(viewedPastYear)
        ? viewedPastYear
        : heatmapRangeMode === "year"
          ? currentYear
          : "rolling";

    const handleSelectPeriod = (next: HeatmapPeriod) => {
      setHoveredTooltip(null);
      setPeriodMenuOpen(false);
      if (next === "rolling") {
        setViewedPastYear(null);
        if (heatmapRangeMode !== "rolling") {
          onChangeHomePrefs({ heatmapRangeMode: "rolling" });
        }
        return;
      }
      if (next === currentYear) {
        setViewedPastYear(null);
        if (heatmapRangeMode !== "year") {
          onChangeHomePrefs({ heatmapRangeMode: "year" });
        }
        return;
      }
      setViewedPastYear(next);
    };

    const heatmap = useMemo(
      () => buildHeatmapGrid(activityDays ?? [], todayYmd, heatmapMode, lang, activePeriod),
      [activityDays, todayYmd, heatmapMode, lang, activePeriod],
    );

    // Precompute formatted dates and breakdown labels once per data/language/period change instead of 371× per hover!
    const preparedCells = useMemo<PreparedHeatmapCell[]>(() => {
      const out: PreparedHeatmapCell[] = [];
      for (let colIdx = 0; colIdx < heatmap.weeks.length; colIdx++) {
        const week = heatmap.weeks[colIdx];
        for (let rowIdx = 0; rowIdx < week.length; rowIdx++) {
          const cell = week[rowIdx];
          if (cell.isOutside || cell.isFuture) {
            out.push({ cell, colIdx, rowIdx, dateLabel: "", breakdown: "", ariaLabel: "" });
            continue;
          }
          const dateLabel = formatFullDate(parseYmd(cell.date), lang);
          const parts: string[] = [];
          if (cell.createdCount > 0) {
            parts.push(t("home.heatmap.tipCreated", { count: cell.createdCount }));
          }
          if (cell.updatedCount > 0) {
            parts.push(t("home.heatmap.tipUpdated", { count: cell.updatedCount }));
          }
          if (cell.dailyHasContent) {
            parts.push(t("home.heatmap.tipDaily"));
          } else if (cell.hasDailyNote && parts.length === 0) {
            parts.push(t("home.heatmap.tipDailyEmpty"));
          }
          const breakdown = parts.length === 0 ? t("home.heatmap.tipNone") : parts.join(" · ");
          out.push({
            cell,
            colIdx,
            rowIdx,
            dateLabel,
            breakdown,
            ariaLabel: `${dateLabel}: ${breakdown}`,
          });
        }
      }
      return out;
    }, [heatmap, lang, t]);

    const handleCellEnter = (item: PreparedHeatmapCell, targetEl: HTMLElement) => {
      const bodyEl = heatmapBodyRef.current;
      if (!bodyEl) return;
      const bodyRect = bodyEl.getBoundingClientRect();
      const cellRect = targetEl.getBoundingClientRect();
      // Center coordinates remain invariant while transform: scale() animates
      const anchorX = (cellRect.left + cellRect.right) / 2 - bodyRect.left;
      const centerY = (cellRect.top + cellRect.bottom) / 2 - bodyRect.top;
      const unscaledTop = centerY - targetEl.offsetHeight / 2;
      setHoveredTooltip({
        date: item.cell.date,
        dateLabel: item.dateLabel,
        breakdown: item.breakdown,
        anchorX,
        anchorY: unscaledTop - 12,
        bodyWidth: bodyRect.width,
      });
    };

    const handleCellLeave = (date: string) => {
      setHoveredTooltip((cur) => (cur?.date === date ? null : cur));
    };

    const handleCellClick = (cell: HeatmapCell, e: React.MouseEvent) => {
      const subTab = getHeatmapClickSubTab(cell, heatmapMode);
      onNavigate({ kind: "calendar", date: cell.date, view: "day", subTab }, clickNavOpts(e));
    };

    const activeHeatmapColorOpt =
      HEATMAP_COLOR_OPTIONS.find((c) => c.id === heatmapColor) ?? HEATMAP_COLOR_OPTIONS[0];

    const periodButtonLabel =
      activePeriod === "rolling"
        ? t("home.heatmap.periodRolling")
        : t("home.heatmap.periodYear", { year: activePeriod });

    const remainingSuffix =
      heatmap.remainingDaysInYear !== null && heatmap.remainingDaysInYear > 0
        ? t("home.heatmap.remainingDaysSuffix", {
            days: heatmap.remainingDaysInYear.toLocaleString(locale),
          })
        : "";

    const heatmapSummaryText =
      activePeriod === "rolling"
        ? heatmapMode === "created"
          ? t("home.heatmap.summaryCreated", {
              days: heatmap.activeDayCount.toLocaleString(locale),
              total: heatmap.totalValue.toLocaleString(locale),
            })
          : heatmapMode === "updated"
            ? t("home.heatmap.summaryUpdated", {
                days: heatmap.activeDayCount.toLocaleString(locale),
                total: heatmap.totalValue.toLocaleString(locale),
              })
            : t("home.heatmap.summaryAll", {
                days: heatmap.activeDayCount.toLocaleString(locale),
              })
        : (heatmapMode === "created"
            ? t("home.heatmap.summaryYearCreated", {
                year: activePeriod,
                days: heatmap.activeDayCount.toLocaleString(locale),
                total: heatmap.totalValue.toLocaleString(locale),
              })
            : heatmapMode === "updated"
              ? t("home.heatmap.summaryYearUpdated", {
                  year: activePeriod,
                  days: heatmap.activeDayCount.toLocaleString(locale),
                  total: heatmap.totalValue.toLocaleString(locale),
                })
              : t("home.heatmap.summaryYearAll", {
                  year: activePeriod,
                  days: heatmap.activeDayCount.toLocaleString(locale),
                })) + remainingSuffix;

    const colStyle = useMemo(
      () => ({ "--hm-cols": String(heatmap.weekCount) }) as React.CSSProperties,
      [heatmap.weekCount],
    );

    return (
      <section className="home-heatmap-card" aria-label={t("home.heatmap.title")}>
        <div className="home-heatmap-header">
          <div className="home-heatmap-title-group">
            <div className="home-heatmap-title-row">
              <Sparkles size={15} className="home-heatmap-title-icon" />
              <h2>{t("home.heatmap.title")}</h2>
            </div>
            <p className="home-heatmap-summary">{heatmapSummaryText}</p>
          </div>

          <div className="home-heatmap-controls">
            <div className="home-hm-period-wrap" ref={periodMenuRef}>
              <button
                type="button"
                className={`btn btn-sm home-hm-period-btn ${periodMenuOpen ? "active" : ""}`}
                onClick={() => {
                  setColorPickerOpen(false);
                  setPeriodMenuOpen((v) => !v);
                }}
                title={t("home.heatmap.periodPickerTooltip")}
                aria-expanded={periodMenuOpen}
                aria-haspopup="listbox"
              >
                <CalendarDays size={13} className="home-hm-period-icon" />
                <span>{periodButtonLabel}</span>
                <ChevronDown size={12} className="home-hm-period-chevron" />
              </button>

              {periodMenuOpen && (
                <div
                  className="home-hm-period-popover"
                  role="listbox"
                  aria-label={t("home.heatmap.periodPickerTitle")}
                >
                  <div className="home-hm-color-pop-title">
                    {t("home.heatmap.periodPickerTitle")}
                  </div>
                  <button
                    type="button"
                    role="option"
                    aria-selected={activePeriod === "rolling"}
                    className={`home-hm-period-item ${activePeriod === "rolling" ? "selected" : ""}`}
                    onClick={() => handleSelectPeriod("rolling")}
                  >
                    <span className="home-hm-period-item-main">
                      <span className="home-hm-period-check">
                        {activePeriod === "rolling" && <Check size={12} strokeWidth={2.5} />}
                      </span>
                      <span>{t("home.heatmap.periodRolling")}</span>
                    </span>
                    <span className="home-hm-period-days">
                      {t("home.heatmap.periodActiveDays", {
                        days: periodCounts.rolling.toLocaleString(locale),
                      })}
                    </span>
                  </button>

                  <div className="home-hm-period-divider" role="separator" />

                  <div className="home-hm-period-years">
                    {periodCounts.years.map((year) => {
                      const selected = activePeriod === year;
                      const yearDays = periodCounts.byYear.get(year) ?? 0;
                      const isCurrent = year === currentYear;
                      return (
                        <button
                          key={year}
                          type="button"
                          role="option"
                          aria-selected={selected}
                          className={`home-hm-period-item ${selected ? "selected" : ""}`}
                          onClick={() => handleSelectPeriod(year)}
                        >
                          <span className="home-hm-period-item-main">
                            <span className="home-hm-period-check">
                              {selected && <Check size={12} strokeWidth={2.5} />}
                            </span>
                            <span>{t("home.heatmap.periodYear", { year })}</span>
                            {isCurrent && (
                              <span className="home-hm-period-current-tag">
                                {t("home.heatmap.periodCurrentBadge")}
                              </span>
                            )}
                          </span>
                          <span className="home-hm-period-days">
                            {t("home.heatmap.periodActiveDays", {
                              days: yearDays.toLocaleString(locale),
                            })}
                          </span>
                        </button>
                      );
                    })}
                  </div>
                </div>
              )}
            </div>

            <div className="segmented home-heatmap-mode-seg" role="tablist">
              {(
                [
                  { id: "all", label: t("home.heatmap.modeAll") },
                  { id: "created", label: t("home.heatmap.modeCreated") },
                  { id: "updated", label: t("home.heatmap.modeUpdated") },
                ] as const
              ).map((m) => (
                <button
                  key={m.id}
                  type="button"
                  role="tab"
                  aria-selected={heatmapMode === m.id}
                  className={`seg-btn ${heatmapMode === m.id ? "active" : ""}`}
                  onClick={() => onChangeHomePrefs({ heatmapMode: m.id })}
                >
                  {m.label}
                </button>
              ))}
            </div>

            <div className="home-hm-color-wrap" ref={colorPickerRef}>
              <button
                type="button"
                className={`btn btn-sm home-hm-color-btn ${colorPickerOpen ? "active" : ""}`}
                onClick={() => {
                  setPeriodMenuOpen(false);
                  setColorPickerOpen((v) => !v);
                }}
                title={t("home.heatmap.colorPickerTooltip")}
                aria-expanded={colorPickerOpen}
              >
                <span className="home-hm-color-dot" style={{ background: "var(--hm-accent)" }} />
                <Palette size={13} />
              </button>

              {colorPickerOpen && (
                <div
                  className="home-hm-color-popover"
                  role="dialog"
                  aria-label={t("home.heatmap.colorPickerTitle")}
                >
                  <div className="home-hm-color-pop-title">
                    {t("home.heatmap.colorPickerTitle")}
                  </div>
                  <div className="home-hm-color-grid">
                    {HEATMAP_COLOR_OPTIONS.map((opt) => {
                      const selected = opt.id === heatmapColor;
                      const label = colorLabel(opt.colorKey, opt.id);
                      return (
                        <button
                          key={opt.id}
                          type="button"
                          className={`home-hm-swatch-btn ${selected ? "selected" : ""}`}
                          onClick={() => {
                            onChangeHomePrefs({ heatmapColor: opt.id });
                            setColorPickerOpen(false);
                          }}
                          title={label}
                        >
                          <span
                            className="home-hm-swatch-circle"
                            style={{ background: opt.hex }}
                          >
                            {selected && <Check size={11} color="#fff" strokeWidth={2.75} />}
                          </span>
                          <span className="home-hm-swatch-label">{label}</span>
                        </button>
                      );
                    })}
                  </div>
                </div>
              )}
            </div>
          </div>
        </div>

        <div
          className="home-heatmap-body"
          ref={heatmapBodyRef}
          onMouseLeave={() => setHoveredTooltip(null)}
        >
          {hoveredTooltip && (
            <div
              ref={tooltipRef}
              className="home-hm-tooltip"
              style={{ top: `${hoveredTooltip.anchorY}px` }}
              role="tooltip"
            >
              <div className="home-hm-tooltip-date">{hoveredTooltip.dateLabel}</div>
              <div className="home-hm-tooltip-detail">{hoveredTooltip.breakdown}</div>
              <div className="home-hm-tooltip-hint">{t("home.heatmap.clickToOpenDay")}</div>
            </div>
          )}

          <div className="home-heatmap-scroll" onScroll={() => setHoveredTooltip(null)}>
            <div className="home-heatmap-matrix-wrap">
              <div className="home-heatmap-months-row" aria-hidden="true">
                <div className="home-heatmap-weekday-spacer" />
                <div className="home-heatmap-months-track" style={colStyle}>
                  {heatmap.monthLabels.map((m) => (
                    <span
                      key={`${m.colIndex}_${m.label}`}
                      className="home-heatmap-month-label"
                      style={{ gridColumnStart: m.colIndex + 1 }}
                    >
                      {m.label}
                    </span>
                  ))}
                </div>
              </div>

              <div className="home-heatmap-grid-row">
                <div className="home-heatmap-weekdays" aria-hidden="true">
                  <span />
                  <span>{weekdays[1]}</span>
                  <span />
                  <span>{weekdays[3]}</span>
                  <span />
                  <span>{weekdays[5]}</span>
                  <span />
                </div>

                <div
                  className="home-heatmap-grid"
                  style={colStyle}
                  role="grid"
                  aria-label={heatmapSummaryText}
                >
                  {preparedCells.map((item) =>
                    item.cell.isOutside ? (
                      <span
                        key={item.cell.date}
                        className="hm-cell is-outside"
                        aria-hidden="true"
                      />
                    ) : item.cell.isFuture ? (
                      <span
                        key={item.cell.date}
                        className="hm-cell is-future-in-year"
                        aria-hidden="true"
                      />
                    ) : (
                      <button
                        key={item.cell.date}
                        type="button"
                        className={`hm-cell hm-level-${item.cell.level} ${item.cell.isToday ? "is-today" : ""}`}
                        aria-label={item.ariaLabel}
                        onMouseEnter={(e) => handleCellEnter(item, e.currentTarget)}
                        onMouseLeave={() => handleCellLeave(item.cell.date)}
                        onFocus={(e) => handleCellEnter(item, e.currentTarget)}
                        onBlur={() => handleCellLeave(item.cell.date)}
                        onClick={(e) => handleCellClick(item.cell, e)}
                        data-col={item.colIdx}
                      />
                    ),
                  )}
                </div>
              </div>
            </div>
          </div>
        </div>

        <div className="home-heatmap-footer">
          <span className="home-heatmap-hint">
            {t("home.heatmap.footerHint", {
              color: colorLabel(activeHeatmapColorOpt.colorKey, activeHeatmapColorOpt.id),
            })}
          </span>
          <div className="home-heatmap-legend" aria-hidden="true">
            <span>{t("home.heatmap.less")}</span>
            {([0, 1, 2, 3, 4] as const).map((lvl) => (
              <span key={lvl} className={`hm-legend-swatch hm-level-${lvl}`} />
            ))}
            <span>{t("home.heatmap.more")}</span>
            {heatmap.hasFutureCells && (
              <span className="hm-legend-future-wrap">
                <span className="hm-legend-swatch is-future-in-year" />
                <span>{t("home.heatmap.future")}</span>
              </span>
            )}
          </div>
        </div>
      </section>
    );
  },
);

function clickNavOpts(e: React.MouseEvent): { newTab?: boolean } {
  return { newTab: e.ctrlKey || e.metaKey };
}

function clickObjOpts(e: React.MouseEvent): { newTab?: boolean; sidePanel?: boolean } {
  return {
    newTab: e.ctrlKey || e.metaKey,
    sidePanel: e.shiftKey,
  };
}

export const HomeView: React.FC<HomeViewProps> = ({
  bootstrap,
  homePrefs,
  onChangeHomePrefs,
  onNavigate,
  onOpenObject,
  onJumpToday,
  onQuickCreate,
  onQuickCreateType,
  onOpenTypeStudio,
  onBootstrapRefresh,
  onToast,
}) => {
  const { lang, locale, t, typeName, typePlural } = useI18n();
  const [dashboard, setDashboard] = useState<SpaceDashboard | null>(null);
  const [loading, setLoading] = useState(true);
  const [togglingTaskIds, setTogglingTaskIds] = useState<Set<string>>(() => new Set());
  const [typesExpanded, setTypesExpanded] = useState(false);
  const [typeGridCols, setTypeGridCols] = useState(4);
  const loadedSpaceIdRef = useRef<string | null>(null);
  const dashboardSeqRef = useRef(0);
  const typeGridRef = useRef<HTMLDivElement | null>(null);

  const spaceId = bootstrap.activeSpace.id;

  useEffect(() => {
    setTypesExpanded(false);
  }, [spaceId]);

  useLayoutEffect(() => {
    const el = typeGridRef.current;
    if (!el) return;
    const measure = () => {
      const cs = window.getComputedStyle(el);
      const trackCount = parseGridTrackCount(cs.gridTemplateColumns);
      if (trackCount > 0) {
        setTypeGridCols((prev) => (prev === trackCount ? prev : trackCount));
        return;
      }
      const width = el.clientWidth;
      const gap = Number.parseFloat(cs.columnGap || cs.gap || "10") || 10;
      const minCard = width <= 620 ? 150 : 195;
      const fallback = computeTypeGridColumnCount(width, minCard, gap);
      setTypeGridCols((prev) => (prev === fallback ? prev : fallback));
    };
    measure();
    if (typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  const fetchDashboard = useCallback(
    async (silent = false) => {
      const seq = ++dashboardSeqRef.current;
      if (!silent) setLoading(true);
      try {
        const data = await api.getSpaceDashboard(spaceId);
        if (dashboardSeqRef.current !== seq) return;
        setDashboard(data);
        loadedSpaceIdRef.current = spaceId;
      } catch (e) {
        if (dashboardSeqRef.current === seq) {
          onToast(extractErrorMessage(e), "error");
        }
      } finally {
        if (dashboardSeqRef.current === seq) {
          setLoading(false);
        }
      }
    },
    [spaceId, onToast],
  );

  // Load on space change or whenever bootstrap refreshes after mutations
  useEffect(() => {
    const isSameSpace = loadedSpaceIdRef.current === spaceId && dashboard !== null;
    void fetchDashboard(isSameSpace);
  }, [bootstrap, spaceId, fetchDashboard]);

  const todayYmd = dashboard?.today ?? getLocalTodayYmd();
  const todayDate = useMemo(() => parseYmd(todayYmd), [todayYmd]);
  const greetingText = t(getTimeOfDayGreetingKey(new Date().getHours()));

  const typeWeeklyMap = useMemo(() => {
    const m = new Map<string, number>();
    for (const row of dashboard?.typeWeeklyCounts ?? []) {
      m.set(row.typeId, row.createdThisWeek);
    }
    return m;
  }, [dashboard?.typeWeeklyCounts]);

  const typeDist = useMemo(
    () => computeTypeDistribution(bootstrap.objectTypes),
    [bootstrap.objectTypes],
  );

  const effectiveTypeActivities = useMemo(
    () =>
      dashboard?.typeLastActivities ??
      buildFallbackTypeActivities(bootstrap.recentObjects),
    [dashboard?.typeLastActivities, bootstrap.recentObjects],
  );

  const sortedObjectTypes = useMemo(
    () =>
      sortObjectTypesForHome(
        bootstrap.objectTypes,
        homePrefs.typesSortMode,
        effectiveTypeActivities,
      ),
    [bootstrap.objectTypes, homePrefs.typesSortMode, effectiveTypeActivities],
  );

  const maxCollapsedTypes = computeHomeTypesRowLimit(
    typeGridCols,
    HOME_TYPES_COLLAPSED_ROWS,
  );
  const hasHiddenTypes = sortedObjectTypes.length > maxCollapsedTypes;
  const hiddenTypesCount = Math.max(0, sortedObjectTypes.length - maxCollapsedTypes);
  const visibleObjectTypes =
    typesExpanded || !hasHiddenTypes
      ? sortedObjectTypes
      : sortedObjectTypes.slice(0, maxCollapsedTypes);

  const tagsById = useMemo(() => {
    const m = new Map(bootstrap.tags.map((tg) => [tg.id, tg]));
    return m;
  }, [bootstrap.tags]);

  const recentList: ObjectSummary[] = useMemo(() => {
    if (!dashboard) return [];
    if (homePrefs.recentTab === "created") return dashboard.recentCreated;
    if (homePrefs.recentTab === "updated") return dashboard.recentUpdated;
    return dashboard.pinnedObjects;
  }, [dashboard, homePrefs.recentTab]);

  const handleToggleTask = async (task: AggregatedTask) => {
    if (togglingTaskIds.has(task.id)) return;
    setTogglingTaskIds((prev) => new Set(prev).add(task.id));
    // Optimistically remove completed task from preview & decrement counts
    setDashboard((cur) => {
      if (!cur) return cur;
      const wasDueToday = Boolean(task.dueDate && task.dueDate <= cur.today);
      return {
        ...cur,
        openTaskCount: Math.max(0, cur.openTaskCount - 1),
        dueTodayTaskCount: wasDueToday
          ? Math.max(0, cur.dueTodayTaskCount - 1)
          : cur.dueTodayTaskCount,
        openTasks: cur.openTasks.filter((tItem) => tItem.id !== task.id),
      };
    });
    try {
      await api.toggleTask(task.source, task.objectId, task.blockId, true);
      // onBootstrapRefresh triggers the single silent dashboard refresh via bootstrap effect
      onBootstrapRefresh();
    } catch (e) {
      onToast(extractErrorMessage(e), "error");
      void fetchDashboard(true);
    } finally {
      setTogglingTaskIds((prev) => {
        const next = new Set(prev);
        next.delete(task.id);
        return next;
      });
    }
  };

  const totalObjects = dashboard?.totalObjects ?? typeDist.total;
  const currentStreak = dashboard?.currentStreak ?? 0;
  const longestStreak = dashboard?.longestStreak ?? 0;
  const activeToday = dashboard?.activeToday ?? false;
  const activeDaysLastYear = dashboard?.activeDaysLastYear ?? 0;
  const createdThisWeek = dashboard?.createdThisWeek ?? 0;
  const createdThisMonth = dashboard?.createdThisMonth ?? 0;
  const totalWords = dashboard?.totalWords ?? 0;
  const totalLinks = dashboard?.totalLinks ?? 0;
  const openTaskCount = dashboard?.openTaskCount ?? 0;
  const dueTodayTaskCount = dashboard?.dueTodayTaskCount ?? 0;
  const onThisDay = dashboard?.onThisDay ?? [];
  const rediscover = dashboard?.rediscover ?? null;
  const openTasks = dashboard?.openTasks ?? [];

  const handleSelectRecentTab = (tab: HomeRecentTab) => {
    onChangeHomePrefs({ recentTab: tab });
  };

  const visibleRecent = recentList.slice(0, homePrefs.recentViewMode === "grid" ? 8 : 10);

  return (
    <div className="home-view" data-hm-color={homePrefs.heatmapColor}>
      <div className="home-container">
        {/* ==================== HERO HEADER ==================== */}
        <header className="home-hero">
          <div className="home-hero-main">
            <div className="home-hero-eyebrow">
              <span
                className="home-space-pill"
                style={getTypeBadgeStyle(bootstrap.activeSpace.color)}
              >
                <StudioIcon
                  name={bootstrap.activeSpace.icon}
                  size={12}
                  color={bootstrap.activeSpace.color}
                />
                <span>{bootstrap.activeSpace.name}</span>
              </span>
              <span className="home-hero-dot" aria-hidden="true">
                ·
              </span>
              <span className="home-hero-date">{formatFullDate(todayDate, lang)}</span>
            </div>
            <h1 className="home-hero-greeting">{greetingText}</h1>
            <p className="home-hero-sub">
              {totalObjects > 0
                ? t("home.hero.subtitle", {
                    objects: totalObjects.toLocaleString(locale),
                    days: activeDaysLastYear.toLocaleString(locale),
                  })
                : t("home.hero.subtitleEmpty")}
            </p>
          </div>

          <div className="home-hero-actions">
            <button
              type="button"
              className="btn btn-primary home-today-btn"
              onClick={onJumpToday}
            >
              <CalendarDays size={15} />
              <span>
                {dashboard?.todayDailyHasContent
                  ? t("home.action.continueToday")
                  : t("home.action.openToday")}
              </span>
              {dashboard?.todayDailyHasContent && (
                <span className="home-today-dot" aria-hidden="true" />
              )}
            </button>
            <button type="button" className="btn" onClick={onQuickCreate}>
              <Plus size={15} />
              <span>{t("home.action.newObject")}</span>
            </button>
          </div>
        </header>

        {/* ==================== 4 KPI STAT CARDS ==================== */}
        <section className="home-stats-grid" aria-label={t("home.stats.ariaLabel")}>
          {/* 1. Writing Streak */}
          <div className={`home-stat-card home-stat-streak ${activeToday ? "is-lit" : ""}`}>
            <div className="home-stat-top">
              <span className="home-stat-icon home-stat-icon-streak">
                <Flame size={16} />
              </span>
              <span className="home-stat-label">{t("home.stats.streak")}</span>
              {activeToday ? (
                <span className="home-stat-badge is-active">{t("home.stats.todayDone")}</span>
              ) : currentStreak > 0 ? (
                <span className="home-stat-badge is-grace">{t("home.stats.keepAlive")}</span>
              ) : null}
            </div>
            <div className="home-stat-value">
              {currentStreak.toLocaleString(locale)}
              <span className="home-stat-unit">{t("home.stats.daysUnit")}</span>
            </div>
            <div className="home-stat-meta">
              {t("home.stats.streakMeta", {
                longest: longestStreak.toLocaleString(locale),
                yearDays: activeDaysLastYear.toLocaleString(locale),
              })}
            </div>
          </div>

          {/* 2. Total Objects & Velocity */}
          <div className="home-stat-card">
            <div className="home-stat-top">
              <span className="home-stat-icon home-stat-icon-objects">
                <Layers size={16} />
              </span>
              <span className="home-stat-label">{t("home.stats.totalObjects")}</span>
              {createdThisWeek > 0 && (
                <span className="home-stat-badge is-delta">
                  {t("home.stats.weekDelta", { count: createdThisWeek.toLocaleString(locale) })}
                </span>
              )}
            </div>
            <div className="home-stat-value">{totalObjects.toLocaleString(locale)}</div>
            <div className="home-stat-meta">
              {t("home.stats.monthDelta", {
                count: createdThisMonth.toLocaleString(locale),
              })}
            </div>
          </div>

          {/* 3. Words & Links (clickable to Graph) */}
          <button
            type="button"
            className="home-stat-card is-interactive"
            onClick={(e) => onNavigate({ kind: "graph" }, clickNavOpts(e))}
            title={t("home.stats.openGraphHint")}
          >
            <div className="home-stat-top">
              <span className="home-stat-icon home-stat-icon-words">
                <PenLine size={16} />
              </span>
              <span className="home-stat-label">{t("home.stats.writingVolume")}</span>
              <ChevronRight size={13} className="home-stat-arrow" />
            </div>
            <div className="home-stat-value">
              {totalWords.toLocaleString(locale)}
              <span className="home-stat-unit">{t("home.stats.wordsUnit")}</span>
            </div>
            <div className="home-stat-meta">
              <Link2 size={11} style={{ display: "inline", verticalAlign: "-1px", marginRight: 4 }} />
              {t("home.stats.linksMeta", { count: totalLinks.toLocaleString(locale) })}
            </div>
          </button>

          {/* 4. Open Tasks (clickable to Tasks Hub) */}
          <button
            type="button"
            className="home-stat-card is-interactive"
            onClick={(e) => onNavigate({ kind: "tasks" }, clickNavOpts(e))}
            title={t("home.stats.openTasksHint")}
          >
            <div className="home-stat-top">
              <span className="home-stat-icon home-stat-icon-tasks">
                <CheckCircle2 size={16} />
              </span>
              <span className="home-stat-label">{t("home.stats.openTasks")}</span>
              <ChevronRight size={13} className="home-stat-arrow" />
            </div>
            <div className="home-stat-value">{openTaskCount.toLocaleString(locale)}</div>
            <div className={`home-stat-meta ${dueTodayTaskCount > 0 ? "is-urgent" : ""}`}>
              {dueTodayTaskCount > 0
                ? t("home.stats.dueTodayMeta", { count: dueTodayTaskCount.toLocaleString(locale) })
                : t("home.stats.allClear")}
            </div>
          </button>
        </section>

        {/* ==================== ACTIVITY HEATMAP (MEMOIZED HERO) ==================== */}
        <ActivityHeatmapSection
          spaceId={spaceId}
          activityDays={dashboard?.activityDays}
          availableYears={dashboard?.availableYears}
          todayYmd={todayYmd}
          heatmapMode={homePrefs.heatmapMode}
          heatmapRangeMode={homePrefs.heatmapRangeMode}
          heatmapColor={homePrefs.heatmapColor}
          onChangeHomePrefs={onChangeHomePrefs}
          onNavigate={onNavigate}
        />

        {/* ==================== OBJECT TYPES & COMPOSITION BAR ==================== */}
        <section className="home-section">
          <div className="home-section-header">
            <div className="home-section-title-wrap">
              <h2>{t("home.types.title")}</h2>
              <span className="home-section-count">{bootstrap.objectTypes.length}</span>
            </div>
            <div className="home-types-tools">
              <div
                className="segmented home-types-sort-seg"
                role="tablist"
                aria-label={t("home.types.sortAria")}
              >
                {(
                  [
                    {
                      id: "recent",
                      label: t("home.types.sortRecent"),
                      tooltip: t("home.types.sortRecentTooltip"),
                    },
                    {
                      id: "count",
                      label: t("home.types.sortCount"),
                      tooltip: t("home.types.sortCountTooltip"),
                    },
                    {
                      id: "custom",
                      label: t("home.types.sortCustom"),
                      tooltip: t("home.types.sortCustomTooltip"),
                    },
                  ] as const
                ).map((mode) => (
                  <button
                    key={mode.id}
                    type="button"
                    role="tab"
                    aria-selected={homePrefs.typesSortMode === mode.id}
                    className={`seg-btn ${homePrefs.typesSortMode === mode.id ? "active" : ""}`}
                    title={mode.tooltip}
                    onClick={() => onChangeHomePrefs({ typesSortMode: mode.id })}
                  >
                    {mode.label}
                  </button>
                ))}
              </div>
              {hasHiddenTypes && (
                <button
                  type="button"
                  className="btn btn-sm btn-ghost home-types-toggle-btn"
                  aria-expanded={typesExpanded}
                  onClick={() => setTypesExpanded((v) => !v)}
                >
                  <span>
                    {typesExpanded
                      ? t("home.types.showLess")
                      : t("home.types.showAll", {
                          count: hiddenTypesCount.toLocaleString(locale),
                        })}
                  </span>
                  {typesExpanded ? <ChevronUp size={13} /> : <ChevronDown size={13} />}
                </button>
              )}
              <button
                type="button"
                className="btn btn-sm btn-ghost"
                onClick={onOpenTypeStudio}
              >
                <Plus size={13} />
                <span>{t("home.types.addType")}</span>
              </button>
            </div>
          </div>

          {/* Slim Type Composition Bar (Knowledge Balance Overview) */}
          {typeDist.total > 0 && typeDist.segments.length > 0 && (
            <div
              className="home-type-bar"
              role="img"
              aria-label={t("home.types.compositionAria")}
            >
              {typeDist.segments.map((seg) => {
                const cKey = resolveColorKey(seg.objectType.color);
                const pctLabel = Math.max(1, Math.round(seg.pct));
                return (
                  <button
                    key={seg.objectType.id}
                    type="button"
                    className="home-type-bar-seg"
                    style={{
                      width: `${Math.max(seg.pct, 2)}%`,
                      background: `var(--type-border-${cKey})`,
                    }}
                    title={`${typePlural(seg.objectType)}: ${seg.count} (${pctLabel}%)`}
                    onClick={(e) =>
                      onNavigate(
                        { kind: "object_type", typeId: seg.objectType.id },
                        clickNavOpts(e),
                      )
                    }
                  />
                );
              })}
            </div>
          )}

          <div className="home-type-grid" ref={typeGridRef}>
            {visibleObjectTypes.map((ot) => {
              const weekCount = typeWeeklyMap.get(ot.id) ?? 0;
              return (
                <div
                  key={ot.id}
                  className="home-type-card"
                  role="button"
                  tabIndex={0}
                  onClick={(e) =>
                    onNavigate({ kind: "object_type", typeId: ot.id }, clickNavOpts(e))
                  }
                  onKeyDown={(e) => {
                    if (e.key === "Enter" || e.key === " ") {
                      e.preventDefault();
                      onNavigate({ kind: "object_type", typeId: ot.id });
                    }
                  }}
                >
                  <div className="home-type-card-left">
                    <span
                      className="home-type-icon-box"
                      style={getTypeBadgeStyle(ot.color)}
                    >
                      <StudioIcon name={ot.icon} size={15} color={ot.color} />
                    </span>
                    <div className="home-type-meta">
                      <div className="home-type-name">{typePlural(ot)}</div>
                      {weekCount > 0 && (
                        <div className="home-type-week-badge">
                          {t("home.types.weekBadge", { count: weekCount })}
                        </div>
                      )}
                    </div>
                  </div>
                  <div className="home-type-card-right">
                    <span className="home-type-count">
                      {ot.objectCount.toLocaleString(locale)}
                    </span>
                    <button
                      type="button"
                      className="home-type-quick-add"
                      title={
                        ot.slug === "daily_note"
                          ? t("sidebar.openTodayDailyNote")
                          : t("sidebar.createNewType", { name: typeName(ot) })
                      }
                      onClick={(e) => {
                        e.stopPropagation();
                        if (ot.slug === "daily_note") {
                          onJumpToday();
                        } else {
                          onQuickCreateType(ot);
                        }
                      }}
                    >
                      <Plus size={13} />
                    </button>
                  </div>
                </div>
              );
            })}
          </div>
        </section>

        {/* ==================== LOWER 2-COLUMN WORKSPACE ZONE ==================== */}
        <section className="home-lower-grid">
          {/* LEFT: Recent Created / Recent Updated / Pinned Objects */}
          <div className="home-recent-panel">
            <div className="home-section-header">
              <div className="home-section-title-wrap">
                <h2>{t("home.recent.title")}</h2>
              </div>
              <div className="home-recent-tools">
                <div className="segmented" role="tablist">
                  {(
                    [
                      { id: "created", label: t("home.recent.tabCreated") },
                      { id: "updated", label: t("home.recent.tabUpdated") },
                      { id: "pinned", label: t("home.recent.tabPinned") },
                    ] as const
                  ).map((tab) => (
                    <button
                      key={tab.id}
                      type="button"
                      role="tab"
                      aria-selected={homePrefs.recentTab === tab.id}
                      className={`seg-btn ${homePrefs.recentTab === tab.id ? "active" : ""}`}
                      onClick={() => handleSelectRecentTab(tab.id)}
                    >
                      {tab.label}
                    </button>
                  ))}
                </div>

                <div className="segmented home-view-toggle" role="group">
                  <button
                    type="button"
                    className={`seg-btn ${homePrefs.recentViewMode === "grid" ? "active" : ""}`}
                    onClick={() => onChangeHomePrefs({ recentViewMode: "grid" })}
                    title={t("home.recent.viewGrid")}
                    aria-label={t("home.recent.viewGrid")}
                  >
                    <LayoutGrid size={13} />
                  </button>
                  <button
                    type="button"
                    className={`seg-btn ${homePrefs.recentViewMode === "list" ? "active" : ""}`}
                    onClick={() => onChangeHomePrefs({ recentViewMode: "list" })}
                    title={t("home.recent.viewList")}
                    aria-label={t("home.recent.viewList")}
                  >
                    <ListIcon size={13} />
                  </button>
                </div>
              </div>
            </div>

            {loading && !dashboard ? (
              <div className="home-skeleton-grid">
                {[0, 1, 2, 3].map((idx) => (
                  <div key={idx} className="home-skeleton-card" />
                ))}
              </div>
            ) : visibleRecent.length === 0 ? (
              <div className="home-empty-card">
                <Layers size={22} className="home-empty-icon" />
                <div className="home-empty-title">
                  {homePrefs.recentTab === "pinned"
                    ? t("home.recent.emptyPinnedTitle")
                    : t("home.recent.emptyTitle")}
                </div>
                <div className="home-empty-desc">
                  {homePrefs.recentTab === "pinned"
                    ? t("home.recent.emptyPinnedDesc")
                    : t("home.recent.emptyDesc")}
                </div>
                {homePrefs.recentTab !== "pinned" && (
                  <div className="home-empty-actions">
                    <button
                      type="button"
                      className="btn btn-sm btn-primary"
                      onClick={onQuickCreate}
                    >
                      <Plus size={13} />
                      <span>{t("home.action.newObject")}</span>
                    </button>
                    <button
                      type="button"
                      className="btn btn-sm"
                      onClick={onJumpToday}
                    >
                      <CalendarDays size={13} />
                      <span>{t("home.action.openToday")}</span>
                    </button>
                  </div>
                )}
              </div>
            ) : homePrefs.recentViewMode === "grid" ? (
              <div className="home-obj-grid">
                {visibleRecent.map((obj) => {
                  const displayTitle = isUntitledTitle(obj.title)
                    ? t("common.untitled")
                    : obj.title;
                  const ts =
                    homePrefs.recentTab === "created" ? obj.createdAt : obj.updatedAt;
                  const objTags = obj.tagIds
                    .map((tid) => tagsById.get(tid))
                    .filter((x): x is NonNullable<typeof x> => Boolean(x))
                    .slice(0, 2);

                  return (
                    <button
                      key={obj.id}
                      type="button"
                      className="home-obj-card"
                      onClick={(e) => onOpenObject(obj.id, clickObjOpts(e))}
                      title={t("sidebar.pinnedItemTooltip", { title: displayTitle })}
                    >
                      <div className="home-obj-card-top">
                        <span
                          className="object-type-chip"
                          style={getTypeBadgeStyle(obj.typeColor)}
                        >
                          <StudioIcon
                            name={obj.icon || obj.typeIcon}
                            size={11}
                            color={obj.typeColor}
                          />
                          <span>{typeName(obj.typeName, obj.typeSlug)}</span>
                        </span>
                        <div className="home-obj-card-badges">
                          {obj.isConfidential && (
                            <Lock size={11} style={{ color: "var(--warning)" }} />
                          )}
                          {obj.pinned && (
                            <Pin size={11} style={{ color: "var(--text-muted)" }} />
                          )}
                          <span className="home-obj-date">
                            {formatShortDate(ts, lang)}
                          </span>
                        </div>
                      </div>

                      <div className="home-obj-title">{displayTitle}</div>

                      {obj.excerpt && !obj.isConfidential && (
                        <div className="home-obj-excerpt">{obj.excerpt}</div>
                      )}

                      <div className="home-obj-footer">
                        <div className="home-obj-tags">
                          {objTags.map((tg) => (
                            <span
                              key={tg.id}
                              className="tag-chip home-mini-tag"
                              style={getTagBadgeStyle(tg.color)}
                            >
                              #{tg.name}
                            </span>
                          ))}
                        </div>
                        <div className="home-obj-metrics">
                          {obj.wordCount > 0 && (
                            <span>
                              {obj.wordCount.toLocaleString(locale)}
                              {t("home.stats.wordsUnit")}
                            </span>
                          )}
                          {obj.backlinkCount > 0 && (
                            <span className="home-obj-links-pill">
                              <Link2 size={10} />
                              {obj.backlinkCount}
                            </span>
                          )}
                        </div>
                      </div>
                    </button>
                  );
                })}
              </div>
            ) : (
              <div className="home-obj-list">
                {visibleRecent.map((obj) => {
                  const displayTitle = isUntitledTitle(obj.title)
                    ? t("common.untitled")
                    : obj.title;
                  const ts =
                    homePrefs.recentTab === "created" ? obj.createdAt : obj.updatedAt;
                  return (
                    <button
                      key={obj.id}
                      type="button"
                      className="home-obj-row"
                      onClick={(e) => onOpenObject(obj.id, clickObjOpts(e))}
                      title={t("sidebar.pinnedItemTooltip", { title: displayTitle })}
                    >
                      <span
                        className="home-obj-row-icon"
                        style={getTypeBadgeStyle(obj.typeColor)}
                      >
                        <StudioIcon
                          name={obj.icon || obj.typeIcon}
                          size={13}
                          color={obj.typeColor}
                        />
                      </span>
                      <span className="home-obj-row-title">{displayTitle}</span>
                      {obj.pinned && (
                        <Pin size={11} style={{ color: "var(--text-muted)", flexShrink: 0 }} />
                      )}
                      {obj.isConfidential && (
                        <Lock size={11} style={{ color: "var(--warning)", flexShrink: 0 }} />
                      )}
                      <span className="home-obj-row-type">
                        {typeName(obj.typeName, obj.typeSlug)}
                      </span>
                      <span className="home-obj-row-date">
                        {formatShortDate(ts, lang)}
                      </span>
                      <ChevronRight size={13} className="home-obj-row-arrow" />
                    </button>
                  );
                })}
              </div>
            )}
          </div>

          {/* RIGHT: Reflection (On This Day + Rediscover) & Open Tasks Preview */}
          <div className="home-side-stack">
            {/* Open Tasks Preview */}
            <div className="home-side-card">
              <div className="home-side-card-header">
                <div className="home-side-card-title">
                  <CheckSquare size={15} style={{ color: "var(--success)" }} />
                  <h3>{t("home.tasks.title")}</h3>
                  {openTaskCount > 0 && (
                    <span className="home-section-count">{openTaskCount}</span>
                  )}
                </div>
                <button
                  type="button"
                  className="btn btn-sm btn-ghost home-link-btn"
                  onClick={(e) => onNavigate({ kind: "tasks" }, clickNavOpts(e))}
                >
                  <span>{t("home.tasks.viewAll")}</span>
                  <ArrowRight size={12} />
                </button>
              </div>

              {openTasks.length === 0 ? (
                <div className="home-side-empty">
                  <CheckCircle2 size={16} style={{ color: "var(--success)" }} />
                  <span>{t("home.tasks.empty")}</span>
                </div>
              ) : (
                <div className="home-task-list">
                  {openTasks.map((task) => {
                    const overdue = Boolean(task.dueDate && task.dueDate < todayYmd);
                    const dueToday = Boolean(task.dueDate && task.dueDate === todayYmd);
                    const sourceTitle = isUntitledTitle(task.objectTitle)
                      ? t("common.untitled")
                      : task.objectTitle;
                    return (
                      <div key={task.id} className="home-task-row">
                        <button
                          type="button"
                          className="home-task-check"
                          disabled={togglingTaskIds.has(task.id)}
                          onClick={() => void handleToggleTask(task)}
                          title={t("home.tasks.markComplete")}
                          aria-label={t("home.tasks.markComplete")}
                        >
                          <span className="home-task-box" />
                        </button>
                        <button
                          type="button"
                          className="home-task-body"
                          onClick={(e) => onOpenObject(task.objectId, clickObjOpts(e))}
                        >
                          <div className="home-task-text">{task.text}</div>
                          <div className="home-task-meta">
                            <span className="home-task-source">
                              <StudioIcon
                                name={task.objectTypeIcon}
                                size={11}
                                color={task.objectTypeColor}
                              />
                              <span>{sourceTitle}</span>
                            </span>
                            {task.dueDate && (
                              <span
                                className={`home-task-due ${
                                  overdue ? "is-overdue" : dueToday ? "is-today" : ""
                                }`}
                              >
                                {dueToday ? t("common.today") : task.dueDate}
                              </span>
                            )}
                            {task.priority === "high" && (
                              <span className="home-task-prio-high">
                                {t("home.tasks.prioHigh")}
                              </span>
                            )}
                          </div>
                        </button>
                      </div>
                    );
                  })}
                </div>
              )}
            </div>

            {/* On This Day */}
            {onThisDay.length > 0 && (
              <div className="home-side-card">
                <div className="home-side-card-header">
                  <div className="home-side-card-title">
                    <History size={15} style={{ color: "var(--hm-accent)" }} />
                    <h3>{t("home.onThisDay.title")}</h3>
                  </div>
                </div>
                <div className="home-memory-list">
                  {onThisDay.map((item) => {
                    const obj = item.object;
                    const displayTitle = isUntitledTitle(obj.title)
                      ? t("common.untitled")
                      : obj.title;
                    const badge =
                      item.labelKind === "years_ago"
                        ? t("home.onThisDay.yearsAgo", { count: item.yearsAgo })
                        : t("home.onThisDay.oneMonthAgo");
                    return (
                      <button
                        key={obj.id}
                        type="button"
                        className="home-memory-row"
                        onClick={(e) => onOpenObject(obj.id, clickObjOpts(e))}
                      >
                        <span
                          className="home-memory-icon"
                          style={getTypeBadgeStyle(obj.typeColor)}
                        >
                          <StudioIcon
                            name={obj.icon || obj.typeIcon}
                            size={13}
                            color={obj.typeColor}
                          />
                        </span>
                        <div className="home-memory-content">
                          <div className="home-memory-top">
                            <span className="home-memory-title">{displayTitle}</span>
                            <span className="home-memory-badge">{badge}</span>
                          </div>
                          {obj.excerpt && !obj.isConfidential && (
                            <div className="home-memory-excerpt">{obj.excerpt}</div>
                          )}
                        </div>
                      </button>
                    );
                  })}
                </div>
              </div>
            )}

            {/* Rediscover (Daily deterministic pick) */}
            {rediscover && (
              <div className="home-side-card home-rediscover-card">
                <div className="home-side-card-header">
                  <div className="home-side-card-title">
                    <Compass size={15} style={{ color: "var(--hm-accent)" }} />
                    <h3>{t("home.rediscover.title")}</h3>
                  </div>
                  <span className="home-rediscover-pill">{t("home.rediscover.dailyPick")}</span>
                </div>
                <button
                  type="button"
                  className="home-rediscover-body"
                  onClick={(e) => onOpenObject(rediscover.id, clickObjOpts(e))}
                >
                  <div className="home-rediscover-meta">
                    <span
                      className="object-type-chip"
                      style={getTypeBadgeStyle(rediscover.typeColor)}
                    >
                      <StudioIcon
                        name={rediscover.icon || rediscover.typeIcon}
                        size={11}
                        color={rediscover.typeColor}
                      />
                      <span>{typeName(rediscover.typeName, rediscover.typeSlug)}</span>
                    </span>
                    <span className="home-obj-date">
                      {formatShortDate(rediscover.updatedAt, lang)}
                    </span>
                  </div>
                  <div className="home-rediscover-title">
                    {isUntitledTitle(rediscover.title)
                      ? t("common.untitled")
                      : rediscover.title}
                  </div>
                  {rediscover.excerpt && !rediscover.isConfidential && (
                    <div className="home-rediscover-excerpt">{rediscover.excerpt}</div>
                  )}
                  <div className="home-rediscover-cta">
                    <span>{t("home.rediscover.revisit")}</span>
                    <ArrowRight size={12} />
                  </div>
                </button>
              </div>
            )}

            {/* Gentle reflection placeholder when vault is young (no On This Day & no Rediscover yet) */}
            {onThisDay.length === 0 && !rediscover && (
              <div className="home-side-card home-reflection-hint">
                <div className="home-side-card-header">
                  <div className="home-side-card-title">
                    <Compass size={15} style={{ color: "var(--hm-accent)" }} />
                    <h3>{t("home.reflection.title")}</h3>
                  </div>
                </div>
                <p className="home-reflection-hint-text">
                  {t("home.reflection.growingHint")}
                </p>
              </div>
            )}
          </div>
        </section>
      </div>
    </div>
  );
};
