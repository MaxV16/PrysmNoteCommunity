"use client";

import { useRef, useState } from "react";
import type { ReactNode, RefObject } from "react";
import { insertImageAtCursor } from "@/lib/upload";

export type MarkdownAction =
  | "bold"
  | "italic"
  | "strikethrough"
  | "heading"
  | "bullet"
  | "numbered"
  | "checklist"
  | "quote"
  | "code"
  | "link";

const INLINE: Partial<Record<MarkdownAction, { before: string; after: string; placeholder: string }>> = {
  bold: { before: "**", after: "**", placeholder: "bold text" },
  italic: { before: "*", after: "*", placeholder: "italic text" },
  strikethrough: { before: "~~", after: "~~", placeholder: "strikethrough" },
};

const PREFIX: Partial<Record<MarkdownAction, string>> = {
  heading: "## ",
  bullet: "- ",
  numbered: "1. ",
  checklist: "- [ ] ",
  quote: "> ",
};

/** Replace a range through setRangeText so the browser's native undo still works. */
function replaceRange(
  ta: HTMLTextAreaElement,
  text: string,
  start: number,
  end: number,
  select?: { from: number; to: number }
) {
  if (typeof ta.setRangeText === "function") {
    ta.setRangeText(text, start, end, "end");
  } else {
    ta.value = ta.value.slice(0, start) + text + ta.value.slice(end);
  }
  if (select) {
    ta.setSelectionRange?.(start + select.from, start + select.to);
  }
  ta.focus?.();
}

/** A line-start marker for each prefix action. Bullet deliberately excludes the
 * checklist form (`- [ ]`) so the two never shadow each other. */
const MARKER: Partial<Record<MarkdownAction, RegExp>> = {
  heading: /^#{1,6}\s+/,
  bullet: /^[-*+]\s+(?!\[[ xX]\])/,
  checklist: /^[-*+]\s+\[[ xX]\]\s+/,
  numbered: /^\d+\.\s+/,
  quote: /^>\s+/,
};

/** Any line-start marker, used to replace one list/heading kind with another
 * instead of stacking them (`- one` + checklist used to make `- [ ] - one`). */
const ANY_MARKER = /^(?:#{1,6}\s+|[-*+]\s+\[[ xX]\]\s+|[-*+]\s+|\d+\.\s+|>\s+)/;

function splitIndent(line: string): { indent: string; body: string } {
  const indent = line.match(/^\s*/)?.[0] ?? "";
  return { indent, body: line.slice(indent.length) };
}

/**
 * The run of non-whitespace characters under (or just after) the caret. A
 * formatting button pressed with no selection uses it so the word at the caret
 * is formatted immediately instead of inserting a placeholder that only lands
 * once the user remembers to select text first.
 */
function wordAt(value: string, caret: number): { start: number; end: number } | null {
  let start = caret;
  let end = caret;
  while (start > 0 && !/\s/.test(value[start - 1])) start -= 1;
  while (end < value.length && !/\s/.test(value[end])) end += 1;
  return start === end ? null : { start, end };
}

/**
 * Apply one markdown action to a textarea in place. Exported so the toolbar and
 * its tests share exactly one implementation. Inline actions wrap or unwrap the
 * selection (an empty selection inserts a placeholder), prefix actions add or
 * remove a line marker across the selected lines, and code/link insert a fenced
 * block / `[text](url)` pair.
 *
 * Edge cases handled: selecting a whole `**bold**` unwraps instead of nesting;
 * a caret sitting inside `**|**` toggles the markers off; whitespace around a
 * selection is kept outside the emphasis so it still renders; italic never
 * mistakes the outer star of `**bold**` for its own marker; prefix actions
 * replace a conflicting marker, number lists through, recognise every heading
 * level, and keep the user's selection instead of collapsing the caret.
 */
export function applyMarkdownAction(ta: HTMLTextAreaElement, action: MarkdownAction): void {
  const value = ta.value;
  const start = ta.selectionStart ?? value.length;
  const end = ta.selectionEnd ?? start;

  const inline = INLINE[action];
  if (inline) {
    const before = inline.before;
    const after = inline.after;
    const single = before === "*";

    let from = start;
    let to = end;
    let selected = value.slice(from, to);

    if (start === end) {
      // A caret sitting inside an empty marker pair (`**|**`) toggles it off.
      if (
        value.slice(from - before.length, from) === before &&
        value.slice(to, to + after.length) === after &&
        (!single || (value[from - before.length - 1] !== "*" && value[to + after.length] !== "*"))
      ) {
        replaceRange(ta, "", from - before.length, to + after.length);
        return;
      }
      // No selection: act on the word under the caret. Previously a press with
      // a bare caret only inserted a placeholder, which read as "the button
      // does nothing until I select words".
      const word = wordAt(value, from);
      if (word) {
        from = word.start;
        to = word.end;
        selected = value.slice(from, to);
      }
    }

    // Markers immediately surrounding the selection (adjacent outside).
    const beforeOk =
      value.slice(from - before.length, from) === before &&
      (!single || value[from - before.length - 1] !== "*");
    const afterOk =
      value.slice(to, to + after.length) === after &&
      (!single || value[to + after.length] !== "*");
    // The selection itself is `before … after`.
    const selfWrapped =
      selected.length >= before.length + after.length &&
      selected.startsWith(before) &&
      selected.endsWith(after) &&
      (!single || (!selected.startsWith("**") && !selected.endsWith("**")));

    if (selected.length === 0) {
      const inserted = `${before}${inline.placeholder}${after}`;
      replaceRange(ta, inserted, from, to, {
        from: before.length,
        to: before.length + inline.placeholder.length,
      });
      return;
    }

    if (beforeOk && afterOk) {
      replaceRange(ta, selected, from - before.length, to + after.length, {
        from: 0,
        to: selected.length,
      });
      return;
    }

    if (selfWrapped) {
      const inner = selected.slice(before.length, selected.length - after.length);
      replaceRange(ta, inner, from, to, { from: 0, to: inner.length });
      return;
    }

    const lead = selected.match(/^\s*/)?.[0] ?? "";
    const trail = selected.match(/\s*$/)?.[0] ?? "";
    const inner = selected.slice(lead.length, selected.length - trail.length);
    if (inner.length === 0) {
      const inserted = `${before}${inline.placeholder}${after}`;
      replaceRange(ta, inserted, from, to, {
        from: before.length,
        to: before.length + inline.placeholder.length,
      });
      return;
    }
    const inserted = `${lead}${before}${inner}${after}${trail}`;
    const offset = lead.length + before.length;
    replaceRange(ta, inserted, from, to, { from: offset, to: offset + inner.length });
    return;
  }

  if (action === "code") {
    const selected = value.slice(start, end);
    const body = selected || "code";
    const leadNewline = start > 0 && value[start - 1] !== "\n";
    const trailNewline = end < value.length && value[end] !== "\n";
    const inserted = `${leadNewline ? "\n" : ""}\`\`\`\n${body}\n\`\`\`${trailNewline ? "\n" : ""}`;
    const bodyStart = (leadNewline ? 1 : 0) + 4;
    replaceRange(ta, inserted, start, end, selected ? { from: bodyStart, to: bodyStart + body.length } : undefined);
    return;
  }

  if (action === "link") {
    const selection = value.slice(start, end);
    const word = selection.length === 0 ? wordAt(value, start) : null;
    const from = word ? word.start : start;
    const to = word ? word.end : end;
    const labelSource = selection || (word ? value.slice(word.start, word.end) : "");
    const label = (labelSource || "link text").replace(/\]/g, "\\]");
    const inserted = `[${label}](url)`;
    const urlStart = inserted.length - 4;
    replaceRange(ta, inserted, from, to, { from: urlStart, to: urlStart + 3 });
    return;
  }

  const prefix = PREFIX[action];
  const marker = MARKER[action];
  if (prefix !== undefined && marker !== undefined) {
    const lineStart = value.lastIndexOf("\n", start - 1) + 1;
    let lineEnd = value.indexOf("\n", end);
    if (lineEnd === -1) lineEnd = value.length;
    const block = value.slice(lineStart, lineEnd);
    const lines = block.split("\n");
    const nonEmpty = lines.filter((l) => l.trim() !== "");
    const allActive = nonEmpty.length > 0 && nonEmpty.every((l) => marker.test(l));

    // Where the caret sits inside the block, so a caret-only press leaves it in
    // place (after the inserted marker) instead of selecting the whole line.
    const caretIndex = start - lineStart;
    const beforeCaret = block.slice(0, caretIndex);
    const caretLine = beforeCaret.split("\n").length - 1;
    const caretColumn = caretIndex - (beforeCaret.lastIndexOf("\n") + 1);

    let counter = 0;
    let caret: number | null = start === end ? 0 : null;
    const next = lines.map((line, index) => {
      const { indent, body } = splitIndent(line);
      let updated: string;
      if (line.trim() === "") {
        // An empty line still receives its marker: a blank description used to
        // swallow the press entirely, so the button looked dead until text was
        // typed or selected.
        if (allActive) {
          updated = line;
        } else if (action === "numbered") {
          counter += 1;
          updated = `${indent}${counter}. `;
        } else {
          updated = `${indent}${prefix}`;
        }
      } else if (allActive) {
        updated = indent + body.replace(marker, "");
      } else {
        const cleaned = body.replace(ANY_MARKER, "");
        if (action === "numbered") {
          counter += 1;
          updated = `${indent}${counter}. ${cleaned}`;
        } else {
          updated = `${indent}${prefix}${cleaned}`;
        }
      }
      if (caret !== null && index === caretLine) {
        caret = caretColumn + (updated.length - line.length);
      }
      return updated;
    });
    const joined = next.join("\n");
    if (caret !== null) {
      const target = Math.max(0, Math.min(joined.length, caret));
      replaceRange(ta, joined, lineStart, lineEnd, { from: target, to: target });
    } else {
      replaceRange(ta, joined, lineStart, lineEnd, { from: 0, to: joined.length });
    }
  }
}

const ICON_BUTTON =
  "pointer-coarse:h-10 pointer-coarse:w-10 flex h-7 w-7 items-center justify-center rounded-md text-secondary transition-colors hover:bg-hover hover:text-primary disabled:cursor-wait disabled:opacity-60";

const IMAGE_ICON = (
  <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
    <rect x="3" y="4" width="18" height="16" rx="2" />
    <circle cx="8.5" cy="9.5" r="1.5" fill="currentColor" stroke="none" />
    <path d="M21 15l-5-5L5 20" />
  </svg>
);

const ACTIONS: { id: MarkdownAction; label: string; icon: ReactNode }[] = [
  { id: "bold", label: "Bold", icon: <span className="text-[12px] font-bold">B</span> },
  { id: "italic", label: "Italic", icon: <span className="text-[12px] font-semibold italic">I</span> },
  {
    id: "strikethrough",
    label: "Strikethrough",
    icon: <span className="text-[12px] font-semibold line-through">S</span>,
  },
  { id: "heading", label: "Heading", icon: <span className="text-[12px] font-bold">H</span> },
  {
    id: "bullet",
    label: "Bullet list",
    icon: (
      <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round">
        <circle cx="5" cy="7" r="1.4" fill="currentColor" stroke="none" />
        <circle cx="5" cy="12" r="1.4" fill="currentColor" stroke="none" />
        <circle cx="5" cy="17" r="1.4" fill="currentColor" stroke="none" />
        <line x1="10" y1="7" x2="20" y2="7" />
        <line x1="10" y1="12" x2="20" y2="12" />
        <line x1="10" y1="17" x2="20" y2="17" />
      </svg>
    ),
  },
  { id: "numbered", label: "Numbered list", icon: <span className="text-[11px] font-semibold">1.</span> },
  {
    id: "checklist",
    label: "Checklist",
    icon: (
      <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
        <rect x="3" y="4" width="8" height="8" rx="1.5" />
        <polyline points="5 8 6.5 9.5 9.5 6.5" />
        <line x1="14" y1="8" x2="21" y2="8" />
      </svg>
    ),
  },
  { id: "quote", label: "Quote", icon: <span className="text-[14px] font-semibold leading-none">&#8220;</span> },
  { id: "code", label: "Code block", icon: <span className="text-[10px] font-semibold">&lt;/&gt;</span> },
  {
    id: "link",
    label: "Link",
    icon: (
      <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
        <path d="M10 13a5 5 0 0 0 7.07 0l2.83-2.83a5 5 0 0 0-7.07-7.07L11 5" />
        <path d="M14 11a5 5 0 0 0-7.07 0L4.1 13.83a5 5 0 0 0 7.07 7.07L13 19" />
      </svg>
    ),
  },
];

interface MarkdownToolbarProps {
  textareaRef: RefObject<HTMLTextAreaElement | null>;
  onChange: (next: string) => void;
  className?: string;
  /**
   * `inline` keeps only single-line formatting (bold, italic, strike, code,
   * link). The image picker stays available because subtasks can carry images
   * in their markdown too; headings and lists remain hidden so a one-line
   * subtask row cannot grow a block layout.
   */
  variant?: "full" | "inline";
  /**
   * Keep every button on one line and scroll horizontally instead of wrapping
   * onto a second row. Used inside the framed markdown editor, where a wrap
   * would push the textarea down and break the single-field look.
   */
  nowrap?: boolean;
}

/**
 * Icon toolbar that inserts markdown into the referenced textarea. Insertion is
 * done through `applyMarkdownAction` (setRangeText), so browser undo keeps
 * working and a controlled React textarea receives the new string via onChange.
 * Buttons prevent the mousedown focus change so the textarea never blurs (which
 * would otherwise commit a blur-to-save edit) before the action runs.
 */
export function MarkdownToolbar({
  textareaRef,
  onChange,
  className,
  variant = "full",
  nowrap = false,
}: MarkdownToolbarProps) {
  const fileInputRef = useRef<HTMLInputElement>(null);
  const [uploading, setUploading] = useState(false);
  const [imageError, setImageError] = useState<string | null>(null);
  const inline = variant === "inline";
  const actions = inline
    ? ACTIONS.filter((action) =>
        ["bold", "italic", "strikethrough", "code", "link"].includes(action.id)
      )
    : ACTIONS;

  const run = (action: MarkdownAction) => {
    const ta = textareaRef.current;
    if (!ta) return;
    applyMarkdownAction(ta, action);
    onChange(ta.value);
  };

  const handleImage = async (file: File | undefined) => {
    if (!file) return;
    const ta = textareaRef.current;
    if (!ta) return;
    setImageError(null);
    setUploading(true);
    try {
      await insertImageAtCursor(ta, file, onChange);
    } catch (err) {
      setImageError(err instanceof Error ? err.message : "Could not upload that image.");
    } finally {
      setUploading(false);
    }
  };

  return (
    <div
      role="toolbar"
      aria-label="Formatting"
      className={`flex items-center gap-0.5 ${
        nowrap ? "scrollbar-none flex-nowrap overflow-x-auto" : "flex-wrap"
      } ${className ?? ""}`}
    >
      {actions.map((action) => (
        <button
          key={action.id}
          type="button"
          aria-label={action.label}
          title={action.label}
          onMouseDown={(e) => e.preventDefault()}
          onPointerDown={(e) => e.preventDefault()}
          onClick={() => run(action.id)}
          className={`${ICON_BUTTON} shrink-0`}
        >
          {action.icon}
        </button>
      ))}
      <button
        type="button"
        aria-label={uploading ? "Uploading image" : "Add image"}
        title={uploading ? "Uploading image..." : "Add image (PNG, JPEG, GIF, WebP up to 5 MB)"}
        onMouseDown={(e) => e.preventDefault()}
        onPointerDown={(e) => e.preventDefault()}
        onClick={() => fileInputRef.current?.click()}
        disabled={uploading}
        className={`${ICON_BUTTON} shrink-0`}
      >
        {uploading ? (
          <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" className="animate-spin">
            <path d="M21 12a9 9 0 1 1-6.2-8.56" strokeLinecap="round" />
          </svg>
        ) : (
          IMAGE_ICON
        )}
      </button>
      <input
        ref={fileInputRef}
        type="file"
        accept="image/png,image/jpeg,image/gif,image/webp"
        className="hidden"
        onChange={(e) => {
          const file = e.target.files?.[0];
          e.target.value = "";
          void handleImage(file);
        }}
      />
      {imageError && (
        <span role="alert" className="basis-full px-1 pt-0.5 text-[10px] text-danger">
          {imageError}
        </span>
      )}
    </div>
  );
}
