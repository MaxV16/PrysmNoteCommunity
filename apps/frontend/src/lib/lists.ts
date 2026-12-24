import type { TaskList } from "@/types/task";

/**
 * The canonical default list from the server (`is_default`), with a name
 * fallback for older cached responses. Only this list is protected from rename
 * and delete; legacy duplicate "My Tasks" rows remain ordinary lists.
 */
export function getDefaultListId(lists: TaskList[]): string | null {
  if (!Array.isArray(lists)) return null;
  const flagged = lists.find((l) => l.is_default === true);
  if (flagged) return flagged.id;
  const named = lists.find((l) => l.name === "My Tasks");
  return named?.id ?? null;
}
