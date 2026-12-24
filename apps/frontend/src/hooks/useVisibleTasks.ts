"use client";

import { useMemo } from "react";
import { useAppStore, type NavFilter } from "@/stores/app-store";
import { matchesSearchQuery } from "@/lib/task-search";
import { applyNavFilter, isVisibleTask } from "@/lib/task-filters";
import { useDebouncedValue } from "@/hooks/useDebouncedValue";
import { getDefaultListId } from "@/lib/lists";
import type { Task } from "@/types/task";

export interface VisibleTaskFilters {
  navFilter: NavFilter;
  activeListId: string | null;
  selectedTagId: string | null;
  searchQuery: string;
  /** The canonical My Tasks list; used when no smart filter/list is selected. */
  defaultListId?: string | null;
}

/** Pure filter pipeline shared by every view and testable without React. */
export function filterVisibleTasks(tasks: Task[], f: VisibleTaskFilters): Task[] {
  let active = applyNavFilter(tasks.filter(isVisibleTask), f.navFilter);
  const effectiveListId =
    f.activeListId ?? (f.navFilter === null ? f.defaultListId ?? null : null);
  if (effectiveListId) {
    // Legacy tasks with no list_id are the default list's tasks.
    const includeUnlisted = effectiveListId === f.defaultListId;
    active = active.filter(
      (t) => t.list_id === effectiveListId || (includeUnlisted && t.list_id === null)
    );
  }
  if (f.searchQuery) {
    active = active.filter((t) => matchesSearchQuery(t, f.searchQuery));
  }
  if (f.selectedTagId) {
    active = active.filter((t) => t.tags?.some((tag) => tag.id === f.selectedTagId));
  }
  return active;
}

/**
 * The single source of truth for which tasks a view should render: smart-list
 * filter + active list + tag + search. Every view uses this so the filter badge
 * and the sidebar never disagree with what is on screen.
 */
export function useVisibleTasks(): Task[] {
  const tasks = useAppStore((s) => s.tasks);
  const lists = useAppStore((s) => s.lists);
  const navFilter = useAppStore((s) => s.navFilter);
  const activeListId = useAppStore((s) => s.activeListId);
  const selectedTagId = useAppStore((s) => s.selectedTagId);
  const searchQuery = useAppStore((s) => s.searchQuery);
  const defaultListId = getDefaultListId(lists);
  // Filtering is O(tasks) across every view; a fast typist on a large workspace
  // would otherwise re-run the whole pipeline on each keystroke.
  const debouncedQuery = useDebouncedValue(searchQuery);

  return useMemo(
    () =>
      filterVisibleTasks(tasks, {
        navFilter,
        activeListId,
        selectedTagId,
        searchQuery: debouncedQuery,
        defaultListId,
      }),
    [tasks, navFilter, activeListId, selectedTagId, debouncedQuery, defaultListId]
  );
}
