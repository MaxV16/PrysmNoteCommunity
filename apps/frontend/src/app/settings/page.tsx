"use client";

import { useState, useEffect, useCallback, useMemo } from "react";
import { useRouter } from "next/navigation";
import dynamic from "next/dynamic";
import { useAuth } from "@/lib/auth-context";
import { useTheme } from "@/lib/theme-context";
import { useUiScale } from "@/lib/ui-scale-context";
import { useApiKeys } from "@/hooks/useApiKeys";
import { useSubscriptionContext } from "@/lib/subscription-context";
import { TeamList } from "@/components/collaborate/TeamList";
import { ImportPanel } from "@/components/import/ImportPanel";
import { ThemeTokenImport } from "@/components/settings/ThemeTokenImport";
import { VaultSettings } from "@/components/settings/VaultSettings";
import { AppearanceSettings } from "@/components/settings/AppearanceSettings";
import { searchSettings, type SettingsTabId } from "@/lib/settings-search";
import { PasskeysSettings } from "@/components/settings/PasskeysSettings";
import { FinanceSettings } from "@/components/finance/FinanceSettings";
import { McpSettings } from "@/components/mcp/McpSettings";
import { Modal } from "@/components/ui/Modal";
import { WidgetDashboard } from "@/components/widgets/WidgetDashboard";
import { getDesktopBridge, openDesktopWidgets } from "@/lib/desktop-bridge";
import { useNotificationPrefs, subscribeToPush, unsubscribeFromPush, notificationPermission, requestNotificationPermission, notificationsSupported } from "@/lib/notifications";
import { nativeNotificationPermission, nativeNotificationsSupported, requestNativeNotificationPermission } from "@/lib/capbridge";
import { useLocalBool } from "@/lib/use-local-bool";
import { api } from "@/lib/api";
import { savePreference } from "@/lib/preferences";
import { invalidateDatePrefs } from "@/lib/dates";
import { track } from "@/lib/track";
import { useAppStore } from "@/stores/app-store";
import { restartOnboardingTour } from "@/hooks/useOnboardingTour";
import type { ThemeName, ThemeColors, BackgroundPreset } from "@/types/theme";
import { THEMES, FONT_PRESETS, BACKGROUND_PRESETS } from "@/types/theme";
import type { Task } from "@/types/task";

const IMPORT_TASK_FIELDS = new Set([
  "id", "user_id", "parent_task_id", "title", "description", "status",
  "priority", "start_date", "due_date", "start_time", "end_time", "is_all_day", "estimated_minutes",
  "recurrence_rule", "recurrence_end_date", "sort_order", "is_archived",
  "completed_at", "created_at", "updated_at",
]);

// Validate and coerce an imported backup's tasks so arbitrary JSON can't inject
// unknown objects/fields into the store. Returns null when the payload is not a
// valid tasks list; otherwise returns only well-formed tasks.
function sanitizeImportedTasks(value: unknown): Task[] | null {
  if (!Array.isArray(value) || value.length === 0) return null;
  const out: Task[] = [];
  for (const item of value) {
    if (typeof item !== "object" || item === null) continue;
    const rec = item as Record<string, unknown>;
    const id = typeof rec.id === "string" ? rec.id : "";
    const title = typeof rec.title === "string" ? rec.title.trim() : "";
    if (!id || !title) continue;
    const task: Record<string, unknown> = { id, title };
    for (const key of IMPORT_TASK_FIELDS) {
      if (key in rec) task[key] = rec[key];
    }
    out.push(task as unknown as Task);
  }
  return out.length > 0 ? out : null;
}





const THEME_NAMES: ThemeName[] = [...(Object.keys(THEMES) as ThemeName[]), "custom"];

/** Shared settings navigation rail: rendered inline on desktop (md+) and in a
    slide-in drawer on mobile. Selecting a tab closes the drawer. */
function SettingsNav({
  activeTab,
  onSelectTab,
  onBack,
  onLogout,
}: {
  activeTab: SettingsTab;
  onSelectTab: (tab: SettingsTab) => void;
  onBack: () => void;
  onLogout: () => void;
}) {
  const [query, setQuery] = useState("");
  const [activeHit, setActiveHit] = useState(0);
  const hits = useMemo(() => searchSettings(query), [query]);
  const searching = query.trim().length > 0;

  const goTo = (tab: SettingsTabId) => {
    // Search entries can name a tab the current build does not render (the
    // premium tab is stripped from the community build), so only switch to an
    // id that actually exists in the navigation.
    if (!TAB_GROUPS.some((group) => group.tabs.some((item) => item.id === tab))) return;
    onSelectTab(tab as SettingsTab);
    setQuery("");
    setActiveHit(0);
  };

  return (
    <div className="flex h-full flex-col overflow-hidden">
      <div className="flex items-center gap-2.5 border-b border-border px-4 py-4">
        <button
          onClick={onBack}
          className="flex h-9 w-9 items-center justify-center rounded-xl bg-elevated text-sm text-secondary hover:bg-hover hover:text-primary transition-colors"
          aria-label="Back to app"
        >
          <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
            <polyline points="15 18 9 12 15 6" />
          </svg>
        </button>
        <div className="min-w-0">
          <h1 className="text-sm font-bold gradient-text leading-tight">Settings</h1>
          <p className="text-[10px] text-muted">Manage your workspace</p>
        </div>
      </div>
      <div className="border-b border-border px-3 py-2">
        <div className="relative">
          <svg
            aria-hidden
            width="13"
            height="13"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="2"
            strokeLinecap="round"
            className="pointer-events-none absolute left-2.5 top-1/2 -translate-y-1/2 text-muted"
          >
            <circle cx="11" cy="11" r="7" />
            <line x1="16.5" y1="16.5" x2="21" y2="21" />
          </svg>
          <input
            value={query}
            onChange={(e) => {
              setQuery(e.target.value);
              setActiveHit(0);
            }}
            onKeyDown={(e) => {
              if (e.key === "Escape") {
                setQuery("");
                return;
              }
              if (!searching) return;
              if (e.key === "ArrowDown") {
                e.preventDefault();
                setActiveHit((prev) => (hits.length === 0 ? 0 : (prev + 1) % hits.length));
              } else if (e.key === "ArrowUp") {
                e.preventDefault();
                setActiveHit((prev) =>
                  hits.length === 0 ? 0 : (prev - 1 + hits.length) % hits.length
                );
              } else if (e.key === "Enter" && hits[activeHit]) {
                e.preventDefault();
                goTo(hits[activeHit].tab);
              }
            }}
            placeholder="Search settings"
            aria-label="Search settings"
            className="w-full rounded-lg border border-border bg-elevated py-1.5 pl-8 pr-7 text-xs text-primary outline-none transition-colors placeholder:text-muted focus:border-accent"
          />
          {query && (
            <button
              onClick={() => setQuery("")}
              aria-label="Clear search"
              className="absolute right-1 top-1/2 flex h-6 w-6 -translate-y-1/2 items-center justify-center rounded text-muted transition-colors hover:text-primary"
            >
              <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round">
                <line x1="18" y1="6" x2="6" y2="18" />
                <line x1="6" y1="6" x2="18" y2="18" />
              </svg>
            </button>
          )}
        </div>
      </div>
      <nav className="flex-1 overflow-auto p-2">
        {searching ? (
          hits.length === 0 ? (
            <p className="px-2 py-6 text-center text-xs text-muted">
              No setting matches that. Try a word like theme, reminders or vault.
            </p>
          ) : (
            <div className="space-y-0.5" role="listbox" aria-label="Setting results">
              {hits.map((hit, index) => (
                <button
                  key={`${hit.tab}-${hit.title}`}
                  role="option"
                  aria-selected={index === activeHit}
                  onClick={() => goTo(hit.tab)}
                  onMouseEnter={() => setActiveHit(index)}
                  className={`flex w-full flex-col items-start gap-0.5 rounded-lg px-2.5 py-1.5 text-left transition-colors ${
                    index === activeHit ? "bg-hover" : "hover:bg-hover"
                  }`}
                >
                  <span className="text-xs text-primary">{hit.title}</span>
                  <span className="text-[10px] text-muted">{hit.hint}</span>
                </button>
              ))}
            </div>
          )
        ) : (
          TAB_GROUPS.map((group) => (
            <div key={group.label} className="mb-1">
              <p className="text-[10px] uppercase tracking-wider font-semibold text-muted px-2 pt-3 pb-1.5">
                {group.label}
              </p>
              <div className="space-y-0.5">
                {group.tabs.map((tab) => (
                  <button
                    key={tab.id}
                    onClick={() => onSelectTab(tab.id)}
                    className={`sidebar-item w-full ${activeTab === tab.id ? "active" : ""}`}
                  >
                    <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
                      <path d={tab.svg} />
                    </svg>
                    <span>{tab.label}</span>
                  </button>
                ))}
              </div>
            </div>
          ))
        )}
      </nav>
      <div className="border-t border-border p-3">
        <button
          onClick={onLogout}
          className="flex w-full items-center gap-2 rounded-xl px-3 py-2 text-xs text-danger hover:bg-hover transition-colors"
        >
          <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
            <path d="M9 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h4" />
            <polyline points="16 17 21 12 16 7" />
            <line x1="21" y1="12" x2="9" y2="12" />
          </svg>
          Sign Out
        </button>
      </div>
    </div>
  );
}

type SettingsTab =
  | "account"
  | "features"
  | "appearance"
  | "preferences"
  | "integrations"
  | "widgets"
  | "vault"
  | "advanced";

interface TabGroup {
  label: string;
  tabs: { id: SettingsTab; label: string; svg: string }[];
}

const TAB_GROUPS: TabGroup[] = [
  {
    label: "Account",
    tabs: [
      { id: "account", label: "Account", svg: "M20 21v-2a4 4 0 0 0-4-4H8a4 4 0 0 0-4 4v2 M12 3a4 4 0 1 0 0 8 4 4 0 0 0 0-8z" },
    ],
  },
  {
    label: "Customization",
    tabs: [
      { id: "features", label: "Features", svg: "M12 2L2 7l10 5 10-5-10-5z M2 17l10 5 10-5 M2 12l10 5 10-5" },
      { id: "appearance", label: "Appearance", svg: "M3 3h18v18H3z M8.5 8.5a1.5 1.5 0 1 0 0 3 1.5 1.5 0 0 0 0-3z M21 15l-5-5L5 21" },
      { id: "preferences", label: "Preferences", svg: "M18 8A6 6 0 0 0 6 8c0 7-3 9-3 9h18s-3-2-3-9 M13.73 21a2 2 0 0 1-3.46 0" },
    ],
  },
  {
    label: "Integrations & Extras",
    tabs: [
      { id: "integrations", label: "Integrations", svg: "M13 2L3 14h9l-1 8 10-12h-9l1-8z" },
      { id: "vault", label: "Vault", svg: "M4 19.5A2.5 2.5 0 0 1 6.5 17H20 M6.5 2H20v20H6.5A2.5 2.5 0 0 1 4 19.5v-15A2.5 2.5 0 0 1 6.5 2z" },
      { id: "widgets", label: "Widgets", svg: "M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z" },
    ],
  },
  {
    label: "Advanced",
    tabs: [
      { id: "advanced", label: "Advanced", svg: "M12 15a3 3 0 1 0 0-6 3 3 0 0 0 0 6z M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 0 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 0 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 0 1-2.83-2.83l.06-.06A1.65 1.65 0 0 0 4.68 15a1.65 1.65 0 0 0-1.51-1H3a2 2 0 0 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 0 1 2.83-2.83l.06.06A1.65 1.65 0 0 0 9 4.68a1.65 1.65 0 0 0 1-1.51V3a2 2 0 0 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 0 1 2.83 2.83l-.06.06A1.65 1.65 0 0 0 19.4 9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 0 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z" },
    ],
  },
];

const ACCENT_COLORS = [
  "#4C7EFF", "#6C5CE7", "#FF9500", "#22C55E", "#EF4444", "#EC4899",
];

const SHORTCUTS = [
  { key: "Ctrl+F", action: "Search tasks" },
  { key: "Ctrl+N", action: "New task" },
  { key: "Ctrl+B", action: "Toggle sidebar" },
  { key: "Ctrl+Shift+J", action: "Toggle AI panel" },
  { key: "Ctrl+E", action: "Focus AI input" },
  { key: "Escape", action: "Close modal / Deselect task" },
  { key: "Ctrl+S", action: "Save current form" },
  { key: "Ctrl+Shift+T", action: "Toggle theme" },
];

function getLocalKey(provider: string): string | null {
  if (typeof window === "undefined") return null;
  return localStorage.getItem(`prysm_key_${provider}`);
}

function lsGet<T>(key: string, fallback: T): T {
  if (typeof window === "undefined") return fallback;
  try {
    const v = localStorage.getItem(key);
    return v ? (JSON.parse(v) as T) : fallback;
  } catch {
    return fallback;
  }
}

function lsSet(key: string, value: unknown) {
  if (typeof window === "undefined") return;
  localStorage.setItem(key, JSON.stringify(value));
}

function useBoolSetting(key: string, fallback = false): [boolean, (v: boolean) => void] {
  const [v, setV] = useState(() => lsGet<boolean>(key, fallback));
  const set = useCallback(
    (nv: boolean) => {
      setV(nv);
      lsSet(key, nv);
    },
    [key],
  );
  return [v, set];
}

function useStringSetting(key: string, fallback = ""): [string, (v: string) => void] {
  const [v, setV] = useState(() => lsGet<string>(key, fallback));
  const set = useCallback(
    (nv: string) => {
      setV(nv);
      lsSet(key, nv);
    },
    [key],
  );
  return [v, set];
}

function Toggle({ value, onChange, disabled = false }: { value: boolean; onChange: (v: boolean) => void; disabled?: boolean }) {
  return (
    <button
      onClick={() => { if (!disabled) onChange(!value); }}
      disabled={disabled}
      className={`relative w-11 h-6 rounded-full transition-colors ${disabled ? "opacity-50 cursor-not-allowed" : ""}`}
      style={{ backgroundColor: value ? 'var(--accent)' : 'var(--border)' }}
    >
      <span
        className="absolute left-0.5 top-0.5 h-5 w-5 rounded-full bg-[var(--on-gradient)] transition-all"
        style={{ transform: value ? 'translateX(1.25rem)' : 'translateX(0)' }}
      />
    </button>
  );
}

function IntegrationRow({ label, description, connected, onConnect, onDisconnect, meta }: { label: string; description: string; connected: boolean; onConnect: () => void; onDisconnect?: () => void; meta?: string | null }) {
  return (
    <div className="flex items-center justify-between rounded-xl bg-elevated px-4 py-3 border border-border">
      <div className="min-w-0">
        <p className="text-sm text-secondary">{label}</p>
        <p className="text-xs text-muted">{description}</p>
        {meta && <p className="text-[10px] text-accent mt-0.5">{meta}</p>}
      </div>
      {connected ? (
        <div className="flex items-center gap-2">
          <span className="text-[10px] px-2 py-0.5 rounded-full bg-success/10 text-success border border-success/20">Connected</span>
          {onDisconnect && (
            <button onClick={onDisconnect} className="btn bg-elevated border border-border text-xs text-danger px-3 py-1 rounded-xl hover:bg-danger/10">Disconnect</button>
          )}
        </div>
      ) : (
        <button onClick={onConnect} className="btn btn-gradient px-4 py-1.5 text-xs rounded-xl hover:bg-accent-hover">Connect</button>
      )}
    </div>
  );
}

export default function SettingsPage() {
  const { user, loading, logout, refreshSession } = useAuth();
  // Read the ONE provider mounted in the root layout, which is keyed on the
  // authenticated user id. Calling `useSubscription()` bare here returned the
  // free tier for everybody (no auth key means "nothing to fetch"), which is why
  // a paid Team account still saw the upgrade lock on Collaborate.
  const subscription = useSubscriptionContext();
  const { themeName, setThemeName, fontFamily, setFontFamily, background, setBackgroundPreset, setBackgroundImage, clearBackground, customTheme, setCustomTheme } =
    useTheme();
  const router = useRouter();
  const {
    scale,
    setScale,
    resetScale,
    min: scaleMin,
    max: scaleMax,
    step: scaleStep,
    fontScale,
    setFontScale,
    resetFontScale,
    fontMin: fontScaleMin,
    fontMax: fontScaleMax,
    fontStep: fontScaleStep,
  } = useUiScale();
  const { keys, fetchKeys, saveKey, deleteKey, recoverKey, getLocalKey: getApiLocalKey } = useApiKeys();
  const tasks = useAppStore((s) => s.tasks);

  const [activeTab, setActiveTab] = useState<SettingsTab>("account");
  const [mobileNavOpen, setMobileNavOpen] = useState(false);
  const selectTab = (tab: SettingsTab) => {
    setActiveTab(tab);
    setMobileNavOpen(false);
  };
  const [displayName, setDisplayName] = useState(user?.display_name || "");
  const [email, setEmail] = useState(user?.email || "");
  const [profileMsg, setProfileMsg] = useState("");
  const [profileSaving, setProfileSaving] = useState(false);

  const [openaiKey, setOpenaiKey] = useState("");
  const [geminiKey, setGeminiKey] = useState("");
  const [deepseekKey, setDeepseekKey] = useState("");
  const [openrouterKey, setOpenrouterKey] = useState("");
  const [keyMsg, setKeyMsg] = useState("");
  const [keySaving, setKeySaving] = useState<string | null>(null);
  const [testingKey, setTestingKey] = useState<string | null>(null);
  const [keyTestResults, setKeyTestResults] = useState<Record<string, { valid: boolean; error?: string } | null>>({});
  const [deletingAccount, setDeletingAccount] = useState(false);

  const [calendarOn, setCalendarOn] = useBoolSetting("prysm_feature_calendar", true);
  const [kanbanOn, setKanbanOn] = useBoolSetting("prysm_feature_kanban", true);
  const [habitsOn, setHabitsOn] = useBoolSetting("prysm_feature_habits", true);

  const [showToday, setShowToday] = useBoolSetting("prysm_smartlist_today", true);
  const [showNext7, setShowNext7] = useBoolSetting("prysm_smartlist_next7", true);
  const [showAll, setShowAll] = useBoolSetting("prysm_smartlist_all", true);
  const [showCompleted, setShowCompleted] = useBoolSetting("prysm_smartlist_completed", true);

  const { prefs: notifPrefs, update: updateNotifPref } = useNotificationPrefs();
  const rewardsOn = useLocalBool("prysm_rewards", true);
  const setRewards = useCallback((value: boolean) => {
    try {
      localStorage.setItem("prysm_rewards", JSON.stringify(value));
      // Notify same-tab subscribers of useLocalBool (the native storage event
      // only fires in other tabs).
      window.dispatchEvent(new Event("storage"));
    } catch {
      /* storage unavailable */
    }
  }, []);

  const [startDay, setStartDay] = useStringSetting("prysm_start_day", "monday");
  const [timeFormat, setTimeFormat] = useStringSetting("prysm_time_format", "24h");
  const [dateFormat, setDateFormat] = useStringSetting("prysm_date_format", "dd/mm/yyyy");
  const [timezone, setTimezone] = useStringSetting("prysm_tz", Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC");

  // Full IANA timezone list from the runtime (Chrome 99+/Safari 16.4+/Firefox 93+).
  const timezoneOptions = useMemo(() => {
    try {
      const supported = (
        Intl as unknown as { supportedValuesOf?: (k: string) => string[] }
      ).supportedValuesOf?.("timeZone");
      if (Array.isArray(supported) && supported.length > 0) return supported;
    } catch {
      /* fall through to a minimal list */
    }
    return ["UTC"];
  }, []);

  // Timezone changes must persist server-side (so other devices agree) and bust
  // the in-memory date-prefs cache so displayed dates reformat immediately.
  const handleTimezoneChange = useCallback(
    (value: string) => {
      setTimezone(value);
      invalidateDatePrefs();
      void savePreference("prysm_tz", value).catch(() => {});
    },
    [setTimezone]
  );

  const [lastExport, setLastExport] = useStringSetting("prysm_last_export");

  const [notificationStatus, setNotificationStatus] = useState<
    "idle" | "granted" | "denied" | "unsupported"
  >("idle");
  const [isDesktopApp, setIsDesktopApp] = useState(false);
  const [isNativeApp, setIsNativeApp] = useState(false);

  useEffect(() => {
    const desktop = typeof window !== "undefined" && Boolean(window.prysmDesktop?.isDesktop);
    const native = nativeNotificationsSupported();
    setIsDesktopApp(desktop);
    setIsNativeApp(native);
    if (native) {
      let cancelled = false;
      void nativeNotificationPermission().then((status) => {
        if (!cancelled) setNotificationStatus(status === "prompt" ? "idle" : status);
      });
      return () => {
        cancelled = true;
      };
    }
    const perm = notificationPermission();
    if (perm === "granted" || perm === "denied") setNotificationStatus(perm);
    else if (perm === "unsupported") setNotificationStatus("unsupported");
  }, []);

  const [stickyColor, setStickyColor] = useStringSetting("prysm_sticky_color", "#FFD700");
  const [stickyFontSize, setStickyFontSize] = useStringSetting("prysm_sticky_font", "14px");
  const [stickyAutoShow, setStickyAutoShow] = useBoolSetting("prysm_sticky_autoshow", true);

  const [widgetCalendar, setWidgetCalendar] = useBoolSetting("prysm_widget_calendar", true);
  const [widgetTasks, setWidgetTasks] = useBoolSetting("prysm_widget_tasks", true);
  const [widgetHabits, setWidgetHabits] = useBoolSetting("prysm_widget_habits", true);
  const [widgetsOpen, setWidgetsOpen] = useState(false);

  const [editingCustomTheme, setEditingCustomTheme] = useState(false);
  const [customThemeColors, setCustomThemeColors] = useState<ThemeColors>(() => {
    const base = THEMES[themeName] || THEMES.dark;
    const knownKeys = new Set(Object.keys(base.colors));
    return customTheme
      ? Object.fromEntries(Object.entries(customTheme).filter(([k]) => knownKeys.has(k))) as unknown as ThemeColors
      : { ...base.colors };
  });
  const [customFontInput, setCustomFontInput] = useState("");
  const [fontInputOpen, setFontInputOpen] = useState(false);

  const [passwordResetOpen, setPasswordResetOpen] = useState(false);
  const [currentPassword, setCurrentPassword] = useState("");
  const [newPassword, setNewPassword] = useState("");
  const [passwordMsg, setPasswordMsg] = useState("");
  const [passwordSaving, setPasswordSaving] = useState(false);

  const [siriConnected, setSiriConnected] = useState(() => !!lsGet("prysm_integration_siri_url", ""));
  const [inviteEmailCheck, setInviteEmailCheck] = useState("");

  useEffect(() => {
    // Wait for the session check before bouncing: on a full page load `user` is
    // still null (the auth context seeds it from a snapshot, then confirms with
    // /auth/me), and pushing /login immediately would discard the current query
    // string. That is exactly how an OAuth round trip lost its ?code=...&state=...
    // before the Integrations panel could exchange it.
    if (!user) {
      if (loading) return;
      // Send the user back here (with the query string) after signing in, so a
      // deep link such as a returning OAuth callback keeps its ?code=...&state=...
      const here = `${window.location.pathname}${window.location.search}`;
      router.push(`/login?next=${encodeURIComponent(here)}`);
      return;
    }
    fetchKeys();
  }, [user, loading, router, fetchKeys]);

  // Re-hydrate the local cache from the server for any configured provider whose
  // local copy is missing or unreadable (e.g. a fresh tab/session lost the
  // per-session encryption key). Only the caller's own stored keys are returned.
  useEffect(() => {
    if (!user || keys.length === 0) return;
    (async () => {
      for (const k of keys) {
        const local = await getApiLocalKey(k.provider);
        if (!local) {
          await recoverKey(k.provider);
        }
      }
    })();
  }, [user, keys, recoverKey, getApiLocalKey]);

  useEffect(() => {
    if (user) {
      setDisplayName(user.display_name || "");
      setEmail(user.email || "");
    }
  }, [user]);



  // Deep-link from a team invite email: /settings?tab=collaborate&invite=<token>
  const [inviteMsg, setInviteMsg] = useState<string | null>(null);
  useEffect(() => {
    if (typeof window === "undefined") return;
    const token = new URLSearchParams(window.location.search).get("invite");
    if (!token) return;
    setActiveTab("integrations");
    (async () => {
      try {
        await api.post(`/teams/invites/${encodeURIComponent(token)}/accept`);
        setInviteMsg("You've joined the team.");
      } catch (e) {
        setInviteMsg(e instanceof Error ? e.message : "Could not accept the invite.");
      }
      window.history.replaceState({}, "", "/settings?tab=integrations");
    })();
  }, []);


  // Deep-link to the finance settings: /settings?tab=finance
  useEffect(() => {
    if (typeof window === "undefined") return;
    const tab = new URLSearchParams(window.location.search).get("tab");
    if (tab === "finance") setActiveTab("integrations");
  }, []);

  // Deep-link from the marketing AI Connect docs: /settings?tab=mcp
  useEffect(() => {
    if (typeof window === "undefined") return;
    const tab = new URLSearchParams(window.location.search).get("tab");
    if (tab === "mcp") setActiveTab("integrations");
  }, []);

  // Integrations tab: explicit deep-links (including the GitHub sub-views,
  // which have no tab of their own) and the OAuth provider redirect. Every
  // provider returns to /settings?code=...&state=... with no tab, so select
  // Integrations and leave the query string for the Integrations panel to
  // exchange the code on mount.
  useEffect(() => {
    if (typeof window === "undefined") return;
    const params = new URLSearchParams(window.location.search);
    const tab = params.get("tab");
    if (tab === "integrations" || tab === "github-repos" || tab === "github-link") {
      setActiveTab("integrations");
      return;
    }
    if (params.get("code")) setActiveTab("integrations");
  }, []);

  const handleSaveProfile = async () => {
    if (!displayName.trim() && !email.trim()) return;
    setProfileSaving(true);
    try {
      await api.patch("/auth/me", {
        display_name: displayName.trim() || user?.display_name,
        email: email.trim() || user?.email,
      });
      await refreshSession();
      setProfileMsg("Profile updated.");
      setTimeout(() => setProfileMsg(""), 3000);
    } catch {
      setProfileMsg("Failed to update profile.");
    } finally {
      setProfileSaving(false);
    }
  };

  const handleSaveKey = useCallback(
    async (provider: string, key: string) => {
      if (!key.trim()) return;
      setKeySaving(provider);
      try {
        await saveKey(provider, key.trim());
        if (provider === "openai") setOpenaiKey("");
        if (provider === "gemini") setGeminiKey("");
        if (provider === "deepseek") setDeepseekKey("");
        if (provider === "openrouter") setOpenrouterKey("");
        setKeyMsg(`${provider} key saved.`);
        setTimeout(() => setKeyMsg(""), 3000);
      } catch {
        setKeyMsg(`Failed to save ${provider} key.`);
      } finally {
        setKeySaving(null);
      }
    },
    [saveKey],
  );

  const handleTestKey = async (provider: string, key?: string) => {
    setTestingKey(provider);
    setKeyTestResults((prev) => ({ ...prev, [provider]: null }));
    try {
      // Prefer the decrypted locally-cached key so "Test" validates the actual
      // configured key (not the cleared input box). Fall back to the typed key.
      let apiKey = key?.trim() || "";
      if (!apiKey) {
        const local = await getApiLocalKey(provider);
        if (local) apiKey = local;
      }
      if (!apiKey) {
        setKeyTestResults((prev) => ({ ...prev, [provider]: { valid: false, error: "No API key to test" } }));
        return;
      }
      const res = await api.post<{ valid: boolean; error?: string }>("/keys/test", { provider, api_key: apiKey });
      // The backend may return a readable `detail` for provider/validation issues.
      setKeyTestResults((prev) => ({ ...prev, [provider]: res }));
    } catch (e: unknown) {
      setKeyTestResults((prev) => ({ ...prev, [provider]: { valid: false, error: e instanceof Error ? e.message : "Request failed" } }));
    } finally {
      setTestingKey(null);
    }
  };

  const handleDeleteKey = async (id: string, provider: string) => {
    await deleteKey(id, provider);
    setKeyMsg(`${provider} key removed.`);
    setTimeout(() => setKeyMsg(""), 3000);
  };

  const handleDeleteAccount = async () => {
    if (!window.confirm("This permanently deletes your account and all data. Are you sure?"))
      return;
    setDeletingAccount(true);
    try {
      await api.delete("/auth/me");
      logout();
      router.push("/login");
    } catch (e) {
      const msg = e instanceof Error ? e.message : "";
      // The account no longer exists server-side or the session is gone, e.g. a
      // previous delete attempt completed after the request timed out (large
      // accounts used to take minutes). There is nothing left to delete - finish
      // the logout locally instead of blocking the user on an error dialog.
      if (/Not authenticated|Session expired|Invalid token|User not found/i.test(msg)) {
        logout();
        router.push("/login");
        return;
      }
      setDeletingAccount(false);
      alert(`Failed to delete account: ${msg || "Please try again."}`);
    }
  };

  const handleChangePassword = async () => {
    if (!currentPassword.trim() || !newPassword.trim()) return;
    setPasswordSaving(true);
    try {
      await api.post("/auth/change-password", { current_password: currentPassword, new_password: newPassword });
      setPasswordMsg("Password changed successfully.");
      setCurrentPassword("");
      setNewPassword("");
      setTimeout(() => { setPasswordMsg(""); setPasswordResetOpen(false); }, 2000);
    } catch {
      setPasswordMsg("Failed to change password.");
    } finally {
      setPasswordSaving(false);
    }
  };

  const handleExport = () => {
    const data = { tasks, exportedAt: new Date().toISOString() };
    const blob = new Blob([JSON.stringify(data, null, 2)], { type: "application/json" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = `prysm-note-backup-${new Date().toISOString().slice(0, 10)}.json`;
    a.click();
    URL.revokeObjectURL(url);
    const now = new Date().toLocaleString();
    setLastExport(now);
  };

  const handleImport = () => {
    track("feature_used", { feature: "import" });
    const input = document.createElement("input");
    input.type = "file";
    input.accept = ".json";
    input.onchange = async (e) => {
      const file = (e.target as HTMLInputElement).files?.[0];
      if (!file) return;
      try {
        const text = await file.text();
        const data = JSON.parse(text);
        const tasks = sanitizeImportedTasks(data?.tasks);
        if (!tasks) {
          alert("Invalid backup file format.");
          return;
        }
        if (!window.confirm(`Import ${tasks.length} tasks? This will overwrite current data.`)) return;
        const createFields = [
          "title", "description", "status", "priority", "start_date", "due_date",
          "start_time", "end_time", "is_all_day", "estimated_minutes",
          "recurrence_rule", "recurrence_end_date", "is_archived",
        ];
        const payload = tasks.map((task) => {
          const rec = task as unknown as Record<string, unknown>;
          const row: Record<string, unknown> = { title: rec.title };
          for (const key of createFields) {
            if (key in rec && rec[key] !== undefined) row[key] = rec[key];
          }
          return row;
        });
        // Persist the imported rows through the API before clearing the old
        // ones: the previous implementation only patched the Zustand store and
        // reloaded, so the import vanished immediately.
        for (let i = 0; i < payload.length; i += 50) {
          await api.post("/tasks/batch", { tasks: payload.slice(i, i + 50) });
        }
        const existingIds: string[] = [];
        for (let offset = 0; offset < 20000; offset += 200) {
          const page = await api.get<Task[]>(`/tasks/?limit=200&offset=${offset}`);
          if (!Array.isArray(page) || page.length === 0) break;
          for (const task of page) existingIds.push(task.id);
          if (page.length < 200) break;
        }
        for (let i = 0; i < existingIds.length; i += 100) {
          await api.post("/tasks/batch-delete", { task_ids: existingIds.slice(i, i + 100) });
        }
        alert("Import complete! Reloading...");
        window.location.reload();
      } catch {
        alert("Failed to parse backup file.");
      }
    };
    input.click();
  };

  const handleSystemNotifToggle = async (on: boolean) => {
    if (!on) {
      await updateNotifPref({ push_enabled: false });
      if (!isDesktopApp && !isNativeApp) void unsubscribeFromPush();
      return;
    }
    if (isDesktopApp) {
      await updateNotifPref({ push_enabled: true });
      return;
    }
    if (isNativeApp) {
      const ok = await requestNativeNotificationPermission();
      setNotificationStatus(ok ? "granted" : "denied");
      if (!ok) return;
      await updateNotifPref({ push_enabled: true });
      return;
    }
    if (!notificationsSupported()) {
      setNotificationStatus("unsupported");
      return;
    }
    const ok = await requestNotificationPermission();
    setNotificationStatus(ok ? "granted" : "denied");
    if (!ok) return;
    await updateNotifPref({ push_enabled: true });
    void subscribeToPush();
  };

  const handleImageUpload = () => {
    const input = document.createElement("input");
    input.type = "file";
    input.accept = "image/*";
    input.onchange = (e) => {
      const file = (e.target as HTMLInputElement).files?.[0];
      if (!file) return;
      const reader = new FileReader();
      reader.onload = () => {
        setBackgroundImage(reader.result as string);
      };
      reader.readAsDataURL(file);
    };
    input.click();
  };

  const handleConnectSiri = () => {
    lsSet("prysm_integration_siri_url", "prysmnote://");
    setSiriConnected(true);
    alert("Siri Shortcuts URL scheme: prysmnote://\nUse this in the Shortcuts app to deep-link into Prysm Note.");
  };

  const handleDisconnectSiri = () => {
    localStorage.removeItem("prysm_integration_siri_url");
    setSiriConnected(false);
  };

  const handleOpenWidgets = () => {
    // The desktop app opens a real always-on-top widget window, so the widgets
    // stay visible while you work in another app (that is the whole point of a
    // widget). A build without that window, a blocked popup or a plain browser
    // falls back to the in-app dashboard.
    if (getDesktopBridge()) {
      void openDesktopWidgets().then((opened) => {
        if (!opened) setWidgetsOpen(true);
      });
      return;
    }
    const win = window.open('/widgets', 'prysm-widgets', 'width=400,height=600');
    if (!win) setWidgetsOpen(true);
  };

  const statuses = ["backlog", "todo", "in_progress", "done", "cancelled"] as const;
  const statusColors: Record<string, string> = {
    backlog: "var(--text-muted)",
    todo: "var(--accent)",
    in_progress: "var(--warning)",
    done: "var(--success)",
    cancelled: "var(--danger)",
  };
  const totalTasks = tasks.length;
  const doneCount = tasks.filter((t) => t.status === "done").length;
  const activeCount = tasks.filter((t) => t.status !== "done" && t.status !== "cancelled").length;
  const completionRate = activeCount + doneCount > 0 ? Math.round((doneCount / (activeCount + doneCount)) * 100) : 0;
  const now = new Date();
  const weekStart = new Date(now);
  weekStart.setDate(now.getDate() - now.getDay());
  weekStart.setHours(0, 0, 0, 0);
  const tasksThisWeek = tasks.filter((t) => new Date(t.created_at) >= weekStart).length;
  const completedThisWeek = tasks.filter(
    (t) => t.status === "done" && t.completed_at && new Date(t.completed_at) >= weekStart
  ).length;

  if (!user) {
    // A full page load (notably an OAuth return to /settings?code=...) resolves
    // the session asynchronously. Show a spinner instead of an empty full-height
    // div, which read to users as the app "blanking out" after reconnecting.
    return (
      <div className="flex h-dvh items-center justify-center bg-base">
        <div
          className="h-6 w-6 animate-spin rounded-full border-2 border-border border-t-accent"
          role="status"
          aria-label="Loading settings"
        />
      </div>
    );
  }

  const getKeyByProvider = (provider: string) => keys.find((k) => k.provider === provider);

  return (
    <div className="flex min-h-dvh bg-base pt-safe pb-safe pl-safe pr-safe">
      {/* Mobile settings nav: slide-in drawer under md (content keeps full width) */}
      {mobileNavOpen && (
        <div className="fixed inset-0 z-40 md:hidden">
          <div
            className="absolute inset-0 bg-black/40"
            aria-hidden
            onClick={() => setMobileNavOpen(false)}
          />
          <div className="absolute inset-y-0 left-0 flex w-64 flex-col border-r border-border bg-surface pt-safe pb-safe pl-safe slide-in-left">
            <SettingsNav
              activeTab={activeTab}
              onSelectTab={selectTab}
              onBack={() => router.push("/")}
              onLogout={() => {
                logout();
                router.push("/login");
              }}
            />
          </div>
        </div>
      )}

      {/* Desktop settings nav (md+) */}
      <div className="hidden w-56 shrink-0 flex-col overflow-hidden border-r border-border bg-surface md:flex">
        <SettingsNav
          activeTab={activeTab}
          onSelectTab={setActiveTab}
          onBack={() => router.push("/")}
          onLogout={() => {
            logout();
            router.push("/login");
          }}
        />
      </div>

      {/* Content */}
      <div className="flex-1 overflow-auto">
        <div className="mx-auto w-full max-w-4xl space-y-6 p-4 sm:p-6 lg:p-8 fade-in">
          {/* Mobile settings header with a menu button to reopen the drawer */}
          <div className="flex items-center gap-2 md:hidden">
            <button
              onClick={() => setMobileNavOpen(true)}
              className="flex h-9 w-9 shrink-0 items-center justify-center rounded-xl bg-elevated text-secondary transition-colors hover:bg-hover hover:text-primary"
              aria-label="Open settings menu"
            >
              <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><line x1="3" y1="6" x2="21" y2="6"/><line x1="3" y1="12" x2="21" y2="12"/><line x1="3" y1="18" x2="21" y2="18"/></svg>
            </button>
            <div>
              <h1 className="text-sm font-bold gradient-text leading-tight">Settings</h1>
              <p className="text-[10px] text-muted">
                {TAB_GROUPS.flatMap((g) => g.tabs).find((t) => t.id === activeTab)?.label}
              </p>
            </div>
          </div>

          {/* === ACCOUNT === */}
          {activeTab === "account" && (
            <section className="card p-6 space-y-5">
              <div className="flex items-center gap-4">
                <div className="flex h-14 w-14 items-center justify-center rounded-xl bg-accent/15 text-2xl font-bold text-accent "> 
                  {(user.display_name || user.email || "U")[0].toUpperCase()}
                </div>
                <div>
                  <h2 className="text-lg font-bold text-primary">Account</h2>
                  <p className="text-sm text-muted">Your personal account information</p>
                </div>
              </div>
              <div className="space-y-4">
                <div>
                  <label className="mb-1.5 block text-xs font-medium text-secondary">Display Name</label>
                  <input className="input-field" placeholder="Your name" value={displayName} onChange={(e) => setDisplayName(e.target.value)} />
                </div>
                <div>
                  <label className="mb-1.5 block text-xs font-medium text-secondary">Email</label>
                  <input className="input-field" placeholder="you@example.com" type="email" value={email} onChange={(e) => setEmail(e.target.value)} />
                </div>
                <div className="flex items-center gap-3 pt-1">
                  <button onClick={handleSaveProfile} disabled={profileSaving} className="btn btn-primary px-6 py-2 text-sm disabled:opacity-50">
                    {profileSaving ? "Saving..." : "Save Changes"}
                  </button>
                  {profileMsg && (
                    <span className={`text-sm ${profileMsg.includes("Failed") ? "text-danger" : "text-success"}`}>{profileMsg}</span>
                  )}
                </div>
              </div>

              <div className="border-t border-border pt-4 space-y-4">
                <h3 className="text-sm font-semibold text-primary">Security</h3>
                <div className="flex items-center justify-between rounded-xl bg-elevated px-4 py-3 border border-border">
                  <div>
                    <p className="text-sm text-secondary">Password</p>
                    <p className="text-xs text-muted">Change your account password</p>
                  </div>
                  <button onClick={() => setPasswordResetOpen(true)} className="btn btn-gradient px-4 py-1.5 text-xs rounded-xl">Reset Password</button>
                </div>
                <PasskeysSettings />
              </div>

              <div className="border-t border-border pt-4 space-y-4">
                <h3 className="text-sm font-semibold text-primary">Help</h3>
                <div className="flex items-center justify-between rounded-xl bg-elevated px-4 py-3 border border-border">
                  <div>
                    <p className="text-sm text-secondary">Onboarding tour</p>
                    <p className="text-xs text-muted">Replay the guided tour of the workspace</p>
                  </div>
                  <button onClick={() => restartOnboardingTour()} className="btn bg-elevated border border-border text-secondary px-4 py-1.5 text-xs rounded-xl hover:text-primary">Restart tour</button>
                </div>
              </div>

              {passwordResetOpen && (
                <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/50">
                  <div className="card p-6 w-full max-w-md mx-4 space-y-4">
                    <div className="flex items-center justify-between">
                      <h3 className="text-sm font-semibold text-primary">Change Password</h3>
                      <button onClick={() => { setPasswordResetOpen(false); setPasswordMsg(""); }} className="text-sm text-secondary hover:text-primary">
                        <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><line x1="18" y1="6" x2="6" y2="18"/><line x1="6" y1="6" x2="18" y2="18"/></svg>
                      </button>
                    </div>
                    <div>
                      <label className="mb-1.5 block text-xs font-medium text-secondary">Current Password</label>
                      <input type="password" className="input-field" placeholder="Current password" value={currentPassword} onChange={(e) => setCurrentPassword(e.target.value)} />
                    </div>
                    <div>
                      <label className="mb-1.5 block text-xs font-medium text-secondary">New Password</label>
                      <input type="password" className="input-field" placeholder="New password" value={newPassword} onChange={(e) => setNewPassword(e.target.value)} />
                    </div>
                    <div className="flex gap-2">
                      <button onClick={handleChangePassword} disabled={passwordSaving || !currentPassword.trim() || !newPassword.trim()} className="btn btn-primary flex-1 px-4 py-2 text-sm disabled:opacity-50">
                        {passwordSaving ? "Changing..." : "Change Password"}
                      </button>
                      <button onClick={() => { setPasswordResetOpen(false); setPasswordMsg(""); }} className="btn bg-elevated border border-border text-secondary px-4 py-2 text-sm rounded-xl">Cancel</button>
                    </div>
                    {passwordMsg && <p className={`text-sm ${passwordMsg.includes("Failed") ? "text-danger" : "text-success"}`}>{passwordMsg}</p>}
                  </div>
                </div>
              )}
            </section>
          )}


          {/* === FEATURES (core toggles + EE UI modules) === */}
          {activeTab === "features" && (
            <>
              <section className="card p-6 space-y-5">
                <div className="flex items-center gap-4">
                  <div className="flex h-14 w-14 items-center justify-center rounded-xl bg-accent/15 text-2xl "> 
                    <svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--accent)" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
                      <path d="M12 2L2 7l10 5 10-5-10-5z M2 17l10 5 10-5 M2 12l10 5 10-5" />
                    </svg>
                  </div>
                  <div>
                    <h2 className="text-lg font-bold text-primary">Features</h2>
                    <p className="text-sm text-muted">Toggle app modules on or off</p>
                  </div>
                </div>
                <div className="space-y-3">
                  {[
                    { label: "Calendar View", desc: "Timeline and calendar layout", value: calendarOn, set: setCalendarOn },
                    { label: "Kanban Board", desc: "Drag-and-drop board view", value: kanbanOn, set: setKanbanOn },
                    { label: "Habit Tracker", desc: "Daily habit tracking with streaks", value: habitsOn, set: setHabitsOn },
                  ].map((f) => (
                    <div key={f.label} className="flex items-center justify-between rounded-xl bg-elevated px-4 py-3 border border-border">
                      <div>
                        <p className="text-sm text-secondary">{f.label}</p>
                        <p className="text-xs text-muted">{f.desc}</p>
                      </div>
                      <Toggle value={f.value} onChange={f.set} />
                    </div>
                  ))}
                </div>
              </section>
            </>
          )}

          {activeTab === "appearance" && <AppearanceSettings />}

          {/* === SMART LIST === */}
          {activeTab === "features" && (
            <section className="card p-6 space-y-5">
              <div className="flex items-center gap-4">
                <div className="flex h-14 w-14 items-center justify-center rounded-xl bg-accent/15 text-2xl "> 
                  <svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--accent)" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
                    <path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z M14 2v6h6 M16 13H8 M16 17H8 M10 9H8" />
                  </svg>
                </div>
                <div>
                  <h2 className="text-lg font-bold text-primary">Smart List</h2>
                  <p className="text-sm text-muted">Show or hide default lists</p>
                </div>
              </div>
              <div className="space-y-3">
                {[
                  { label: "Today", value: showToday, set: setShowToday },
                  { label: "Next 7 Days", value: showNext7, set: setShowNext7 },
                  { label: "All Tasks", value: showAll, set: setShowAll },
                  { label: "Completed", value: showCompleted, set: setShowCompleted },
                ].map((s) => (
                  <div key={s.label} className="flex items-center justify-between rounded-xl bg-elevated px-4 py-3 border border-border">
                    <span className="text-sm font-medium text-primary">{s.label}</span>
                    <Toggle value={s.value} onChange={s.set} />
                  </div>
                ))}
              </div>
            </section>
          )}

          {/* === NOTIFICATIONS === */}
          {activeTab === "preferences" && (
            <section className="card p-6 space-y-5">
              <div className="flex items-center gap-4">
                <div className="flex h-14 w-14 items-center justify-center rounded-xl bg-accent/15 text-2xl "> 
                  <svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--accent)" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
                    <path d="M18 8A6 6 0 0 0 6 8c0 7-3 9-3 9h18s-3-2-3-9 M13.73 21a2 2 0 0 1-3.46 0" />
                  </svg>
                </div>
                <div>
                  <h2 className="text-lg font-bold text-primary">Notifications</h2>
                  <p className="text-sm text-muted">Manage alerts and reminders</p>
                </div>
              </div>
              <div className="space-y-3">
                <div className="flex items-center justify-between rounded-xl bg-elevated px-4 py-3 border border-border">
                  <div>
                    <p className="text-sm text-secondary">
                      {isDesktopApp
                        ? "Desktop notifications"
                        : isNativeApp
                          ? "Device notifications"
                          : "Browser notifications"}
                    </p>
                    <p className="text-[11px] text-muted">
                      {isDesktopApp
                        ? "Show task reminders as desktop notifications while Prysm Note is running"
                        : notificationStatus === "granted"
                          ? isNativeApp
                            ? "Task reminders appear in your phone's notifications, even when Prysm Note is closed"
                            : "Task reminders appear as system notifications while this browser is open"
                          : notificationStatus === "denied"
                            ? isNativeApp
                              ? "Blocked in your device settings. Allow notifications for Prysm Note to turn these on"
                              : "Blocked in your browser settings. Allow notifications for Prysm Note to turn these on"
                            : notificationStatus === "unsupported"
                              ? "This browser can't show system notifications. On iPhone or iPad, add Prysm Note to your Home Screen first."
                              : isNativeApp
                                ? "Allow notifications to get task reminders on this device"
                                : "Allow notifications to show task reminders on this device"}
                    </p>
                  </div>
                  {isDesktopApp || notificationStatus === "granted" ? (
                    <Toggle
                      value={notifPrefs.push_enabled}
                      onChange={(v) => void handleSystemNotifToggle(v)}
                    />
                  ) : notificationStatus === "idle" ? (
                    <button
                      onClick={() => void handleSystemNotifToggle(true)}
                      className="btn btn-gradient px-4 py-1.5 text-xs rounded-xl"
                    >
                      Enable
                    </button>
                  ) : null}
                </div>
                <div className="flex items-center justify-between rounded-xl bg-elevated px-4 py-3 border border-border">
                  <div>
                    <p className="text-sm text-secondary">In-app Reminders</p>
                    <p className="text-[11px] text-muted">
                      Show reminder cards inside Prysm Note
                    </p>
                  </div>
                  <Toggle
                    value={notifPrefs.inapp_reminders}
                    onChange={(v) => void updateNotifPref({ inapp_reminders: v })}
                  />
                </div>
                {notifPrefs.inapp_reminders && (
                  <div className="flex items-center justify-between rounded-xl bg-elevated px-4 py-3 border border-border">
                    <div>
                      <p className="text-sm text-secondary">Reminder Time</p>
                      <p className="text-[11px] text-muted">Default time for new reminders and the daily card, in your local time</p>
                    </div>
                    <input
                      type="time"
                      className="input-field w-32"
                      value={notifPrefs.reminder_time}
                      onChange={(e) => void updateNotifPref({ reminder_time: e.target.value })}
                      data-testid="reminder-time"
                    />
                  </div>
                )}
                {[
                  { label: "Email Task Reminders (optional)", desc: "Off by default. Email is an extra on top of in-app reminders", value: notifPrefs.email_reminders, set: (v: boolean) => void updateNotifPref({ email_reminders: v }) },
                  { label: "Due Date Alerts (24h)", desc: "Notify 24 hours before due", value: notifPrefs.due_alerts, set: (v: boolean) => void updateNotifPref({ due_alerts: v }) },
                  { label: "Daily Digest Email", desc: "Summary of your tasks each morning", value: notifPrefs.email_digest, set: (v: boolean) => void updateNotifPref({ email_digest: v }) },
                  { label: "Sound Alerts", desc: "Play a ping when a reminder appears", value: notifPrefs.sound, set: (v: boolean) => void updateNotifPref({ sound: v }) },
                  { label: "Completion Animations", desc: "A short confetti burst when you complete a task", value: rewardsOn, set: setRewards },
                ].map((n) => (
                  <div key={n.label} className="flex items-center justify-between rounded-xl bg-elevated px-4 py-3 border border-border">
                    <div>
                      <p className="text-sm text-secondary">{n.label}</p>
                      <p className="text-xs text-muted">{n.desc}</p>
                    </div>
                    <Toggle value={n.value} onChange={n.set} />
                  </div>
                ))}
              </div>
            </section>
          )}

          {/* === DATE & TIME === */}
          {activeTab === "preferences" && (
            <section className="card p-6 space-y-5">
              <div className="flex items-center gap-4">
                <div className="flex h-14 w-14 items-center justify-center rounded-xl bg-accent/15 text-2xl "> 
                  <svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--accent)" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
                    <circle cx="12" cy="12" r="10" /><polyline points="12 6 12 12 16 14" />
                  </svg>
                </div>
                <div>
                  <h2 className="text-lg font-bold text-primary">Date & Time</h2>
                  <p className="text-sm text-muted">Regional formatting preferences</p>
                </div>
              </div>
              <div className="space-y-4">
                <div>
                  <label className="mb-1.5 block text-xs font-medium text-secondary">Week Starts On</label>
                  <select className="input-field" value={startDay} onChange={(e) => { setStartDay(e.target.value); invalidateDatePrefs(); }}>
                    <option value="monday">Monday</option>
                    <option value="sunday">Sunday</option>
                    <option value="saturday">Saturday</option>
                  </select>
                </div>
                <div>
                  <label className="mb-1.5 block text-xs font-medium text-secondary">Time Format</label>
                  <select className="input-field" value={timeFormat} onChange={(e) => { setTimeFormat(e.target.value); invalidateDatePrefs(); }}>
                    <option value="24h">24-hour (14:00)</option>
                    <option value="12h">12-hour (2:00 PM)</option>
                  </select>
                </div>
                <div>
                  <label className="mb-1.5 block text-xs font-medium text-secondary">Date Format</label>
                  <select className="input-field" value={dateFormat} onChange={(e) => { setDateFormat(e.target.value); invalidateDatePrefs(); }}>
                    <option value="dd/mm/yyyy">DD/MM/YYYY</option>
                    <option value="mm/dd/yyyy">MM/DD/YYYY</option>
                    <option value="yyyy-mm-dd">YYYY-MM-DD</option>
                  </select>
                </div>
                <div>
                  <label className="mb-1.5 block text-xs font-medium text-secondary">Timezone</label>
                  <div className="flex items-center gap-2">
                    <select
                      className="input-field flex-1"
                      value={timezone}
                      onChange={(e) => handleTimezoneChange(e.target.value)}
                    >
                      {!timezoneOptions.includes(timezone) && timezone && (
                        <option value={timezone}>{timezone}</option>
                      )}
                      {timezoneOptions.map((tz) => (
                        <option key={tz} value={tz}>{tz}</option>
                      ))}
                    </select>
                    <button
                      type="button"
                      onClick={() => {
                        const detected = Intl.DateTimeFormat().resolvedOptions().timeZone;
                        if (detected) handleTimezoneChange(detected);
                      }}
                      className="btn shrink-0 bg-elevated border border-border px-3 py-2 text-xs text-secondary hover:text-primary"
                      title="Use this device's timezone"
                    >
                      Detect
                    </button>
                  </div>
                  <p className="mt-1 text-[11px] text-muted">
                    Used for due dates, reminders and calendar times.
                  </p>
                </div>
              </div>
            </section>
          )}

          {/* === APPEARANCE === */}
          {activeTab === "preferences" && (
            <section className="card p-6 space-y-6">
              <div className="flex items-center gap-4">
                <div className="flex h-14 w-14 items-center justify-center rounded-xl bg-accent/15 text-2xl "> 
                  <svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--accent)" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
                    <circle cx="12" cy="12" r="5" />
                  </svg>
                </div>
                <div>
                  <h2 className="text-lg font-bold text-primary">Appearance</h2>
                  <p className="text-sm text-muted">Customize your theme, fonts, and colors</p>
                </div>
              </div>

              <h3 className="text-xs font-semibold text-secondary uppercase tracking-wider">Theme</h3>
              <p className="text-xs text-muted">
                Pick a built-in preset, or create your own by editing every color below. You can export a theme to a
                JSON file and import it on another device, and switch back to the defaults at any time.
              </p>
              <div className="grid grid-cols-3 sm:grid-cols-4 md:grid-cols-5 lg:grid-cols-5 gap-2">
                {THEME_NAMES.map((name) => {
                  const isBuiltin = name !== "custom";
                  const active = isBuiltin
                    ? themeName === name
                    : themeName === "custom" && !!customTheme;
                  return (
                    <button
                      key={name}
                      onClick={() => {
                        if (name === "custom") {
                          if (customTheme) setThemeName("custom");
                          else setEditingCustomTheme(true);
                        } else {
                          setThemeName(name);
                          setCustomTheme(null);
                        }
                      }}
                      className={`rounded-xl border-2 p-2.5 text-center transition-all duration-200 ${
                        active ? "border-accent bg-accent/10" : "border-border bg-elevated hover:border-text-muted hover:bg-hover"
                      }`}
                    >
                      <div
                        className="h-6 w-full rounded-lg mb-1.5 shadow-inner"
                        style={{ backgroundColor: isBuiltin ? THEMES[name as keyof typeof THEMES].colors.accent : (customTheme?.accent ?? "#888") }}
                      />
                      <span className={`text-[10px] font-semibold ${active ? "text-accent" : "text-secondary"}`}>
                        {isBuiltin ? THEMES[name as keyof typeof THEMES].label : "Custom"}
                      </span>
                    </button>
                  );
                })}
              </div>

              <button
                onClick={() => {
                  const base = THEMES[themeName === "custom" ? "dark" : themeName] || THEMES.dark;
                  setCustomThemeColors({ ...base.colors });
                  setEditingCustomTheme(true);
                }}
                className="btn btn-gradient px-5 py-2 text-sm rounded-xl"
              >
                + Create Custom Theme
              </button>

              <div className="space-y-2">
                <h4 className="text-xs font-semibold text-secondary uppercase tracking-wider">Set any token</h4>
                <p className="text-xs text-muted">
                  Import a JSON theme that redefines any design token in the app, or export the theme you are
                  using now. This works for every plan.
                </p>
                <ThemeTokenImport />
              </div>

              {editingCustomTheme && (
                <div className="rounded-xl bg-elevated border border-border p-4 space-y-4">
                  <h4 className="text-xs font-semibold text-secondary uppercase tracking-wider">Custom Theme Editor</h4>
                  <div className="grid grid-cols-2 sm:grid-cols-3 gap-3">
                    {Object.keys(customThemeColors).map((key) => {
                      const k = key as keyof ThemeColors;
                      const colorVal = customThemeColors[k] || "";
                      return (
                        <div key={k}>
                          <label className="text-[10px] text-muted block mb-1">{k.replace("accent-hover", "ahover").replace("shadow-sm", "shadowS").replace("shadow-md", "shadowM").replace("shadow-lg", "shadowL").replace("accent-glow", "glow")}</label>
                          <div className="flex items-center gap-1">
                            <input
                              type="color"
                              value={colorVal.startsWith("#") || colorVal.startsWith("rgb") ? (colorVal.startsWith("#") ? colorVal : "#000000") : "#000000"}
                              onChange={(e) => {
                                setCustomThemeColors((prev) => ({ ...prev, [k]: e.target.value }));
                              }}
                              className="w-7 h-7 rounded cursor-pointer border-0 p-0"
                            />
                            <input
                              className="input-field flex-1 text-[10px]"
                              value={customThemeColors[k]}
                              onChange={(e) => {
                                setCustomThemeColors((prev) => ({ ...prev, [k]: e.target.value }));
                              }}
                            />
                          </div>
                        </div>
                      );
                    })}
                  </div>
                  <div className="flex gap-2">
                    <button
                      onClick={() => {
                        setCustomTheme({ ...customThemeColors });
                        setEditingCustomTheme(false);
                      }}
                      className="btn btn-gradient px-5 py-2 text-sm rounded-xl"
                    >
                      Apply Custom Theme
                    </button>
                    <button
                      onClick={() => setEditingCustomTheme(false)}
                      className="btn bg-elevated border border-border text-secondary px-4 py-2 text-sm rounded-xl"
                    >
                      Cancel
                    </button>
                    <button
                      onClick={() => {
                        setCustomThemeColors({ ...THEMES.dark.colors });
                        if (themeName === "custom") setThemeName("dark");
                        setCustomTheme(null);
                      }}
                      className="btn bg-elevated border border-border text-secondary px-4 py-2 text-sm rounded-xl"
                      title="Reset to the default theme colors"
                    >
                      Restore defaults
                    </button>
                  </div>
                </div>
              )}

              <h3 className="text-xs font-semibold text-secondary uppercase tracking-wider pt-2">Font Family</h3>
              <div className="space-y-3">
                <select
                  className="input-field"
                  value={FONT_PRESETS.includes(fontFamily) ? fontFamily : "__custom__"}
                  onChange={(e) => {
                    if (e.target.value === "__custom__") {
                      setFontInputOpen(true);
                    } else {
                      setFontInputOpen(false);
                      setFontFamily(e.target.value);
                    }
                  }}
                >
                  {FONT_PRESETS.map((f) => (
                    <option key={f} value={f}>
                      {f}
                    </option>
                  ))}
                  <option value="__custom__">Custom font...</option>
                </select>
                {fontInputOpen && (
                  <div className="flex gap-2">
                    <input
                      className="input-field flex-1"
                      placeholder="Type any Google Font name..."
                      value={customFontInput}
                      onChange={(e) => setCustomFontInput(e.target.value)}
                    />
                    <button
                      onClick={() => {
                        if (customFontInput.trim()) {
                          setFontFamily(customFontInput.trim());
                          setFontInputOpen(false);
                        }
                      }}
                      className="btn btn-gradient px-4 py-2 text-sm rounded-xl"
                    >
                      Apply
                    </button>
                  </div>
                )}
                <p className="text-[11px] text-muted">
                  Preview:{" "}
                  <span style={{ fontFamily: fontFamily }} className="text-primary">
                    The quick brown fox jumps over the lazy dog.
                  </span>
                </p>
              </div>

              <h3 className="text-xs font-semibold text-secondary uppercase tracking-wider pt-2">Background</h3>
              <div className="grid grid-cols-2 sm:grid-cols-3 md:grid-cols-4 gap-2">
                {BACKGROUND_PRESETS.map((p) => (
                  <button
                    key={p.id}
                    onClick={() => setBackgroundPreset(p)}
                    className={`rounded-xl border-2 p-3 text-center transition-all ${
                      background.value === p.value && background.type !== "image"
                        ? "border-accent bg-accent/10"
                        : "border-border bg-elevated hover:border-text-muted"
                    }`}
                  >
                    <div
                      className="h-10 w-full rounded-lg mb-1"
                      style={p.type === "none" ? { backgroundColor: "var(--bg-base)", border: "1px solid var(--border)" } : { background: p.value, backgroundSize: p.size || "cover" }}
                    />
                    <span className="text-[10px] text-secondary">{p.label}</span>
                  </button>
                ))}
              </div>
              <div className="flex gap-2">
                <button
                  onClick={handleImageUpload}
                  className="btn bg-elevated border border-border text-secondary px-4 py-2 text-xs rounded-xl hover:text-primary"
                >
                  Upload Image
                </button>
                <button
                  onClick={clearBackground}
                  className="btn bg-elevated border border-border text-secondary px-4 py-2 text-xs rounded-xl hover:text-primary"
                >
                  Remove Background
                </button>
              </div>

              <h3 className="text-xs font-semibold text-secondary uppercase tracking-wider pt-2">Interface Size</h3>
              <div className="space-y-3">
                <p className="text-xs text-muted">
                  Use your browser zoom (Ctrl + plus or minus) to scale the whole interface. This slider is a separate,
                  device-only size for the timeline and app text. Smaller fits more on a phone, larger is easier to
                  read. Saved on this device only.
                </p>
                <div className="flex items-center gap-3">
                  <span className="text-[11px] text-muted">A</span>
                  <input
                    type="range"
                    min={scaleMin}
                    max={scaleMax}
                    step={scaleStep}
                    value={scale}
                    onChange={(e) => setScale(parseFloat(e.target.value))}
                    aria-label="Interface size"
                    className="h-1.5 flex-1 cursor-pointer appearance-none rounded-full bg-elevated accent-[var(--accent)]"
                  />
                  <span className="text-lg text-muted">A</span>
                  <span className="w-12 text-right text-xs font-semibold text-primary tabular-nums">
                    {Math.round(scale * 100)}%
                  </span>
                </div>
                <button
                  type="button"
                  onClick={resetScale}
                  className="btn bg-elevated border border-border text-secondary px-4 py-2 text-xs rounded-xl hover:text-primary"
                >
                  Reset to 100%
                </button>
              </div>

              <h3 className="text-xs font-semibold text-secondary uppercase tracking-wider pt-2">Font Size</h3>
              <div className="space-y-3">
                <p className="text-xs text-muted">
                  Scale text on its own, without changing the timeline. Saved on this device only.
                </p>
                <div className="flex items-center gap-3">
                  <span className="text-[11px] text-muted">A</span>
                  <input
                    type="range"
                    min={fontScaleMin}
                    max={fontScaleMax}
                    step={fontScaleStep}
                    value={fontScale}
                    onChange={(e) => setFontScale(parseFloat(e.target.value))}
                    aria-label="Font size"
                    className="h-1.5 flex-1 cursor-pointer appearance-none rounded-full bg-elevated accent-[var(--accent)]"
                  />
                  <span className="text-lg text-muted">A</span>
                  <span className="w-12 text-right text-xs font-semibold text-primary tabular-nums">
                    {Math.round(fontScale * 100)}%
                  </span>
                </div>
                <button
                  type="button"
                  onClick={resetFontScale}
                  className="btn bg-elevated border border-border text-secondary px-4 py-2 text-xs rounded-xl hover:text-primary"
                >
                  Reset to 100%
                </button>
              </div>
            </section>
          )}

          {/* === MORE (Advanced) === */}
          {activeTab === "advanced" && (
            <section className="space-y-5">
              <div className="card p-6 space-y-5">
                <div className="flex items-center gap-4">
                  <div className="flex h-14 w-14 items-center justify-center rounded-xl bg-accent/15 text-2xl "> 
                    <svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--accent)" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
                      <circle cx="12" cy="12" r="3" />
                      <path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 0 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 0 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 0 1-2.83-2.83l.06-.06A1.65 1.65 0 0 0 4.68 15a1.65 1.65 0 0 0-1.51-1H3a2 2 0 0 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 0 1 2.83-2.83l.06.06A1.65 1.65 0 0 0 9 4.68a1.65 1.65 0 0 0 1-1.51V3a2 2 0 0 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 0 1 2.83 2.83l-.06.06A1.65 1.65 0 0 0 19.4 9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 0 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z" />
                    </svg>
                  </div>
                  <div>
                    <h2 className="text-lg font-bold text-primary">More</h2>
                    <p className="text-sm text-muted">Advanced preferences and app behaviors</p>
                  </div>
                </div>
              </div>

              <div className="card p-6 space-y-4">
                <h3 className="text-sm font-semibold text-primary">Cache Management</h3>
                <div className="flex items-center justify-between rounded-xl bg-elevated px-4 py-3 border border-border">
                  <div>
                    <p className="text-sm text-secondary">Clear AI Chat Cache</p>
                    <p className="text-xs text-muted">Remove cached conversations from localStorage</p>
                  </div>
                  <button
                    className="btn px-4 py-2 text-sm bg-elevated border border-border text-secondary hover:bg-hover hover:text-primary transition-colors rounded-xl"
                    onClick={() => {
                      localStorage.removeItem("ai_session_id");
                      localStorage.removeItem("prysm_key_openai");
                      localStorage.removeItem("prysm_key_gemini");
                      localStorage.removeItem("prysm_key_deepseek");
                      localStorage.removeItem("prysm_key_openrouter");
                      alert("Local cache cleared.");
                    }}
                  >
                    Clear Cache
                  </button>
                </div>
              </div>

              <div className="card p-6 space-y-4">
                <h3 className="text-sm font-semibold text-primary">Debug Information</h3>
                <div className="rounded-xl bg-elevated px-4 py-3 border border-border space-y-1 font-mono text-xs text-secondary">
                  <div className="flex justify-between"><span className="text-muted">API Version</span><span>{process.env.NEXT_PUBLIC_GIT_SHA ? process.env.NEXT_PUBLIC_GIT_SHA.slice(0, 7) : "development"}</span></div>
                  <div className="flex justify-between"><span className="text-muted">Environment</span><span>{process.env.NODE_ENV || "development"}</span></div>
                  <div className="flex justify-between"><span className="text-muted">API URL</span><span className="truncate max-w-[200px]">{process.env.NEXT_PUBLIC_API_URL || "http://localhost:8000/api"}</span></div>
                </div>
              </div>

              <div className="rounded-xl bg-danger/5 border border-danger/20 p-4 space-y-3">
                <h3 className="text-sm font-semibold text-danger">Danger Zone</h3>
                <p className="text-xs text-muted leading-relaxed">Permanently delete your account and all associated data. This action cannot be undone.</p>
                <button onClick={handleDeleteAccount} disabled={deletingAccount} className="btn bg-danger/10 border border-danger/30 px-5 py-2 text-sm font-medium text-danger hover:bg-danger/20 hover:border-danger/50 rounded-xl disabled:opacity-50">
                  {deletingAccount ? "Deleting..." : "Delete Account"}
                </button>
              </div>
            </section>
          )}

          {/* === IMPORT === */}
          {activeTab === "advanced" && (
            <>
              <ImportPanel />
              <section className="card p-6 space-y-3">
                <h3 className="text-sm font-semibold text-primary">Data Import/Export</h3>
                <div className="flex items-center justify-between rounded-xl bg-elevated px-4 py-3 border border-border">
                  <div><p className="text-sm text-secondary">Export All Data</p><p className="text-xs text-muted">{lastExport ? `Last export: ${lastExport}` : "Download tasks as JSON"}</p></div>
                  <button onClick={handleExport} className="btn btn-gradient px-4 py-1.5 text-xs rounded-xl">Export</button>
                </div>
                <div className="flex items-center justify-between rounded-xl bg-elevated px-4 py-3 border border-border">
                  <div><p className="text-sm text-secondary">Import Data</p><p className="text-xs text-muted">Restore from backup JSON file</p></div>
                  <button onClick={handleImport} className="btn bg-elevated border border-border text-secondary px-4 py-1.5 text-xs rounded-xl hover:text-primary">Import</button>
                </div>
              </section>
            </>
          )}

          {/* === INTEGRATIONS === */}
          {activeTab === "integrations" && (
            <section className="card p-6 space-y-5">
              <div className="flex items-center gap-4">
                <div className="flex h-14 w-14 items-center justify-center rounded-xl bg-accent/15 text-2xl "> 
                  <svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--accent)" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
                    <path d="M13 2L3 14h9l-1 8 10-12h-9l1-8z" />
                  </svg>
                </div>
                <div>
                  <h2 className="text-lg font-bold text-primary">Integrations</h2>
                  <p className="text-sm text-muted">Connect external services</p>
                </div>
              </div>
              <div className="space-y-3">
                <IntegrationRow label="Siri Shortcuts" description="Deep-link into Prysm Note from Shortcuts" connected={siriConnected} onConnect={handleConnectSiri} onDisconnect={handleDisconnectSiri} />
              </div>
            </section>
          )}

          {/* === FINANCE === */}
          {activeTab === "integrations" && <FinanceSettings />}

          {/* === AI CONNECT (MCP) === */}
          {activeTab === "integrations" && <McpSettings />}

          {/* === COLLABORATE === */}
              {activeTab === "integrations" && (
            <section className="card p-6 space-y-5">
              <div className="flex items-center gap-4">
                <div className="flex h-14 w-14 items-center justify-center rounded-xl bg-accent/15 text-2xl "> 
                  <svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--accent)" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
                    <path d="M17 21v-2a4 4 0 0 0-4-4H5a4 4 0 0 0-4 4v2 M9 3a4 4 0 1 0 0 8 4 4 0 0 0 0-8z M23 21v-2a4 4 0 0 0-3-3.87 M16 3.13a4 4 0 0 1 0 7.75" />
                  </svg>
                </div>
                <div>
                  <h2 className="text-lg font-bold text-primary">Collaborate</h2>
                  <p className="text-sm text-muted">Teams, shared projects and invitations</p>
                </div>
              </div>
              {inviteMsg && (
                <div className="rounded-xl bg-accent/10 border border-accent/30 px-4 py-2.5 text-sm text-accent">{inviteMsg}</div>
              )}
              {subscription.tier === "team" || subscription.tier === "company" ? (
                <>
                  <TeamList />
                </>
              ) : (
                <div className="rounded-xl border border-border bg-elevated px-6 py-10 text-center">
                  <div className="mx-auto mb-3 flex h-12 w-12 items-center justify-center rounded-xl bg-accent/15 text-accent">
                    <svg width="22" height="22" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><rect x="3" y="11" width="18" height="11" rx="2" ry="2"/><path d="M7 11V7a5 5 0 0 1 10 0v4"/></svg>
                  </div>
                  <h3 className="text-base font-semibold text-primary">Teams are a Team plan feature</h3>
                  <p className="mx-auto mt-2 max-w-md text-sm text-secondary">
                    Create teams, invite members and share projects with a Team or Company
                    subscription. Upgrade to unlock collaboration.
                  </p>
                </div>
              )}
            </section>
          )}

          {/* === STICKY NOTE === */}
          {activeTab === "widgets" && (
            <section className="card p-6 space-y-5">
              <div className="flex items-center gap-4">
                <div className="flex h-14 w-14 items-center justify-center rounded-xl bg-accent/15 text-2xl "> 
                  <svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--accent)" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
                    <path d="M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z" />
                  </svg>
                </div>
                <div>
                  <h2 className="text-lg font-bold text-primary">Sticky Note</h2>
                  <p className="text-sm text-muted">Desktop sticky note configuration</p>
                </div>
              </div>
              <div className="space-y-4">
                <div>
                  <label className="mb-1.5 block text-xs font-medium text-secondary">Default Color</label>
                  <div className="flex gap-2">{["#FFD700","#FF6B6B","#4ECDC4","#95E1D3","#F38181","#AA96DA"].map((c) => (
                    <button key={c} onClick={() => setStickyColor(c)} className={`w-8 h-8 rounded-lg transition-all hover:scale-110 ${stickyColor === c ? "ring-2 ring-accent scale-110" : ""}`} style={{ backgroundColor: c }} />
                  ))}</div>
                </div>
                <div>
                  <label className="mb-1.5 block text-xs font-medium text-secondary">Font Size</label>
                  <select className="input-field" value={stickyFontSize} onChange={(e) => setStickyFontSize(e.target.value)}>
                    <option value="12px">12px</option>
                    <option value="14px">14px</option>
                    <option value="16px">16px</option>
                    <option value="18px">18px</option>
                  </select>
                </div>
                <div className="flex items-center justify-between rounded-xl bg-elevated px-4 py-3 border border-border">
                  <div><p className="text-sm text-secondary">Auto-show on Launch</p><p className="text-xs text-muted">Show sticky notes when app opens</p></div>
                  <Toggle value={stickyAutoShow} onChange={setStickyAutoShow} />
                </div>
              </div>
            </section>
          )}

          {/* === WIDGETS === */}
          {activeTab === "widgets" && (
            <section className="card p-6 space-y-5">
              <div className="flex items-center gap-4">
                <div className="flex h-14 w-14 items-center justify-center rounded-xl bg-accent/15 text-2xl "> 
                  <svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--accent)" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
                    <rect x="3" y="3" width="18" height="18" rx="2" />;<line x1="3" y1="9" x2="21" y2="9" />;<line x1="9" y1="3" x2="9" y2="21" />
                  </svg>
                </div>
                <div>
                  <h2 className="text-lg font-bold text-primary">Desktop Widgets</h2>
                  <p className="text-sm text-muted">Choose which widgets to display</p>
                </div>
              </div>
              <div className="space-y-3">
                {[
                  { label: "Calendar Mini-view", desc: "Compact month calendar widget", value: widgetCalendar, set: setWidgetCalendar },
                  { label: "Task Counter", desc: "Quick-glance task count badge", value: widgetTasks, set: setWidgetTasks },
                  { label: "Habit Progress", desc: "Today's habit completion ring", value: widgetHabits, set: setWidgetHabits },
                ].map((w) => (
                  <div key={w.label} className="flex items-center justify-between rounded-xl bg-elevated px-4 py-3 border border-border">
                    <div><p className="text-sm text-secondary">{w.label}</p><p className="text-xs text-muted">{w.desc}</p></div>
                    <Toggle value={w.value} onChange={w.set} />
                  </div>
                ))}
              </div>
              <button onClick={handleOpenWidgets} className="btn btn-gradient px-5 py-2 text-sm rounded-xl w-full">
                Open Widgets
              </button>
            </section>
          )}

          {activeTab === "vault" && <VaultSettings />}

          <Modal isOpen={widgetsOpen} onClose={() => setWidgetsOpen(false)} title="Widgets">
            <WidgetDashboard />
          </Modal>

          {/* === AI KEYS === */}
          {activeTab === "integrations" && (
            <section className="card p-6 space-y-5">
              <div className="flex items-center gap-4">
                <div className="flex h-14 w-14 items-center justify-center rounded-xl bg-accent/15 text-2xl "> 
                  <svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--accent)" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
                    <rect x="3" y="11" width="18" height="11" rx="2" ry="2"/><path d="M7 11V7a5 5 0 0 1 10 0v4"/>
                  </svg>
                </div>
                <div>
                  <h2 className="text-lg font-bold text-primary">AI Provider Keys</h2>
                  <p className="text-sm text-muted">API keys for LLM providers</p>
                </div>
              </div>
              <div className="rounded-xl bg-elevated border border-border p-4 space-y-2 text-xs text-muted leading-relaxed">
                <p className="font-semibold text-secondary text-sm">What happens when you provide your API key?</p>
                <ul className="list-disc list-inside space-y-1 ml-1">
                  <li>Keys are encrypted with <strong className="text-primary">Fernet (AES-128)</strong> before being stored on our servers.</li>
                  <li>Keys are also cached locally in your browser (base64-encoded) for instant, direct-to-LLM AI access.</li>
                  <li>Keys are <strong className="text-primary">only decrypted in-memory</strong> during AI requests - never logged or persisted in plaintext.</li>
                  <li>You can revoke or rotate keys at any time from your provider dashboard.</li>
                </ul>
              </div>
              {keyMsg && (
                <div className="rounded-xl bg-success/10 border border-success/20 px-4 py-2.5 text-sm text-success scale-in">{keyMsg}</div>
              )}
              <div className="space-y-4">
                {[
                  { provider: "openai", label: "OpenAI", placeholder: "sk-..." },
                  { provider: "gemini", label: "Google Gemini", placeholder: "AIza..." },
                  { provider: "deepseek", label: "DeepSeek", placeholder: "sk-..." },
                  { provider: "openrouter", label: "OpenRouter", placeholder: "sk-or-..." },
                ].map(({ provider, label, placeholder }) => (
                  <div key={provider}>
                    <div className="flex items-center justify-between mb-1.5">
                      <label className="text-xs font-semibold text-secondary uppercase tracking-wider">{label}</label>
                      <span className={`text-[10px] px-2 py-0.5 rounded-full ${getLocalKey(provider) ? "bg-success/10 text-success border border-success/20" : "bg-muted/10 text-muted border border-border"}`}>
                        {getLocalKey(provider) ? "Local + Server" : "Server Only"}
                      </span>
                    </div>
                    {getKeyByProvider(provider) ? (
                      <div className="space-y-2">
                      <div className="flex items-center gap-3 rounded-xl bg-elevated px-4 py-2.5 border border-border hover:border-success/30 transition-colors">
                        <span className="flex h-6 w-6 items-center justify-center rounded-full bg-success/20 text-xs">✓</span>
                        <span className="flex-1 text-sm text-success font-medium">Key configured: {getKeyByProvider(provider)?.key_prefix}...</span>
                        <button onClick={() => handleTestKey(provider, provider === "openai" ? openaiKey : provider === "gemini" ? geminiKey : provider === "openrouter" ? openrouterKey : deepseekKey)} disabled={testingKey === provider} className="rounded-lg px-2.5 py-1 text-xs text-secondary hover:bg-hover font-medium transition-colors border border-border">
                          {testingKey === provider ? "Testing..." : "Test"}
                        </button>
                        <button onClick={() => handleDeleteKey(getKeyByProvider(provider)!.id, provider)} className="rounded-lg px-2.5 py-1 text-xs text-danger hover:bg-danger/10 font-medium transition-colors">Remove</button>
                      </div>
                      {keyTestResults[provider] && (
                        <div className={`rounded-lg px-3 py-1.5 text-xs ${keyTestResults[provider]?.valid ? "bg-success/10 text-success" : "bg-danger/10 text-danger"}`}>
                          {keyTestResults[provider]?.valid ? "✓ Key is valid" : `✗ ${keyTestResults[provider]?.error || "Invalid key"}`}
                        </div>
                      )}
                      </div>
                    ) : (
                      <div className="flex gap-2">
                        <input type="password" className="input-field flex-1" placeholder={placeholder}
                          value={provider === "openai" ? openaiKey : provider === "gemini" ? geminiKey : provider === "openrouter" ? openrouterKey : deepseekKey}
                          onChange={(e) => {
                            if (provider === "openai") setOpenaiKey(e.target.value);
                            if (provider === "gemini") setGeminiKey(e.target.value);
                            if (provider === "deepseek") setDeepseekKey(e.target.value);
                            if (provider === "openrouter") setOpenrouterKey(e.target.value);
                          }} />
                        <button onClick={() => handleSaveKey(provider,
                          (provider === "openai" ? openaiKey : provider === "gemini" ? geminiKey : provider === "openrouter" ? openrouterKey : deepseekKey))}
                          disabled={keySaving === provider || !(provider === "openai" ? openaiKey : provider === "gemini" ? geminiKey : provider === "openrouter" ? openrouterKey : deepseekKey).trim()}
                          className="btn btn-primary px-4 text-sm disabled:opacity-50 shrink-0">{keySaving === provider ? "Saving..." : "Save"}</button>
                      </div>
                    )}
                  </div>
                ))}
              </div>
            </section>
          )}

          {/* === SHORTCUTS === */}
          {activeTab === "advanced" && (
            <section className="card p-6 space-y-5">
              <div className="flex items-center gap-4">
                <div className="flex h-14 w-14 items-center justify-center rounded-xl bg-accent/15 text-2xl "> 
                  <svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--accent)" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
                    <path d="M12 8V4 M8 12H4 M12 16v4 M16 12h4 M12 2v2 M12 22v-2 M2 12h2 M22 12h-2" />
                  </svg>
                </div>
                <div>
                  <h2 className="text-lg font-bold text-primary">Keyboard Shortcuts</h2>
                  <p className="text-sm text-muted">Quick reference for power users</p>
                </div>
              </div>
              <div className="space-y-1">
                {SHORTCUTS.map((s) => (
                  <div key={s.key} className="flex items-center justify-between rounded-xl bg-elevated px-4 py-2.5 border border-border">
                    <span className="text-sm text-secondary">{s.action}</span>
                    <kbd className="rounded-lg bg-surface border border-border px-3 py-1 text-xs font-mono text-primary">{s.key}</kbd>
                  </div>
                ))}
              </div>
            </section>
          )}

          {/* === ABOUT === */}
          {activeTab === "advanced" && (
            <section className="card p-6 space-y-5">
              <div className="flex items-center gap-4">
                <div className="flex h-14 w-14 items-center justify-center rounded-xl bg-accent/15 text-2xl "> 
                  <svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--accent)" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
                    <circle cx="12" cy="12" r="10"/><line x1="12" y1="16" x2="12" y2="12"/><line x1="12" y1="8" x2="12.01" y2="8"/>
                  </svg>
                </div>
                <div>
                  <h2 className="text-lg font-bold text-primary">About</h2>
                  <p className="text-sm text-muted">App information</p>
                </div>
              </div>
              <div className="space-y-3">
                <div className="rounded-xl bg-elevated px-4 py-3 border border-border flex justify-between">
                  <span className="text-sm text-secondary">Version</span><span className="text-sm font-mono text-primary">{process.env.NEXT_PUBLIC_GIT_SHA ? process.env.NEXT_PUBLIC_GIT_SHA.slice(0, 7) : "development"}</span>
                </div>
                <div className="rounded-xl bg-elevated px-4 py-3 border border-border flex justify-between">
                  <span className="text-sm text-secondary">License</span><span className="text-sm text-primary">AGPL-3.0 (Community)</span>
                </div>
                <div className="rounded-xl bg-elevated px-4 py-3 border border-border flex justify-between">
                  <span className="text-sm text-secondary">Build</span><span className="text-xs font-mono text-muted">{process.env.NEXT_PUBLIC_GIT_SHA || process.env.NODE_ENV || "development"}</span>
                </div>
              </div>
              <div className="space-y-2 pt-2">
                <a href="/privacy-policy" className="block text-sm text-accent hover:underline">Privacy Policy</a>
                <a href="/terms-of-service" className="block text-sm text-accent hover:underline">Terms of Service</a>
                <a href="https://github.com/MaxV16/PrysmNoteCommunity" className="block text-sm text-accent hover:underline" target="_blank" rel="noopener">GitHub Repository</a>
              </div>
            </section>
          )}

        </div>
      </div>
    </div>
  );
}
