"use client";

import { memo, useEffect, useRef, useState } from "react";
import type { ChatMessage as ChatMessageType } from "@/types/ai";
import { Avatar } from "@/components/ui/Avatar";
import { Tooltip } from "@/components/ui/Tooltip";
import { Markdown } from "./Markdown";
import { formatTime as formatTimePref } from "@/lib/dates";

interface ChatMessageProps {
  message: ChatMessageType;
  streaming?: boolean;
  isLast?: boolean;
}

function formatTime(iso: string): string {
  return formatTimePref(iso);
}

/**
 * Markdown parsing is quadratic-ish while a reply streams: every token renders
 * the whole growing string. Coalescing updates to ~12fps keeps the text visibly
 * streaming while cutting processor builds and re-parses by an order of
 * magnitude. The final content is always rendered immediately once streaming
 * ends (`active` false), so nothing is lost.
 */
function useThrottledContent(content: string, active: boolean): string {
  const [shown, setShown] = useState(content);
  const latest = useRef(content);
  latest.current = content;
  const lastAt = useRef(0);
  const timer = useRef<number | null>(null);

  useEffect(() => {
    if (!active) {
      setShown(content);
      return;
    }
    const elapsed = Date.now() - lastAt.current;
    if (elapsed >= 80) {
      lastAt.current = Date.now();
      setShown(content);
      return;
    }
    if (timer.current !== null) return;
    timer.current = window.setTimeout(() => {
      timer.current = null;
      lastAt.current = Date.now();
      setShown(latest.current);
    }, 80 - elapsed);
  }, [content, active]);

  useEffect(
    () => () => {
      if (timer.current !== null) window.clearTimeout(timer.current);
    },
    [],
  );

  return active ? shown : content;
}

export const ChatMessage = memo(function ChatMessage({
  message,
  streaming,
  isLast,
}: ChatMessageProps) {
  const isUser = message.role === "user";
  const shownContent = useThrottledContent(
    message.content,
    Boolean(streaming && isLast && message.role === "assistant"),
  );

  if (message.role === "tool") {
    return <ToolCallCard message={message} />;
  }

  // NOTE: assistant messages must ALWAYS go through markdown. Historically a
  // streaming "⚙ <tool labels>" placeholder was written into the assistant
  // bubble which made the whole reply (label + summary) render as a round tool
  // pill ("the big circle"). Tool activity now lives on separate role:"tool"
  // bubbles, so no assistant content should ever be hijacked here.

  // The TypingIndicator is only correct for the message currently being
  // streamed: the last assistant message while a stream is actually active.
  // An empty assistant message with no active stream renders as a silent gap
  // instead of an infinite "typing..." (abort/panel-close leaves no bubble
  // behind, but this guard makes the renderer safe regardless).
  const showTyping =
    message.role === "assistant" &&
    !message.content &&
    streaming &&
    isLast &&
    !message.aborted;

  // Empty assistant messages render as a silent gap (no bubble, no typing
  // indicator) unless they are the actively-streamed last message. Whitespace-
  // only rows (legacy " " fallbacks from blank provider streams) are treated as
  // empty so history never shows an unexplained blank bubble.
  const hasBody = showTyping || Boolean(message.content && message.content.trim());

  return (
    <div className={`flex gap-2 sm:gap-2.5 ${isUser ? "justify-end" : "justify-start"} slide-up`}>
      {!isUser && (
        <Avatar name="AI" size="sm" className="shrink-0 mt-0.5 ring-0" />
      )}
      <div className="flex max-w-[88%] flex-col gap-0.5 sm:max-w-[85%]">
        {hasBody && (
          <div
            className={`rounded-xl px-3 py-2 text-sm text-scale-sm leading-relaxed sm:px-3.5 sm:py-2.5 ${
              isUser
                ? "gradient-bg text-[var(--on-gradient)] rounded-br-md"
                : "bg-elevated text-primary rounded-bl-md"
            }`}
          >
            {showTyping ? (
              <TypingIndicator />
            ) : isUser ? (
              message.content
            ) : (
              <>
                <Markdown ai>{shownContent}</Markdown>
                {streaming && isLast && !message.aborted && message.content.trim() && (
                  <span
                    className="mt-1 inline-flex items-center gap-1.5 text-[10px] text-muted"
                    data-testid="streaming-tail"
                    aria-live="polite"
                  >
                    <span className="inline-block h-3 w-1 animate-pulse rounded-sm bg-accent" aria-hidden />
                    <span>Writing...</span>
                  </span>
                )}
                {message.aborted && (
                  <span
                    className="mt-1.5 inline-flex items-center gap-1 rounded-full bg-hover px-1.5 py-0.5 text-[10px] font-medium text-muted"
                    data-testid="stopped-chip"
                  >
                    <span className="h-1.5 w-1.5 rounded-full bg-muted" aria-hidden />
                    Stopped
                  </span>
                )}
              </>
            )}
          </div>
        )}
        <Tooltip content={formatTime(message.created_at)} position={isUser ? "left" : "right"}>
          <span className={`text-[10px] text-muted ${isUser ? "text-right" : "text-left"}`}>
            {formatTime(message.created_at)}
          </span>
        </Tooltip>
      </div>
      {isUser && (
        <Avatar name="You" size="sm" className="shrink-0 mt-0.5 ring-0" />
      )}
    </div>
  );
});

function ToolCallCard({ message }: { message: ChatMessageType }) {
  return (
    <div className="flex justify-center slide-up">
      <div className="flex items-center gap-2 rounded-xl border border-accent/20 bg-elevated/50 px-3 py-2 text-xs text-secondary border-l-2 border-l-accent">
        <span className="text-accent">&#9880;</span>
        <span>{message.content}</span>
      </div>
    </div>
  );
}

function TypingIndicator() {
  return (
    <div className="flex items-center gap-1 py-1" data-testid="typing-indicator">
      <span className="h-1.5 w-1.5 rounded-full bg-muted animate-bounce" style={{ animationDelay: "0ms" }} />
      <span className="h-1.5 w-1.5 rounded-full bg-muted animate-bounce" style={{ animationDelay: "150ms" }} />
      <span className="h-1.5 w-1.5 rounded-full bg-muted animate-bounce" style={{ animationDelay: "300ms" }} />
    </div>
  );
}
