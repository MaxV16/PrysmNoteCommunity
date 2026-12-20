"use client";

import { useAppStore } from "@/stores/app-store";
import { usePreferencesStore } from "@/stores/preferences-store";
import { resetTaskSyncState } from "@/hooks/useTasks";
import { resetNotesState } from "@/lib/notes";

// Per-account localStorage keys that must be cleared whenever the active account
// changes (login/register/logout/delete). Leaving these around leaks one account's
// chat session, cached tasks, provider keys and habits into the next account.
const PER_ACCOUNT_KEYS = [
  "ai_session_id",
  "prysm_tasks",
  "prysm_task_cache_v1",
  "prysm_user_snapshot",
  "prysm_habits",
  "prysm_key_openai",
  "prysm_key_gemini",
  "prysm_key_deepseek",
  "prysm_key_openrouter",
  "prysm_last_provider",
  "prysm_ai_chat_history",
  "prysm_ai_active_chat",
  "prysm_kanban_columns",
  "prysm_preferences",
  "prysm_board_card_colors",
  "prysm_sticky_notes",
  "prysm_sticky_notes_synced",
  "prysm_sticky_notes_deleted",
  "prysm_notif_sound",
  "prysm_notif_reminder_time",
  "prysm_tz",
  "prysm_tz_auto",
  "prysm_date_format",
  "prysm_time_format",
  "prysm_start_day",
  "prysm_sticky_color",
  "prysm_sticky_font",
  "prysm_sticky_autoshow",
  "prysm_rewards",
  "prysm_integration_siri_url",
  "prysm_smartlist_all",
  "prysm_smartlist_completed",
  "prysm_smartlist_next7",
  "prysm_smartlist_today",
  "prysm_feature_calendar",
  "prysm_feature_habits",
  "prysm_feature_kanban",
  "prysm_widget_calendar",
  "prysm_widget_habits",
  "prysm_widget_tasks",
  "prysm_ai_prysmai_nudge_dismissed_at",
  "prysm_ai_upsell_dismissed_at",
  "prysm_onboarding_discovery_done",
  "prysm_notes_section_open",
  "prysm_kanban_columns_migrated",
];

// Per-account localStorage prefixes (dynamic ids/date-scoped bookkeeping).
const PER_ACCOUNT_PREFIXES = [
  "prysm_reminder_ran_",
  "prysm_reminded_",
  "prysm_task_reminded_",
  "prysm_subscription_status:",
  "prysm_key_",
];

/**
 * Reset all in-memory (Zustand) per-account state and clear the per-account
 * localStorage keys. Call this on login, register, logout and before account
 * deletion so a new account always starts completely clean (no cross-account leak).
 */
export function clearUserData(): void {
  useAppStore.getState().reset();
  usePreferencesStore.setState({ prefs: {}, hydrated: false });
  resetTaskSyncState();
  resetNotesState();

  if (typeof window === "undefined") return;
  for (const key of PER_ACCOUNT_KEYS) {
    localStorage.removeItem(key);
  }
  for (let i = localStorage.length - 1; i >= 0; i -= 1) {
    const key = localStorage.key(i);
    if (key && PER_ACCOUNT_PREFIXES.some((prefix) => key.startsWith(prefix))) {
      localStorage.removeItem(key);
    }
  }
}
