"use client";

import { useState } from "react";
import { useRouter } from "next/navigation";
import type { WorkspaceView } from "@/components/layout/AppShell";
import { Modal } from "@/components/ui/Modal";

type PanelView = Exclude<WorkspaceView, "timeline">;

interface MobileTabBarProps {
  view: WorkspaceView;
  onSelectView: (v: WorkspaceView) => void;
  onOpenAi: () => void;
  /** Called before opening the More sheet so any open mobile overlay closes. */
  onOpenMore?: () => void;
  /** True while the AI drawer is open, so its tab shows the active state. */
  aiOpen?: boolean;
  showFinance: boolean;
  showWatchlist: boolean;
  showHabits: boolean;
  showQuadrant: boolean;
  showFocus: boolean;
  showCountdown: boolean;
  showVault: boolean;
}

function TabButton({
  label,
  active,
  onClick,
  icon,
}: {
  label: string;
  active: boolean;
  onClick: () => void;
  icon: React.ReactNode;
}) {
  return (
    <button
      onClick={onClick}
      aria-label={label}
      aria-current={active ? "page" : undefined}
      className="pointer-coarse:min-h-11 flex min-w-0 flex-1 basis-0 flex-col items-center justify-center gap-0.5 rounded-lg px-0.5 py-1 transition-colors active:bg-hover/60"
    >
      <span
        className={`flex items-center justify-center rounded-full transition-colors ${
          active ? "bg-accent text-[var(--on-gradient)]" : "text-secondary hover:text-primary"
        }`}
        style={{
          width: "calc(1.75rem * var(--ui-scale, 1))",
          height: "calc(1.75rem * var(--ui-scale, 1))",
        }}
      >
        {icon}
      </span>
      <span
        className={`w-full truncate text-center text-[10px] leading-tight ${
          active ? "font-semibold text-accent" : "text-muted"
        }`}
      >
        {label}
      </span>
    </button>
  );
}

const ICONS = {
  today: (
    <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
      <rect x="3" y="4" width="18" height="18" rx="2" />
      <line x1="16" y1="2" x2="16" y2="6" />
      <line x1="8" y1="2" x2="8" y2="6" />
      <line x1="3" y1="10" x2="21" y2="10" />
    </svg>
  ),
  chat: (
    <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
      <path d="M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z" />
    </svg>
  ),
  more: (
    <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
      <circle cx="5" cy="12" r="1.6" fill="currentColor" stroke="none" />
      <circle cx="12" cy="12" r="1.6" fill="currentColor" stroke="none" />
      <circle cx="19" cy="12" r="1.6" fill="currentColor" stroke="none" />
    </svg>
  ),
  habits: (
    <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
      <path d="M22 11.08V12a10 10 0 1 1-5.93-9.14" />
      <polyline points="22 4 12 14.01 9 11.01" />
    </svg>
  ),
  quadrant: (
    <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
      <rect x="3" y="3" width="7" height="7" rx="1.5" />
      <rect x="14" y="3" width="7" height="7" rx="1.5" />
      <rect x="3" y="14" width="7" height="7" rx="1.5" />
      <rect x="14" y="14" width="7" height="7" rx="1.5" />
    </svg>
  ),
  focus: (
    <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
      <circle cx="12" cy="12" r="9" />
      <polyline points="12 7 12 12 15 14" />
    </svg>
  ),
  countdown: (
    <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
      <circle cx="12" cy="12" r="9" />
      <polyline points="12 7 12 12 14.5 13.5" />
    </svg>
  ),
  finance: (
    <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
      <line x1="12" y1="1" x2="12" y2="23" />
      <path d="M17 5H9.5a3.5 3.5 0 0 0 0 7h5a3.5 3.5 0 0 1 0 7H6" />
    </svg>
  ),
  watchlist: (
    <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
      <rect x="2" y="4" width="20" height="16" rx="2" />
      <path d="M7 4v16M17 4v16M2 9h5M2 15h5M17 9h5M17 15h5" />
    </svg>
  ),
  vault: (
    <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
      <path d="M4 19.5V5a2 2 0 0 1 2-2h9l5 5v11.5a1.5 1.5 0 0 1-1.5 1.5h-13A1.5 1.5 0 0 1 4 19.5Z" />
      <path d="M14 3v6h6" />
    </svg>
  ),
};

const WORKSPACE_VIEWS: PanelView[] = [
  "habits",
  "quadrant",
  "focus",
  "countdown",
  "finance",
  "watchlist",
  "vault",
];

/**
 * Mobile bottom navigation (rendered by AppShell on small screens only).
 * Four fixed slots - Today / Chat / Capture / More - so nothing is clipped on a
 * phone. The less-used workspaces (Habits, Quadrant, Focus, Countdown, Finance,
 * Watchlist) live behind the More sheet and appear only when their module is
 * enabled. The Capture slot is the prominent mic entry to the voice diary.
 */
export function MobileTabBar({ view, aiOpen, onSelectView, onOpenAi, onOpenMore, showFinance, showWatchlist, showHabits, showQuadrant, showFocus, showCountdown, showVault }: MobileTabBarProps) {
  const router = useRouter();
  const [moreOpen, setMoreOpen] = useState(false);

  const enabled: Record<WorkspaceView, boolean> = {
    timeline: true,
    habits: Boolean(showHabits),
    quadrant: Boolean(showQuadrant),
    focus: Boolean(showFocus),
    countdown: Boolean(showCountdown),
    finance: Boolean(showFinance),
    watchlist: Boolean(showWatchlist),
    vault: Boolean(showVault),
  };
  const entries = WORKSPACE_VIEWS.filter((v) => enabled[v]);
  const workspaceActive = WORKSPACE_VIEWS.includes(view as PanelView);

  const selectWorkspace = (v: PanelView) => {
    setMoreOpen(false);
    onSelectView(v);
  };

  return (
    <>
      <nav
        data-testid="mobile-tab-bar"
        className="mobile-isle pointer-events-auto flex w-full max-w-md touch-manipulation items-center gap-0.5 rounded-full border border-border bg-surface p-1 shadow-lg"
        style={{ width: "min(100%, calc(22rem * var(--ui-scale, 1)))" }}
        aria-label="Primary"
      >
        <TabButton
          label="Today"
          active={view === "timeline" && !aiOpen && !moreOpen}
          onClick={() => {
            setMoreOpen(false);
            onSelectView("timeline");
          }}
          icon={ICONS.today}
        />
        <TabButton
          label="Chat"
          active={Boolean(aiOpen) && !moreOpen}
          onClick={() => {
            setMoreOpen(false);
            onOpenAi();
          }}
          icon={ICONS.chat}
        />
        <TabButton
          label="More"
          active={(workspaceActive || moreOpen) && !aiOpen}
          onClick={() => {
            onOpenMore?.();
            setMoreOpen(true);
          }}
          icon={ICONS.more}
        />
      </nav>

      <Modal isOpen={moreOpen} onClose={() => setMoreOpen(false)} title="More">
        <div className="space-y-1">
          {entries.length === 0 ? (
            <p className="px-1 py-2 text-sm text-secondary">No extra workspaces are enabled.</p>
          ) : (
            <>
              <p className="px-1 pb-1 text-[10px] font-semibold uppercase tracking-wider text-muted">
                Workspaces
              </p>
              {entries.map((v) => {
                const isActive = view === v;
                return (
                  <button
                    key={v}
                    onClick={() => selectWorkspace(v)}
                    aria-current={isActive ? "page" : undefined}
                    className={`pointer-coarse:min-h-11 flex w-full items-center gap-3 rounded-xl px-3 py-3 text-sm transition-colors ${
                      isActive ? "bg-accent/10 font-semibold text-accent" : "text-primary hover:bg-hover"
                    }`}
                  >
                    <span className="flex h-8 w-8 shrink-0 items-center justify-center rounded-full bg-elevated text-secondary">
                      {ICONS[v]}
                    </span>
                    <span className="flex-1 text-left">
                      {v === "watchlist" ? "Shows & Movies" : v.charAt(0).toUpperCase() + v.slice(1)}
                    </span>
                    {isActive ? (
                      <span className="text-accent" aria-hidden>
                        <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.5" strokeLinecap="round" strokeLinejoin="round">
                          <polyline points="20 6 9 17 4 12" />
                        </svg>
                      </span>
                    ) : null}
                  </button>
                );
              })}
            </>
          )}
        </div>
        <div className="mt-2 space-y-1 border-t border-border pt-2">
          <p className="px-1 pb-1 text-[10px] font-semibold uppercase tracking-wider text-muted">
            Account
          </p>
          <button
            onClick={() => {
              setMoreOpen(false);
              router.push("/settings");
            }}
            className="pointer-coarse:min-h-11 flex w-full items-center gap-3 rounded-xl px-3 py-3 text-sm text-primary transition-colors hover:bg-hover"
          >
            <span className="flex h-8 w-8 shrink-0 items-center justify-center rounded-full bg-elevated text-secondary">
              <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
                <circle cx="12" cy="12" r="3" />
                <path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 0 1 0 2.83 2 2 0 0 1-2.83 0l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 0 1-2 2 2 2 0 0 1-2-2v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 0 1-2.83 0 2 2 0 0 1 0-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 0 1-2-2 2 2 0 0 1 2-2h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 0 1 0-2.83 2 2 0 0 1 2.83 0l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 0 1 2-2 2 2 0 0 1 2 2v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 0 1 2.83 0 2 2 0 0 1 0 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 0 1 2 2 2 2 0 0 1-2 2h-.09a1.65 1.65 0 0 0-1.51 1z" />
              </svg>
            </span>
            <span className="flex-1 text-left">Settings</span>
          </button>
        </div>
      </Modal>
    </>
  );
}
