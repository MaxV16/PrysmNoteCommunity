"use client";

import { useEffect, useRef, useState } from "react";
import { useAppStore } from "@/stores/app-store";
import { useTasks } from "@/hooks/useTasks";
import { useBatchDelete } from "@/hooks/useBatchDelete";
import { useBoardSections } from "@/hooks/useBoardSections";
import { api } from "@/lib/api";
import { getDefaultListId } from "@/lib/lists";
import { buildDuplicatePayload } from "@/components/tasks/task-duplicate";
import { normalizePriority, type PriorityTier } from "@/lib/priority";
import { PriorityMenuOptions } from "./PrioritySignal";
import { useToast } from "@/lib/toast-context";
import { registerBackHandler } from "@/lib/back-nav";

type SectionKind = "timeline" | "kanban" | "board";
type BarMode = "actions" | "move";

interface MobileTaskActionBarProps {
  /**
   * Board section kind for the active view. The action bar is global, so it
   * must be told which kind to list; null hides the section picker entirely
   * (calendar/list and the non-task workspaces have no board sections).
   */
  sectionKind?: SectionKind | null;
}

/**
 * Fixed bottom action bar shown while a task is long-pressed on a touch device
 * (the long-press also picks the task up for drag). Mirrors the desktop
 * right-click menu's core actions: Done / Duplicate / Delete / Move.
 */
export function MobileTaskActionBar({ sectionKind = "timeline" }: MobileTaskActionBarProps) {
  const taskId = useAppStore((s) => s.mobileActionTaskId);
  const tasks = useAppStore((s) => s.tasks);
  const setMobileActionTaskId = useAppStore((s) => s.setMobileActionTaskId);
  const { createTask, updateTask } = useTasks();
  const { softDeleteWithUndo } = useBatchDelete();
  const activeListId = useAppStore((s) => s.activeListId);
  const lists = useAppStore((s) => s.lists);
  const timelineListId = activeListId ?? getDefaultListId(lists);
  const { sections } = useBoardSections(
    sectionKind ?? "timeline",
    sectionKind === "timeline" ? timelineListId : null
  );
  const { showToast } = useToast();
  const [mode, setMode] = useState<BarMode>("actions");
  const [moveDate, setMoveDate] = useState("");
  const [moveSectionId, setMoveSectionId] = useState("");
  const [busy, setBusy] = useState(false);

  const task = tasks.find((t) => t.id === taskId) ?? null;
  // Read the latest task inside the reset effect without making the task object
  // a dependency. `mergeTasks` replaces task objects on every refresh, so a
  // `task` dependency reset mode/busy (and allowed double submits) mid-flow (F5).
  const taskRef = useRef(task);
  taskRef.current = task;
  const hasTask = Boolean(task);

  useEffect(() => {
    setMode("actions");
    setBusy(false);
    const current = taskRef.current;
    setMoveDate(current ? current.start_date || current.due_date || "" : "");
    setMoveSectionId(current ? current.board_section_id || "" : "");
    // Reset only when the target task changes (or first resolves); unrelated
    // store refreshes keep the same taskId and hasTask, so they do not reset.
  }, [taskId, hasTask]);

  // Android/hardware back dismisses the action bar (or the move step) first.
  useEffect(() => {
    if (!taskId) return;
    return registerBackHandler(() => {
      if (mode !== "actions") setMode("actions");
      else setMobileActionTaskId(null);
    }, 50);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [taskId, mode]);

  if (!task) return null;

  const close = () => setMobileActionTaskId(null);

  const handleDone = async () => {
    setBusy(true);
    try {
      await updateTask(task.id, { status: "done" });
      showToast("Task completed", "success");
    } finally {
      setBusy(false);
      close();
    }
  };

  const handlePriority = async (next: PriorityTier) => {
    if (next === normalizePriority(task.priority)) return;
    setBusy(true);
    try {
      await updateTask(task.id, { priority: next });
      showToast("Priority updated", "success");
    } catch {
      showToast("Could not update priority", "error");
    } finally {
      setBusy(false);
    }
  };

  const handleDuplicate = async () => {
    setBusy(true);
    try {
      await createTask(buildDuplicatePayload(task));
      showToast("Task duplicated", "success");
    } finally {
      setBusy(false);
      close();
    }
  };

  const handleDelete = async () => {
    setBusy(true);
    try {
      await softDeleteWithUndo([task.id]);
    } finally {
      setBusy(false);
      close();
    }
  };

  const handleMove = async () => {
    const current = taskRef.current ?? task;
    const currentDate = current.start_date || current.due_date || "";
    const currentSection = current.board_section_id || "";
    const dateChanged = moveDate !== currentDate;
    const sectionChanged = moveSectionId !== currentSection;

    if (!dateChanged && !sectionChanged) {
      // Nothing actually changed: no success toast, just back to the actions.
      setMode("actions");
      return;
    }

    setBusy(true);
    try {
      const patch: Record<string, unknown> = {};
      if (dateChanged) {
        if (moveDate) {
          // Move both ends together: only setting start_date left a stale
          // due_date behind (inverted range or old due date still shown).
          patch.start_date = moveDate;
          if (current.due_date) patch.due_date = moveDate;
        } else {
          // The picker was seeded from start_date OR due_date, so clearing must
          // null both or the task would still show a date.
          patch.start_date = null;
          patch.due_date = null;
        }
      }
      if (Object.keys(patch).length > 0) await updateTask(task.id, patch);
      if (sectionChanged) {
        await api.post("/tasks/board-move", {
          task_id: task.id,
          section_id: moveSectionId || null,
          index: 0,
        });
      }
      showToast("Task moved", "success");
      close();
    } catch {
      showToast("Could not move the task", "error");
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="pointer-events-none fixed inset-x-0 bottom-0 z-40 flex justify-center px-3 pb-[calc(var(--tabbar-h,0px)+0.5rem)]">
      <div className="pointer-events-auto w-full max-w-md rounded-xl border border-border bg-surface p-2 shadow-lg slide-up">
        <div className="mb-1 flex items-center gap-2 px-2">
          <span className="min-w-0 flex-1 truncate text-xs font-semibold text-primary" title={task.title}>
            {task.title}
          </span>
          <button
            onClick={close}
            className="shrink-0 rounded-md p-1 text-muted transition-colors hover:bg-hover hover:text-primary"
            aria-label="Close actions"
          >
            ✖
          </button>
        </div>

        {mode === "actions" ? (
          <div className="space-y-1.5">
            <PriorityMenuOptions
              value={normalizePriority(task.priority)}
              onSelect={(next) => void handlePriority(next)}
              inMenu={false}
              disabled={busy}
            />
            <div className="flex flex-wrap items-center gap-1.5">
              <button
                onClick={() => void handleDone()}
              disabled={busy}
              className="btn btn-primary px-3 py-1.5 text-xs disabled:opacity-50"
            >
              Done
            </button>
            <button
              onClick={() => void handleDuplicate()}
              disabled={busy}
              className="btn bg-elevated border border-border px-3 py-1.5 text-xs text-secondary hover:text-primary disabled:opacity-50"
            >
              Duplicate
            </button>
            <button
              onClick={() => setMode("move")}
              disabled={busy}
              className="btn bg-elevated border border-border px-3 py-1.5 text-xs text-secondary hover:text-primary disabled:opacity-50"
            >
              Move
            </button>
            <button
              onClick={() => void handleDelete()}
              disabled={busy}
              className="btn bg-elevated border border-danger/30 px-3 py-1.5 text-xs text-danger hover:bg-danger/10 disabled:opacity-50"
            >
              Delete
            </button>
            <button
              onClick={close}
              className="btn bg-elevated border border-border px-3 py-1.5 text-xs text-muted hover:text-primary"
            >
              Cancel
            </button>
            </div>
          </div>
        ) : (
          <div className="space-y-2 p-1">
            <label className="block text-[11px] font-medium text-secondary">
              Move to date
              <input
                type="date"
                value={moveDate}
                onChange={(e) => setMoveDate(e.target.value)}
                className="input-field mt-1 w-full"
              />
            </label>
            {sectionKind && sections.length > 0 && (
              <label className="block text-[11px] font-medium text-secondary">
                Section
                <select
                  value={moveSectionId}
                  onChange={(e) => setMoveSectionId(e.target.value)}
                  className="input-field mt-1 w-full"
                >
                  <option value="">Unsorted</option>
                  {sections.map((s) => (
                    <option key={s.id} value={s.id}>
                      {s.title}
                    </option>
                  ))}
                </select>
              </label>
            )}
            <div className="flex items-center gap-1.5">
              <button
                onClick={() => void handleMove()}
                disabled={busy}
                className="btn btn-primary px-3 py-1.5 text-xs disabled:opacity-50"
              >
                Move
              </button>
              <button
                onClick={() => setMode("actions")}
                className="btn bg-elevated border border-border px-3 py-1.5 text-xs text-secondary hover:text-primary"
              >
                Back
              </button>
            </div>
          </div>
        )}
      </div>
    </div>
  );
}
