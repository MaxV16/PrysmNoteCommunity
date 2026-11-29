"use client";

import { useRouter } from "next/navigation";
import { useAuth } from "@/lib/auth-context";
import { useUiModule } from "@/lib/ui-module-registry";
import { SidebarNav } from "@/components/sidebar/SidebarNav";
import { TagList } from "@/components/sidebar/TagList";
import { BrandMark } from "@/components/ui/BrandMark";
import { useStickyBoard } from "@/components/sticky/StickyNoteBoard";
import { useIsMobileOS } from "@/lib/use-is-mobile-os";
import { track } from "@/lib/track";
import { useAppStore } from "@/stores/app-store";
import { useResizablePanel } from "@/hooks/use-resizable-panel";
import type { WorkspaceView } from "@/components/layout/AppShell";

interface SidebarLeftProps {
  collapsed: boolean;
  onToggle: () => void;
  view: WorkspaceView;
  onSelectView: (v: WorkspaceView) => void;
  /**
   * "desktop" renders the permanent column (optionally collapsed to an icon
   * rail). "drawer" fills the slide-in mobile panel: full width, comfortable
   * rows and a close affordance instead of a collapse chevron.
   */
  variant?: "desktop" | "drawer";
}

export function SidebarLeft({
  collapsed,
  onToggle,
  view,
  onSelectView,
  variant = "desktop",
}: SidebarLeftProps) {
  const isDrawer = variant === "drawer";
  const { user, logout } = useAuth();
  const tagsOn = useUiModule("tagList");
  const financeOn = useUiModule("finance");
  const watchlistOn = useUiModule("watchlist");
  const habitsOn = useUiModule("habits");
  const quadrantOn = false;
  const focusOn = false;
  const countdownOn = false;
  const vaultOn = useUiModule("vault");
  const isMobileOS = useIsMobileOS();
  const notesOn = useUiModule("stickyNotes") && !isMobileOS;
  const router = useRouter();
  const { addNoteWithContent } = useStickyBoard();
  const sidebarResize = useResizablePanel({
    panel: "sidebar",
    defaultWidth: 240,
    minWidth: 180,
    maxWidth: 360,
    side: "left",
  });

  const handleLogout = () => {
    logout();
    router.push("/login");
  };

  if (collapsed) {
    return (
      <div className="app-chrome flex h-full w-14 shrink-0 flex-col items-center gap-1 border-r border-border bg-surface py-3">
        <button
          onClick={onToggle}
          aria-label="Expand sidebar"
          className="icon-btn"
          title="Expand sidebar"
        >
          <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><polyline points="15 18 9 12 15 6"/></svg>
        </button>
        <div className="my-1 h-px w-8 bg-border" />
        <div className="flex flex-1 flex-col items-center gap-1">
          <button
            onClick={() => {
              const s = useAppStore.getState();
              s.setNavFilter(null);
              s.setActiveListId(null);
              onSelectView("timeline");
            }}
            aria-label="Timeline"
            className={`icon-btn mt-1 ${view === "timeline" ? "bg-accent/15 text-accent" : ""}`}
            title="Timeline"
          >
            <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round"><line x1="3" y1="6" x2="21" y2="6"/><line x1="3" y1="12" x2="21" y2="12"/><line x1="3" y1="18" x2="21" y2="18"/></svg>
          </button>
          {financeOn && (
            <button
              onClick={() => onSelectView("finance")}
              aria-label="Finance"
              className={`icon-btn ${view === "finance" ? "bg-accent/15 text-accent" : ""}`}
              title="Finance"
            >
              <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><polyline points="22 7 13.5 15.5 8.5 10.5 2 17"/><polyline points="16 7 22 7 22 13"/></svg>
            </button>
          )}
          {watchlistOn && (
            <button
              onClick={() => onSelectView("watchlist")}
              aria-label="Shows & Movies"
              className={`icon-btn ${view === "watchlist" ? "bg-accent/15 text-accent" : ""}`}
              title="Shows & Movies"
            >
              <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><rect x="2" y="4" width="20" height="16" rx="2"/><path d="M7 4v16M17 4v16M2 9h5M2 15h5M17 9h5M17 15h5"/></svg>
            </button>
          )}
          {habitsOn && (
            <button
              onClick={() => onSelectView("habits")}
              aria-label="Habits"
              className={`icon-btn ${view === "habits" ? "bg-accent/15 text-accent" : ""}`}
              title="Habits"
            >
              <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><path d="M22 11.08V12a10 10 0 1 1-5.93-9.14"/><polyline points="22 4 12 14.01 9 11.01"/></svg>
            </button>
          )}
          {quadrantOn && (
            <button
              onClick={() => onSelectView("quadrant")}
              aria-label="Quadrant"
              className={`icon-btn ${view === "quadrant" ? "bg-accent/15 text-accent" : ""}`}
              title="Quadrant View"
            >
              <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><rect x="3" y="3" width="7" height="7" rx="1.5"/><rect x="14" y="3" width="7" height="7" rx="1.5"/><rect x="3" y="14" width="7" height="7" rx="1.5"/><rect x="14" y="14" width="7" height="7" rx="1.5"/></svg>
            </button>
          )}
          {focusOn && (
            <button
              onClick={() => onSelectView("focus")}
              aria-label="Focus Timer"
              className={`icon-btn ${view === "focus" ? "bg-accent/15 text-accent" : ""}`}
              title="Focus Timer"
            >
              <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><circle cx="12" cy="12" r="9"/><polyline points="12 7 12 12 15 14"/></svg>
            </button>
          )}
          {countdownOn && (
            <button
              onClick={() => onSelectView("countdown")}
              aria-label="Countdown"
              className={`icon-btn ${view === "countdown" ? "bg-accent/15 text-accent" : ""}`}
              title="Countdown"
            >
              <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><circle cx="12" cy="12" r="9"/><polyline points="12 7 12 12 14.5 13.5"/></svg>
            </button>
          )}
          {vaultOn && (
            <button
              onClick={() => onSelectView("vault")}
              aria-label="Vault"
              className={`icon-btn ${view === "vault" ? "bg-accent/15 text-accent" : ""}`}
              title="Vault"
            >
              <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><path d="M4 19.5V5a2 2 0 0 1 2-2h9l5 5v11.5a1.5 1.5 0 0 1-1.5 1.5h-13A1.5 1.5 0 0 1 4 19.5Z"/><path d="M14 3v6h6"/></svg>
            </button>
          )}
          {notesOn && (
            <button
              onClick={() => { track("feature_used", { feature: "notes" }); addNoteWithContent("", ""); }}
              aria-label="New note"
              className="icon-btn"
              title="New note"
            >
              <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/><polyline points="14 2 14 8 20 8"/><line x1="12" y1="18" x2="12" y2="12"/><line x1="9" y1="15" x2="15" y2="15"/></svg>
            </button>
          )}
        </div>
        <button
          onClick={handleLogout}
          className="icon-btn"
          title="Log out"
          aria-label="Log out"
        >
          <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><path d="M9 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h4"/><polyline points="16 17 21 12 16 7"/><line x1="21" y1="12" x2="9" y2="12"/></svg>
        </button>
      </div>
    );
  }

  return (
    <div
      className={`app-chrome relative flex h-full min-h-0 shrink-0 flex-col overflow-hidden border-r border-border bg-surface ${
        isDrawer ? "w-full" : sidebarResize.isEnabled ? "" : "w-56 lg:w-60"
      }`}
      style={!isDrawer && sidebarResize.isEnabled ? { width: sidebarResize.width } : undefined}
      data-tour="sidebar"
      data-variant={variant}
    >
      {/* Header */}
      <div className="flex shrink-0 items-center justify-between px-4 py-3">
        <div className="flex min-w-0 items-center gap-2">
          <BrandMark size={28} />
          <div className="min-w-0 leading-tight">
            <h1 className="truncate text-sm font-bold text-primary">Prysm Note</h1>
            <span className="text-[10px] text-muted">Tasks &amp; plans</span>
          </div>
        </div>
        <button
          onClick={onToggle}
          className="icon-btn pointer-coarse:h-11 pointer-coarse:w-11"
          title={isDrawer ? "Close menu" : "Collapse sidebar"}
          aria-label={isDrawer ? "Close menu" : "Collapse sidebar"}
        >
          {isDrawer ? (
            <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><line x1="18" y1="6" x2="6" y2="18"/><line x1="6" y1="6" x2="18" y2="18"/></svg>
          ) : (
            <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><polyline points="15 18 9 12 15 6"/></svg>
          )}
        </button>
      </div>

      {/* Navigation */}
      <div className="min-h-0 flex-1 overflow-y-auto px-2.5 py-3">
        <SidebarNav view={view} onSelectView={onSelectView} financeOn={financeOn} watchlistOn={watchlistOn} habitsOn={habitsOn} quadrantOn={quadrantOn} focusOn={focusOn} countdownOn={countdownOn} vaultOn={vaultOn} />
        {tagsOn && (
          <div className="mt-6">
            <TagList />
          </div>
        )}
      </div>

      {/* Account + appearance */}
      <div className="shrink-0 border-t border-border px-2 py-2">
        {isDrawer ? (
          <>
            {user && (
              <button
                onClick={() => router.push("/settings")}
                title="Account settings"
                className="mb-1 flex w-full items-center gap-2 rounded-lg px-3 py-2 text-xs text-secondary transition-colors hover:bg-hover hover:text-primary"
              >
                <span className="flex h-6 w-6 shrink-0 items-center justify-center rounded-full bg-accent/20 text-xs font-bold text-accent">
                  {(user.display_name || user.email || "U")[0].toUpperCase()}
                </span>
                <span className="min-w-0 flex-1 truncate text-left">{user.display_name || user.email}</span>
              </button>
            )}
            <button
              onClick={handleLogout}
              className="flex w-full items-center gap-2 rounded-lg px-3 py-2.5 text-xs text-secondary transition-colors hover:bg-hover hover:text-primary"
            >
              <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden>
                <path d="M9 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h4"/><polyline points="16 17 21 12 16 7"/><line x1="21" y1="12" x2="9" y2="12"/>
              </svg>
              <span className="flex-1 text-left">Log out</span>
            </button>
          </>
        ) : (
          <div className="flex items-center gap-1">
            {user && (
              <button
                onClick={() => router.push("/settings")}
                title="Account settings"
                className="flex min-w-0 flex-1 items-center gap-2 rounded-lg px-2 py-2 text-xs text-secondary transition-colors hover:bg-hover hover:text-primary"
              >
                <span className="flex h-6 w-6 shrink-0 items-center justify-center rounded-full bg-accent/20 text-xs font-bold text-accent">
                  {(user.display_name || user.email || "U")[0].toUpperCase()}
                </span>
                <span className="min-w-0 flex-1 truncate text-left">{user.display_name || user.email}</span>
              </button>
            )}
            <button
              onClick={handleLogout}
              className="icon-btn shrink-0"
              title="Log out"
              aria-label="Log out"
            >
              <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><path d="M9 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h4"/><polyline points="16 17 21 12 16 7"/><line x1="21" y1="12" x2="9" y2="12"/></svg>
            </button>
          </div>
        )}
      </div>
      <div
        {...sidebarResize.handleProps}
        data-resize-handle="sidebar"
        className={`absolute inset-y-0 right-0 z-20 hidden w-1.5 cursor-col-resize touch-none bg-transparent transition-colors hover:bg-accent/40 ${
          isDrawer ? "" : "sm:block"
        }`}
      />
    </div>
  );
}
