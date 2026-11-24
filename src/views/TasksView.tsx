import React, { useCallback, useEffect, useRef, useState } from "react";
import { Calendar, CheckSquare, Plus } from "lucide-react";
import { api, extractErrorMessage } from "../api/client";
import { useI18n } from "../i18n";
import type { AggregatedTask, SpaceBootstrap } from "../types/models";
import { enqueueObjectSave, notifyObjectUpdated } from "../utils/flushRegistry";
import { StudioIcon } from "../components/Icon";
import { addDaysYmd, getLocalTodayYmd } from "../utils/dates";

interface TasksViewProps {
  bootstrap: SpaceBootstrap;
  onOpenObject: (objectId: string, opts?: { newTab?: boolean; sidePanel?: boolean }) => void;
  onBootstrapRefresh: () => void;
  onToast: (msg: string, kind?: "info" | "success" | "error") => void;
}

export const TasksView: React.FC<TasksViewProps> = ({
  bootstrap,
  onOpenObject,
  onBootstrapRefresh,
  onToast,
}) => {
  const { lang, t, optLabel } = useI18n();
  const [tasks, setTasks] = useState<AggregatedTask[]>([]);
  const [tab, setTab] = useState<"open" | "today" | "high" | "completed">("open");
  const [newTaskTitle, setNewTaskTitle] = useState("");
  const [newTaskPriority, setNewTaskPriority] = useState<"High" | "Medium" | "Low">("Medium");
  const [newTaskDue, setNewTaskDue] = useState<string>(() => getLocalTodayYmd());
  const [loading, setLoading] = useState(true);

  const todayStr = getLocalTodayYmd();
  const tomorrowStr = addDaysYmd(todayStr, 1);
  const loadSeqRef = useRef(0);

  const load = useCallback(async () => {
    const seq = ++loadSeqRef.current;
    setLoading(true);
    try {
      const list = await api.listTasks(bootstrap.activeSpace.id);
      if (loadSeqRef.current === seq) setTasks(list);
    } catch (e) {
      if (loadSeqRef.current === seq) onToast(extractErrorMessage(e), "error");
    } finally {
      if (loadSeqRef.current === seq) setLoading(false);
    }
  }, [bootstrap.activeSpace.id, onToast]);

  useEffect(() => {
    void load();
  }, [load]);

  const handleToggle = async (t: AggregatedTask) => {
    await enqueueObjectSave(t.objectId, async () => {
      try {
        await api.toggleTask(t.source, t.objectId, t.blockId, !t.completed);
        setTasks((prev) =>
          prev.map((x) => (x.id === t.id ? { ...x, completed: !t.completed } : x)),
        );
        api
          .getObjectDetail(t.objectId)
          .then(notifyObjectUpdated)
          .catch(() => {});
      } catch (e) {
        onToast(extractErrorMessage(e), "error");
      }
    });
  };

  const handleQuickAdd = async (e: React.FormEvent) => {
    e.preventDefault();
    const trimmed = newTaskTitle.trim();
    if (!trimmed) return;
    const taskType = bootstrap.objectTypes.find((t) => t.slug === "task");
    if (!taskType) return;
    try {
      await api.createObject({
        spaceId: bootstrap.activeSpace.id,
        typeId: taskType.id,
        title: trimmed,
        properties: {
          completed: false,
          priority: newTaskPriority,
          dueDate: newTaskDue || null,
        },
      });
      setNewTaskTitle("");
      await load();
      onBootstrapRefresh();
      onToast(t("tasks.toast.added"), "success");
    } catch (err) {
      onToast(extractErrorMessage(err), "error");
    }
  };

  const filtered = tasks.filter((t) => {
    if (tab === "completed") return t.completed;
    if (t.completed) return false;
    if (tab === "today") return t.dueDate === todayStr;
    if (tab === "high") return t.priority === "high";
    return true;
  });

  const openCount = tasks.filter((t) => !t.completed).length;
  const todayCount = tasks.filter((t) => !t.completed && t.dueDate === todayStr).length;
  const highCount = tasks.filter((t) => !t.completed && t.priority === "high").length;
  const doneCount = tasks.filter((t) => t.completed).length;

  return (
    <div style={{ display: "flex", flexDirection: "column", height: "100%", overflow: "hidden" }}>
      <div className="database-header">
        <div style={{ display: "flex", alignItems: "center", gap: 12 }}>
          <div
            style={{
              width: 36,
              height: 36,
              borderRadius: 8,
              background: "var(--success-soft)",
              color: "var(--success)",
              display: "flex",
              alignItems: "center",
              justifyContent: "center",
            }}
          >
            <CheckSquare size={18} />
          </div>
          <div>
            <h1 style={{ margin: 0, fontSize: 22, fontFamily: "var(--font-display)", letterSpacing: "-0.02em" }}>
              {t("tasks.title")}
            </h1>
            <p style={{ margin: "2px 0 0", fontSize: 12.5, color: "var(--text-secondary)" }}>
              {t("tasks.subtitle", { open: openCount, done: doneCount })}
            </p>
          </div>
        </div>
      </div>

      {/* Capacities Clean Underline Tabs */}
      <div className="cap-tab-bar">
        <button className={`cap-tab ${tab === "open" ? "active" : ""}`} onClick={() => setTab("open")}>
          {t("tasks.tab.open", { count: openCount })}
        </button>
        <button className={`cap-tab ${tab === "today" ? "active" : ""}`} onClick={() => setTab("today")}>
          {t("tasks.tab.today", { count: todayCount })}
        </button>
        <button className={`cap-tab ${tab === "high" ? "active" : ""}`} onClick={() => setTab("high")}>
          {t("tasks.tab.high", { count: highCount })}
        </button>
        <button className={`cap-tab ${tab === "completed" ? "active" : ""}`} onClick={() => setTab("completed")}>
          {t("tasks.tab.completed", { count: doneCount })}
        </button>
      </div>

      <div className="view-scroll">
        <div className="database-content" style={{ maxWidth: 860, margin: "0 auto" }}>
          {/* Capacities-Style Quick Add Task Bar */}
          <form
            onSubmit={handleQuickAdd}
            style={{
              marginBottom: 20,
              background: "var(--bg-front)",
              border: "1px solid var(--border-base)",
              padding: "10px 12px",
              borderRadius: "var(--radius-lg)",
              display: "flex",
              flexDirection: "column",
              gap: 10,
            }}
          >
            <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
              <input
                type="text"
                value={newTaskTitle}
                onChange={(e) => setNewTaskTitle(e.target.value)}
                placeholder={t("tasks.quickAddPlaceholder")}
                style={{
                  flex: 1,
                  border: "none",
                  outline: "none",
                  background: "transparent",
                  padding: "2px 4px",
                  fontSize: 14,
                }}
              />
              <button type="submit" className="btn btn-sm btn-primary" disabled={!newTaskTitle.trim()}>
                <Plus size={14} /> {t("common.add")}
              </button>
            </div>

            <div style={{ display: "flex", flexWrap: "wrap", alignItems: "center", justifyContent: "space-between", gap: 8, paddingTop: 6, borderTop: "1px solid var(--border-subtle)" }}>
              {/* Priority Chips */}
              <div style={{ display: "flex", alignItems: "center", gap: 5 }}>
                <span style={{ fontSize: 11.5, color: "var(--text-muted)", marginRight: 2 }}>{t("tasks.priorityLabel")}</span>
                {(["High", "Medium", "Low"] as const).map((p) => {
                  const active = newTaskPriority === p;
                  const col =
                    p === "High"
                      ? { bg: "var(--danger-soft)", fg: "var(--danger)" }
                      : p === "Medium"
                        ? { bg: "var(--warning-soft)", fg: "var(--warning)" }
                        : { bg: "var(--bg-input)", fg: "var(--text-secondary)" };
                  return (
                    <button
                      key={p}
                      type="button"
                      className="badge-pill"
                      onClick={() => setNewTaskPriority(p)}
                      style={{
                        border: active ? `1px solid ${col.fg}` : "1px solid transparent",
                        background: active ? col.bg : "transparent",
                        color: active ? col.fg : "var(--text-muted)",
                        cursor: "pointer",
                      }}
                    >
                      {optLabel(p)}
                    </button>
                  );
                })}
              </div>

              {/* Due Date Quick Presets */}
              <div style={{ display: "flex", alignItems: "center", gap: 5 }}>
                <Calendar size={12} style={{ color: "var(--text-muted)" }} />
                <button
                  type="button"
                  className={`btn btn-sm ${newTaskDue === todayStr ? "btn-subtle" : "btn-ghost"}`}
                  style={{ height: 23, fontSize: 11.5 }}
                  onClick={() => setNewTaskDue(todayStr)}
                >
                  {t("common.today")}
                </button>
                <button
                  type="button"
                  className={`btn btn-sm ${newTaskDue === tomorrowStr ? "btn-subtle" : "btn-ghost"}`}
                  style={{ height: 23, fontSize: 11.5 }}
                  onClick={() => setNewTaskDue(tomorrowStr)}
                >
                  {t("common.tomorrow")}
                </button>
                <button
                  type="button"
                  className={`btn btn-sm ${newTaskDue === "" ? "btn-subtle" : "btn-ghost"}`}
                  style={{ height: 23, fontSize: 11.5 }}
                  onClick={() => setNewTaskDue("")}
                >
                  {t("tasks.noDue")}
                </button>
                <input
                  type="date"
                  className="prop-input"
                  style={{ width: 126, height: 24, fontSize: 11.5, background: "var(--bg-input)" }}
                  value={newTaskDue}
                  onChange={(e) => setNewTaskDue(e.target.value)}
                />
              </div>
            </div>
          </form>

          {loading ? (
            <div className="empty-state">{t("common.loading")}</div>
          ) : filtered.length === 0 ? (
            <div className="empty-state">{t("tasks.empty")}</div>
          ) : (
            <div className="data-list">
              {filtered.map((task) => (
                <div
                  key={task.id}
                  className="data-list-row"
                  style={{
                    background: "var(--bg-front)",
                    borderColor: "var(--border-subtle)",
                    marginBottom: 4,
                  }}
                >
                  <input
                    type="checkbox"
                    className="todo-checkbox"
                    style={{ marginTop: 0 }}
                    checked={task.completed}
                    onChange={() => handleToggle(task)}
                  />
                  <div
                    style={{ flex: 1, minWidth: 0 }}
                    onClick={(e) =>
                      onOpenObject(task.objectId, { newTab: e.ctrlKey || e.metaKey, sidePanel: e.shiftKey })
                    }
                  >
                    <div
                      style={{
                        fontWeight: 500,
                        fontSize: 14,
                        textDecoration: task.completed ? "line-through" : undefined,
                        color: task.completed ? "var(--text-muted)" : "var(--text-primary)",
                      }}
                    >
                      {task.text}
                    </div>
                    <div style={{ display: "flex", alignItems: "center", gap: 8, marginTop: 3, fontSize: 12, color: "var(--text-muted)" }}>
                      <span style={{ display: "inline-flex", alignItems: "center", gap: 4 }}>
                        <StudioIcon name={task.objectTypeIcon} size={11} color={task.objectTypeColor} />
                        {task.objectTitle}
                      </span>
                      {task.dueDate && (
                        <span
                          style={{
                            color:
                              !task.completed && task.dueDate < todayStr
                                ? "var(--danger)"
                                : task.dueDate === todayStr
                                  ? "var(--warning)"
                                  : undefined,
                            fontWeight: task.dueDate <= todayStr ? 600 : undefined,
                          }}
                        >
                          {t("tasks.duePrefix")} {task.dueDate === todayStr ? t("common.today") : task.dueDate}
                        </span>
                      )}
                    </div>
                  </div>
                  <span
                    className="badge-pill"
                    style={{
                      background:
                        task.priority === "high"
                          ? "var(--danger-soft)"
                          : task.priority === "low"
                            ? "var(--bg-input)"
                            : "var(--warning-soft)",
                      color:
                        task.priority === "high"
                          ? "var(--danger)"
                          : task.priority === "low"
                            ? "var(--text-muted)"
                            : "var(--warning)",
                    }}
                  >
                    {lang === "ja" ? optLabel(task.priority) : task.priority.toUpperCase()}
                  </span>
                </div>
              ))}
            </div>
          )}
        </div>
      </div>
    </div>
  );
};
