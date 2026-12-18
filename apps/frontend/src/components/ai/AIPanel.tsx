"use client";

import { useState, useEffect, useCallback, useRef } from "react";
import dynamic from "next/dynamic";
import { useAIChat } from "@/hooks/useAIChat";
import { ChatMessage } from "./ChatMessage";
import { AIHeader } from "./AIHeader";
import { AIHistory, type HistoryServerSession, type HistoryLocalSession } from "./AIHistory";
import { AIEmptyState } from "./AIEmptyState";
import { AIComposer } from "./AIComposer";
import { useAppStore } from "@/stores/app-store";
import { getItem, setItem } from "@/lib/local-storage";
import { decryptString } from "@/lib/crypto-utils";
import { useApiKeys } from "@/hooks/useApiKeys";
import { api } from "@/lib/api";
import { track } from "@/lib/track";
import type { WorkspaceView } from "@/components/layout/AppShell";


const PROVIDERS = [
  { value: "openai", label: "OpenAI" },
  { value: "gemini", label: "Gemini" },
  { value: "deepseek", label: "DeepSeek" },
  { value: "openrouter", label: "OpenRouter" },
];

interface AIEntitlement {
  mode: "byok" | "prysmai" | "none";
  allowance: number;
  used: number;
  remaining: number | null;
  blocked: boolean;
}

const CHAT_HISTORY_KEY = "prysm_ai_chat_history";
const ACTIVE_CHAT_KEY = "prysm_ai_active_chat";
const UPSELL_DISMISS_KEY = "prysm_ai_upsell_dismissed_at";
const UPSELL_DISMISS_MS = 14 * 24 * 60 * 60 * 1000;
const PRYSMAI_NUDGE_DISMISS_KEY = "prysm_ai_prysmai_nudge_dismissed_at";
const PRYSMAI_NUDGE_DISMISS_MS = 30 * 24 * 60 * 60 * 1000;

const AI_EXAMPLE_PROMPTS = [
  "Plan my week from a quick brain dump",
  "What should I focus on today?",
  "Move everything I missed to tomorrow",
];

interface ChatPanelProps {
  onClose: () => void;
  view?: WorkspaceView;
}

interface ChatSession {
  id: string;
  title: string;
  messages: any[];
  timestamp: string;
}

function saveMessages(messages: any[]) {
  setItem(ACTIVE_CHAT_KEY, messages);
}

function loadMessages(): any[] {
  return getItem<any[]>(ACTIVE_CHAT_KEY, []);
}

function loadChatHistory(): ChatSession[] {
  return getItem<ChatSession[]>(CHAT_HISTORY_KEY, []);
}

function saveChatHistory(sessions: ChatSession[]) {
  setItem(CHAT_HISTORY_KEY, sessions);
}

function activeSessionId(): string | null {
  if (typeof window === "undefined") return null;
  return localStorage.getItem("ai_session_id");
}

export function AIPanel({ onClose, view }: ChatPanelProps) {
  const { chatMessages, sendMessage, isLoading, backgroundWorking, turnPhase, abort, answerNow, undoLastAction, hasUndo, loadSession, newChat, clearActiveSession, fetchSessions, usageTokens } = useAIChat();
  const [chatHistory, setChatHistory] = useState<ChatSession[]>([]);
  const [serverSessions, setServerSessions] = useState<HistoryServerSession[]>([]);
  const [historyOpen, setHistoryOpen] = useState(false);
  const [hasLoaded, setHasLoaded] = useState(false);
  const [currentSessionId, setCurrentSessionId] = useState<string | null>(null);
  const { keys, fetchKeys } = useApiKeys();

  const LAST_PROVIDER_KEY = "prysm_last_provider";
  const configuredProviders = keys.map((k) => k.provider);

  const [provider, setProvider] = useState("openai");
  const [entitlement, setEntitlement] = useState<AIEntitlement | null>(null);
  const insertRef = useRef<(text: string) => void>(() => {});

  useEffect(() => {
    api.get<AIEntitlement>("/ai/entitlement").then(setEntitlement).catch(() => {});
  }, []);

  const allProviders = entitlement?.mode === "prysmai"
    ? [{ value: "prysmai", label: "Prysm AI" }, ...PROVIDERS]
    : PROVIDERS;

  useEffect(() => {
    (async () => {
      if (typeof window === "undefined") return;
      const currentKeys = await fetchKeys();
      const configured = new Set(currentKeys.map((k) => k.provider));
      if (entitlement?.mode === "prysmai") {
        setProvider("prysmai");
        return;
      }
      const last = localStorage.getItem(LAST_PROVIDER_KEY);
      if (last && configured.has(last)) {
        setProvider(last);
        return;
      }
      const firstConfigured = PROVIDERS.find((p) => configured.has(p.value));
      if (firstConfigured) {
        setProvider(firstConfigured.value);
        return;
      }
      for (const p of PROVIDERS) {
        const encrypted = localStorage.getItem(`prysm_key_${p.value}`);
        if (encrypted) {
          const decrypted = await decryptString(encrypted);
          if (decrypted) {
            setProvider(p.value);
            return;
          }
        }
      }
      setProvider("openai");
    })();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [entitlement]);

  useEffect(() => {
    localStorage.setItem(LAST_PROVIDER_KEY, provider);
  }, [provider]);

  useEffect(() => {
    if (!hasLoaded) {
      setChatHistory(loadChatHistory());
      setCurrentSessionId(activeSessionId());
      setHasLoaded(true);
    }
  }, [hasLoaded]);

  const messagesRef = useRef(chatMessages);
  messagesRef.current = chatMessages;

  useEffect(() => {
    if (hasLoaded && chatMessages.length > 0) {
      // Never persist a streamed-but-aborted empty assistant bubble: only
      // messages with content reach the local active-chat cache.
      const payload = chatMessages.filter((m) => m.content);
      // This effect runs on every streamed token, and JSON.stringify + a
      // synchronous localStorage write of a long transcript blocks the main
      // thread. Coalesce the writes; the unmount/pagehide flush below saves the
      // final state so a reload or panel close loses nothing.
      const timer = window.setTimeout(() => saveMessages(payload), 750);
      return () => window.clearTimeout(timer);
    }
  }, [chatMessages, hasLoaded]);

  useEffect(() => {
    const flush = () => saveMessages(messagesRef.current.filter((m) => m.content));
    window.addEventListener("pagehide", flush);
    return () => {
      window.removeEventListener("pagehide", flush);
      flush();
    };
  }, []);

  useEffect(() => {
    const handler = (e: Event) => {
      const detail = (e as CustomEvent).detail;
      if (detail) {
        const store = useAppStore.getState();
        const context: Record<string, unknown> = {};
        if (detail.taskId) {
          const task = store.tasks.find((t) => t.id === detail.taskId);
          if (task) {
            context.focused_task = { title: task.title, description: task.description };
          }
        }
        if (store.navFilter) context.view_filter = store.navFilter;
        const message = detail.prompt || ("Break down: " + detail.title);
        sendMessage(message, provider, Object.keys(context).length > 0 ? context : undefined);
      }
    };
    window.addEventListener("prysm-ai-suggest", handler);
    return () => window.removeEventListener("prysm-ai-suggest", handler);
  }, [sendMessage, provider]);

  const handleNewChat = () => {
    // Clear the transcript and close the history drawer FIRST: a slow or
    // failing `newChat()` used to leave the old conversation (and the drawer)
    // on screen, which reads as an unresponsive button.
    saveMessages([]);
    setCurrentSessionId(null);
    setHistoryOpen(false);
    void Promise.resolve(newChat()).catch(() => {});
  };

  const handleClearCurrent = async () => {
    await clearActiveSession();
    saveMessages([]);
    setCurrentSessionId(null);
  };

  const handleLoadServerSession = async (sessionId: string) => {
    await loadSession(sessionId);
    setCurrentSessionId(sessionId);
    setHistoryOpen(false);
  };

  const handleLoadLocalSession = (session: ChatSession) => {
    const store = useAppStore.getState();
    store.setChatMessages(session.messages);
    saveMessages(session.messages);
    setCurrentSessionId(null);
    setHistoryOpen(false);
  };

  const handleDeleteLocalSession = (id: string) => {
    const updated = chatHistory.filter((s) => s.id !== id);
    setChatHistory(updated);
    saveChatHistory(updated);
  };

  const handleDeleteServerSession = async (sessionId: string) => {
    try {
      await api.delete(`/ai/sessions/${sessionId}`);
      setServerSessions((prev) => prev.filter((s) => s.session_id !== sessionId));
    } catch {
      // Non-fatal: leave the item in place.
    }
  };

  useEffect(() => {
    if (historyOpen) {
      fetchSessions().then((sessions) =>
        setServerSessions(
          sessions.map((s) => ({
            session_id: s.session_id,
            title: s.title,
            message_count: s.message_count,
            last_message_at: s.last_message_at,
            summary: s.summary,
          }))
        )
      );
    }
  }, [historyOpen, fetchSessions]);

  const handleSend = useCallback((message: string) => {
    const store = useAppStore.getState();
    const context: Record<string, unknown> = {};
    if (store.navFilter) context.view_filter = store.navFilter;
    if (view === "finance") context.active_view = "finance";
    if (store.activeListId && store.lists.length > 0) {
      const activeList = store.lists.find((l) => l.id === store.activeListId);
      if (activeList) context.active_list = { id: activeList.id, name: activeList.name };
    }
    sendMessage(message, provider, Object.keys(context).length > 0 ? context : undefined);
  }, [sendMessage, provider, view]);

  const providerOptions = allProviders.map((p) => ({
    value: p.value,
    label: p.label,
    configured: p.value === "prysmai" ? true : configuredProviders.includes(p.value),
  }));

  const localHistory: HistoryLocalSession[] = chatHistory.map((s) => ({
    id: s.id,
    title: s.title,
    timestamp: s.timestamp,
  }));

  // A free or lapsed account keeps BYOK access (mode "byok"), so AI is usable
  // with the user's own key. "none" only appears on an entitlement lookup
  // failure, where we show the value-first upsell instead of a hard lock. The
  // community build has no gate and always sees BYOK.
  const aiLocked = entitlement?.mode === "none";
  const [upsellDismissed, setUpsellDismissed] = useState(false);
  const [upsellExpanded, setUpsellExpanded] = useState(false);
  const upsellShownRef = useRef(false);

  // Non-blocking PrysmAI nudge for BYOK users (free or pay-as-you-go): keep the
  // own-key path working, but offer the hosted plan.
  const [prysmaiNudgeDismissed, setPrysmaiNudgeDismissed] = useState(false);

  useEffect(() => {
    if (typeof window === "undefined") return;
    try {
      const raw = localStorage.getItem(PRYSMAI_NUDGE_DISMISS_KEY);
      const ts = raw ? Number(raw) : 0;
      if (Number.isFinite(ts) && ts > 0 && Date.now() - ts < PRYSMAI_NUDGE_DISMISS_MS) {
        setPrysmaiNudgeDismissed(true);
      }
    } catch {
      /* storage unavailable: treat as not dismissed */
    }
  }, []);

  const dismissPrysmaiNudge = useCallback(() => {
    setPrysmaiNudgeDismissed(true);
    try {
      localStorage.setItem(PRYSMAI_NUDGE_DISMISS_KEY, String(Date.now()));
    } catch {
      /* storage unavailable: keep the in-memory choice */
    }
  }, []);

  useEffect(() => {
    if (typeof window === "undefined") return;
    try {
      const raw = localStorage.getItem(UPSELL_DISMISS_KEY);
      const ts = raw ? Number(raw) : 0;
      if (Number.isFinite(ts) && ts > 0 && Date.now() - ts < UPSELL_DISMISS_MS) {
        setUpsellDismissed(true);
      }
    } catch {
      /* storage unavailable: treat as not dismissed */
    }
  }, []);

  useEffect(() => {
    if (!aiLocked || upsellDismissed || upsellShownRef.current) return;
    upsellShownRef.current = true;
    track("trial_prompt_shown");
  }, [aiLocked, upsellDismissed]);

  const dismissUpsell = useCallback(() => {
    setUpsellDismissed(true);
    setUpsellExpanded(false);
    try {
      localStorage.setItem(UPSELL_DISMISS_KEY, String(Date.now()));
    } catch {
      /* storage unavailable: keep the in-memory choice */
    }
  }, []);

  const upsellCta = (
    <a
      href="/settings?tab=premium"
      onClick={() => track("upgrade_clicked", { source: "ai_panel", variant: "trial" })}
      className="rounded-xl btn btn-gradient px-5 py-2.5 text-xs font-semibold shadow-glow"
    >
      Start 14-day free trial
    </a>
  );

  return (
    <div className="relative flex h-full min-h-0 flex-col overflow-hidden bg-surface">
      <AIHeader
        provider={provider}
        onProviderChange={setProvider}
        providers={providerOptions}
        onNewChat={handleNewChat}
        onHistoryToggle={() => setHistoryOpen((v) => !v)}
        historyOpen={historyOpen}
        onClose={onClose}
      />

      {entitlement?.mode === "byok" && !prysmaiNudgeDismissed && (
        <div className="flex items-center gap-2 border-b border-border bg-accent/5 px-3 py-1.5">
          <svg className="shrink-0 text-accent" width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><polygon points="12 2 15.09 8.26 22 9.27 17 14.14 18.18 21.02 12 17.77 5.82 21.02 7 14.14 2 9.27 8.91 8.26 12 2"/></svg>
          <p className="min-w-0 flex-1 text-[11px] text-secondary">
            Want hosted PrysmAI? Start the 14-day free trial. Your own key works on any plan.
          </p>
          <a
            href="/settings?tab=premium"
            onClick={() => track("upgrade_clicked", { source: "ai_panel", variant: "prysmai_nudge" })}
            className="shrink-0 text-[11px] font-semibold text-accent hover:text-accent-hover"
          >
            Try free
          </a>
          <button
            type="button"
            aria-label="Dismiss"
            onClick={dismissPrysmaiNudge}
            className="shrink-0 rounded p-0.5 text-muted hover:text-primary"
          >
            <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><line x1="18" y1="6" x2="6" y2="18"/><line x1="6" y1="6" x2="18" y2="18"/></svg>
          </button>
        </div>
      )}

      <AIHistory
        open={historyOpen}
        onClose={() => setHistoryOpen(false)}
        serverSessions={serverSessions}
        localSessions={localHistory}
        activeSessionId={currentSessionId}
        onLoadServer={handleLoadServerSession}
        onLoadLocal={(id) => {
          const s = chatHistory.find((h) => h.id === id);
          if (s) handleLoadLocalSession(s);
        }}
        onDeleteServer={handleDeleteServerSession}
        onDeleteLocal={handleDeleteLocalSession}
        onNewChat={handleNewChat}
        onClearCurrent={handleClearCurrent}
      />

      {aiLocked ? (
        upsellDismissed && !upsellExpanded ? (
          <div className="flex min-h-0 flex-1 flex-col items-center justify-center px-4 sm:px-6">
            <div className="flex w-full max-w-sm items-center gap-3 rounded-xl border border-border bg-elevated px-4 py-3">
              <div className="gradient-bg flex h-9 w-9 shrink-0 items-center justify-center rounded-lg text-[var(--on-gradient)]">
                <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><polygon points="12 2 15.09 8.26 22 9.27 17 14.14 18.18 21.02 12 17.77 5.82 21.02 7 14.14 2 9.27 8.91 8.26 12 2"/></svg>
              </div>
              <div className="min-w-0 flex-1">
                <p className="text-xs font-semibold text-primary">AI chat is on paid plans</p>
                <p className="text-[11px] text-muted">Unlock PrysmAI or your own key.</p>
              </div>
              <button
                type="button"
                onClick={() => setUpsellExpanded(true)}
                className="shrink-0 text-[11px] font-semibold text-accent hover:text-accent-hover"
              >
                See how
              </button>
            </div>
          </div>
        ) : (
          <div className="flex min-h-0 flex-1 flex-col items-center justify-center px-4 text-center sm:px-6">
            <div className="gradient-bg flex h-14 w-14 items-center justify-center rounded-xl text-2xl">
              <svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--on-gradient)" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><polygon points="12 2 15.09 8.26 22 9.27 17 14.14 18.18 21.02 12 17.77 5.82 21.02 7 14.14 2 9.27 8.91 8.26 12 2"/></svg>
            </div>
            <p className="mt-3 text-sm font-semibold text-primary">Turn words into a plan</p>
            <p className="mt-1 text-xs text-muted">
              Ask in plain language and PrysmAI creates, finds, reschedules or completes your
              tasks. Start the 14-day free trial, or use your own OpenAI, Gemini, DeepSeek or
              OpenRouter key on any plan.
            </p>
            <div className="mt-4 flex w-full max-w-sm flex-col gap-2">
              {AI_EXAMPLE_PROMPTS.map((example) => (
                <div
                  key={example}
                  className="rounded-xl border border-border bg-elevated px-3 py-2 text-left text-[11px] text-secondary"
                >
                  &ldquo;{example}&rdquo;
                </div>
              ))}
            </div>
            <div className="mt-4 flex flex-col items-center gap-2">
              {upsellCta}
              <div className="flex items-center gap-4">
                <a
                  href="/settings?tab=premium"
                  onClick={() => track("upgrade_clicked", { source: "ai_panel", variant: "plans" })}
                  className="text-[11px] font-medium text-accent hover:text-accent-hover"
                >
                  See plans
                </a>
                <button
                  type="button"
                  onClick={dismissUpsell}
                  className="text-[11px] text-muted hover:text-secondary"
                >
                  Not now
                </button>
              </div>
            </div>
          </div>
        )
      ) : (
        <></>
      )}

      {!aiLocked && (
        <>
          <div className="min-h-0 flex-1 overflow-y-auto overscroll-contain px-3 py-3 sm:px-4 sm:py-4">
            {chatMessages.length === 0 ? (
              <div className="flex h-full flex-col">
                <p className="mx-auto max-w-sm text-center text-[11px] leading-relaxed text-muted">
                  You are chatting with PrysmAI, an AI assistant. Hosted responses use zero data
                  retention. Do not enter sensitive personal data.
                </p>
                <div className="min-h-0 flex-1">
                  <AIEmptyState onSuggest={handleSend} />
                </div>
              </div>
            ) : (
              <div className="space-y-3 sm:space-y-4">
                {chatMessages.map((msg, idx) => (
                  <ChatMessage
                    key={msg.id}
                    message={msg}
                    streaming={isLoading}
                    isLast={idx === chatMessages.length - 1}
                  />
                ))}
              </div>
            )}
          </div>

          {/* Usage sits directly above the composer as a thin caption instead of
              floating mid-thread, so the message list keeps a predictable end. */}
          {(usageTokens != null && !isLoading) ||
          (provider === "prysmai" && entitlement) ? (
            <div className="flex shrink-0 items-center justify-end gap-2 px-3 pb-1 text-[10px] text-muted sm:px-4">
              {provider === "prysmai" && entitlement && (
                <span className="tnum truncate" title="PrysmAI monthly token allowance">
                  {entitlement.used.toLocaleString()}/{entitlement.allowance.toLocaleString()} monthly
                  {entitlement.blocked ? " (allowance used up)" : ""}
                </span>
              )}
              {usageTokens != null && !isLoading && (
                <span className="tnum shrink-0" title="Estimated prompt + completion tokens for this turn">
                  ~{usageTokens.toLocaleString()} this turn
                </span>
              )}
            </div>
          ) : null}

          <AIComposer
            onSend={handleSend}
            disabled={isLoading || backgroundWorking}
            isLoading={isLoading}
            hasUndo={hasUndo}
            onAbort={abort}
            onUndo={undoLastAction}
            showAnswerNow={(isLoading || backgroundWorking) && turnPhase !== "final"}
            onAnswerNow={answerNow}
            onRegisterInsert={(insert) => { insertRef.current = insert; }}
          />
          {(isLoading || backgroundWorking) && (
            <div className="flex items-center justify-center gap-2 px-4 pb-1" role="status" aria-live="polite" data-testid="ai-generation-status">
              {turnPhase === "final" ? (
                <span className="flex items-center gap-0.5" aria-hidden>
                  <span className="h-1 w-1 animate-bounce rounded-full bg-accent" style={{ animationDelay: "0ms" }} />
                  <span className="h-1 w-1 animate-bounce rounded-full bg-accent" style={{ animationDelay: "150ms" }} />
                  <span className="h-1 w-1 animate-bounce rounded-full bg-accent" style={{ animationDelay: "300ms" }} />
                </span>
              ) : (
                <span className="h-1.5 w-1.5 animate-pulse rounded-full bg-accent" aria-hidden />
              )}
              <span className="text-[11px] text-muted">
                {turnPhase === "final" ? "Writing the reply..." : "Prysm AI is thinking..."}
              </span>
            </div>
          )}
          {/* Persistent AI disclosure. Kept visible (never collapsed) because it
              is a legal notice; the phone layout trims it to two lines. */}
          <p className="shrink-0 px-3 pb-2 text-center text-[10px] leading-relaxed text-muted sm:px-4 sm:pb-2.5">
            PrysmAI is an AI assistant; check important details. Hosted models vary by region and
            are selected for efficiency and accuracy, with zero data retention. Replies are not
            retained.
          </p>
        </>
      )}
    </div>
  );
}

export default AIPanel;
