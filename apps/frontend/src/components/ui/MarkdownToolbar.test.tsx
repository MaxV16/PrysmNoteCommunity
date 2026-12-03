import { describe, it, expect, vi } from "vitest";
import { useRef, useState } from "react";
import { render, screen, fireEvent } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MarkdownToolbar, applyMarkdownAction } from "./MarkdownToolbar";

function makeTextarea(value: string, start: number, end = start) {
  const ta = document.createElement("textarea");
  ta.value = value;
  ta.setSelectionRange(start, end);
  return ta;
}

describe("applyMarkdownAction", () => {
  it("wraps the selection in bold", () => {
    const ta = makeTextarea("hello world", 0, 5);
    applyMarkdownAction(ta, "bold");
    expect(ta.value).toBe("**hello** world");
  });

  it("unwraps when the selection is already bold", () => {
    const ta = makeTextarea("**hello** world", 2, 7);
    applyMarkdownAction(ta, "bold");
    expect(ta.value).toBe("hello world");
  });

  it("inserts a placeholder when nothing is selected", () => {
    const ta = makeTextarea("", 0, 0);
    applyMarkdownAction(ta, "bold");
    expect(ta.value).toBe("**bold text**");
    // The placeholder stays selected so the user can type over it.
    expect([ta.selectionStart, ta.selectionEnd]).toEqual([2, 11]);
  });

  it("prefixes every selected line and toggles back off", () => {
    const ta = makeTextarea("one\ntwo", 0, 7);
    applyMarkdownAction(ta, "bullet");
    expect(ta.value).toBe("- one\n- two");
    ta.setSelectionRange(0, ta.value.length);
    applyMarkdownAction(ta, "bullet");
    expect(ta.value).toBe("one\ntwo");
  });

  it("fences the selection as a code block", () => {
    const ta = makeTextarea("x = 1", 0, 5);
    applyMarkdownAction(ta, "code");
    expect(ta.value).toBe("```\nx = 1\n```");
  });

  it("inserts a link and selects the URL placeholder", () => {
    const ta = makeTextarea("", 0, 0);
    applyMarkdownAction(ta, "link");
    expect(ta.value).toBe("[link text](url)");
    expect(ta.value.slice(ta.selectionStart, ta.selectionEnd)).toBe("url");
  });

  it("unwraps a whole selection that already includes the bold markers", () => {
    const ta = makeTextarea("**hello**", 0, 9);
    applyMarkdownAction(ta, "bold");
    expect(ta.value).toBe("hello");
  });

  it("toggles bold off when the caret sits inside an empty pair", () => {
    const ta = makeTextarea("ab****cd", 4, 4);
    applyMarkdownAction(ta, "bold");
    expect(ta.value).toBe("abcd");
  });

  it("keeps whitespace outside the emphasis so it still renders", () => {
    const ta = makeTextarea(" hello ", 0, 7);
    applyMarkdownAction(ta, "bold");
    expect(ta.value).toBe(" **hello** ");
    expect(ta.value.slice(ta.selectionStart, ta.selectionEnd)).toBe("hello");
  });

  it("does not mistake the outer star of bold for italic", () => {
    const ta = makeTextarea("**bold**", 2, 6);
    applyMarkdownAction(ta, "italic");
    expect(ta.value).toBe("***bold***");
  });

  it("converts a conflicting line marker instead of stacking", () => {
    const ta = makeTextarea("- one", 0, 5);
    applyMarkdownAction(ta, "checklist");
    expect(ta.value).toBe("- [ ] one");
  });

  it("numbers every selected line", () => {
    const ta = makeTextarea("a\nb\nc", 0, 5);
    applyMarkdownAction(ta, "numbered");
    expect(ta.value).toBe("1. a\n2. b\n3. c");
  });

  it("recognises and strips any heading level", () => {
    const ta = makeTextarea("### title", 0, 9);
    applyMarkdownAction(ta, "heading");
    expect(ta.value).toBe("title");
  });

  it("puts a mid-line code fence on its own lines", () => {
    const ta = makeTextarea("abcdef", 3, 3);
    applyMarkdownAction(ta, "code");
    expect(ta.value).toBe("abc\n```\ncode\n```\ndef");
  });

  it("keeps the selection over the transformed lines for prefix actions", () => {
    const ta = makeTextarea("one\ntwo", 0, 7);
    applyMarkdownAction(ta, "bullet");
    expect(ta.value).toBe("- one\n- two");
    expect([ta.selectionStart, ta.selectionEnd]).toEqual([0, 11]);
  });

  it("formats the word under the caret when nothing is selected", () => {
    const ta = makeTextarea("say hello now", 6, 6);
    applyMarkdownAction(ta, "bold");
    expect(ta.value).toBe("say **hello** now");
    expect(ta.value.slice(ta.selectionStart, ta.selectionEnd)).toBe("hello");
  });

  it("unwraps the word under the caret when it is already bold", () => {
    const ta = makeTextarea("say **hello** now", 8, 8);
    applyMarkdownAction(ta, "bold");
    expect(ta.value).toBe("say hello now");
  });

  it("inserts a checklist marker on an empty line instead of doing nothing", () => {
    const ta = makeTextarea("", 0, 0);
    applyMarkdownAction(ta, "checklist");
    expect(ta.value).toBe("- [ ] ");
    expect([ta.selectionStart, ta.selectionEnd]).toEqual([6, 6]);
  });

  it("marks an empty line in the middle of a note", () => {
    const ta = makeTextarea("first\n\nthird", 6, 6);
    applyMarkdownAction(ta, "bullet");
    expect(ta.value).toBe("first\n- \nthird");
    expect([ta.selectionStart, ta.selectionEnd]).toEqual([8, 8]);
  });

  it("keeps a bare caret in place and does not select the whole line", () => {
    const ta = makeTextarea("- [ ] buy milk", 14, 14);
    applyMarkdownAction(ta, "checklist");
    expect(ta.value).toBe("buy milk");
    expect([ta.selectionStart, ta.selectionEnd]).toEqual([8, 8]);
  });

  it("uses the word under the caret as a link label", () => {
    const ta = makeTextarea("visit docs today", 7, 7);
    applyMarkdownAction(ta, "link");
    expect(ta.value).toBe("visit [docs](url) today");
    expect(ta.value.slice(ta.selectionStart, ta.selectionEnd)).toBe("url");
  });
});

function Harness() {
  const ref = useRef<HTMLTextAreaElement>(null);
  const [value, setValue] = useState("");
  return (
    <>
      <MarkdownToolbar textareaRef={ref} onChange={setValue} />
      <textarea ref={ref} aria-label="draft" value={value} onChange={(e) => setValue(e.target.value)} />
    </>
  );
}

describe("MarkdownToolbar", () => {
  it("emits the new value when a formatting button is pressed", async () => {
    const user = userEvent.setup();
    render(<Harness />);
    const ta = screen.getByLabelText("draft") as HTMLTextAreaElement;
    fireEvent.change(ta, { target: { value: "hello world" } });
    ta.setSelectionRange(0, 5);

    await user.click(screen.getByRole("button", { name: "Bold" }));

    expect(ta.value).toBe("**hello** world");
  });

  it("formats the word at the caret when nothing is selected", async () => {
    const user = userEvent.setup();
    render(<Harness />);
    const ta = screen.getByLabelText("draft") as HTMLTextAreaElement;
    fireEvent.change(ta, { target: { value: "hello world" } });
    ta.setSelectionRange(0, 0);

    await user.click(screen.getByRole("button", { name: "Bold" }));

    expect(ta.value).toBe("**hello** world");
  });

  it("does nothing when the textarea is not mounted", () => {
    const onChange = vi.fn();
    render(<MarkdownToolbar textareaRef={{ current: null }} onChange={onChange} />);
    fireEvent.click(screen.getByRole("button", { name: "Italic" }));
    expect(onChange).not.toHaveBeenCalled();
  });
});
