import { describe, it, expect } from "vitest";
import { normalizeAssistantMarkdown, protectDateLineBreaks, stripTextToolCalls } from "./ai-format";

describe("normalizeAssistantMarkdown", () => {
  it("fixes emphasis written with stray spaces so bold actually renders", () => {
    expect(normalizeAssistantMarkdown("** what should the task be ?**")).toBe(
      "**what should the task be?**"
    );
    expect(normalizeAssistantMarkdown("** bold text **")).toBe("**bold text**");
    // "* x *" at line start is a list marker (preserved); mid-line it is emphasis.
    expect(normalizeAssistantMarkdown("and * x * and _ y _")).toBe("and *x* and _y_");
  });

  it("fixes spaces around punctuation and contractions", () => {
    expect(normalizeAssistantMarkdown("Give me a title ( e .g . daily , weekly )")).toBe(
      "Give me a title (e.g. daily, weekly)"
    );
    expect(normalizeAssistantMarkdown("I 'll create it")).toBe("I'll create it");
    // Mid-word contractions (the word before the apostrophe is not a single
    // letter, so the old \b anchor missed them).
    expect(normalizeAssistantMarkdown("I can 't do that .")).toBe("I can't do that.");
    expect(normalizeAssistantMarkdown("then I 'll delete them one by one .")).toBe(
      "then I'll delete them one by one."
    );
    expect(normalizeAssistantMarkdown("we don 't have the stuff .")).toBe("we don't have the stuff.");
  });

  it("handles curly-quote apostrophes", () => {
    expect(normalizeAssistantMarkdown("I ’ ll do that . maybe don’t worry")).toBe(
      "I’ll do that. maybe don’t worry"
    );
    expect(normalizeAssistantMarkdown("he’s gone , it ’ s fine")).toBe("he’s gone, it’s fine");
  });

  it("rejoins split UUIDs and quoted words", () => {
    expect(
      normalizeAssistantMarkdown(
        "1 . ID :\n\n3 5 8 b 2 5 0 b\n0 9 5 5\n4 0 d 8 -b 9 5 0\n5 7 4 b 6 2 5 1 f 2 f 2"
      )
    ).toBe("1. ID:\n\n358b250b\n0955\n40d8-b950\n574b6251f2f2");
    expect(normalizeAssistantMarkdown("2 tasks titled \" Work \" scheduled .")).toBe(
      '2 tasks titled "Work" scheduled.'
    );
    // A run without a digit is an ordinary list of words - never collapsed.
    expect(normalizeAssistantMarkdown("a b c d e f g")).toBe("a b c d e f g");
  });

  it("rejoins digits, ordinals, ranges and clock times split by streaming", () => {
    expect(normalizeAssistantMarkdown("4 \u2013 1 2 (recurs daily)")).toBe("4-12 (recurs daily)");
    expect(normalizeAssistantMarkdown("May 2 9 th , 2 0 2 7")).toBe("May 29th, 2027");
    expect(normalizeAssistantMarkdown("4 pm to 1 2 am")).toBe("4pm to 12am");
  });

  it("leaves clean markdown untouched", () => {
    const clean =
      "Done! **Drink water** is now an endless daily task (starts today).";
    expect(normalizeAssistantMarkdown(clean)).toBe(clean);
    expect(normalizeAssistantMarkdown("**a** **b** and *x*")).toBe("**a** **b** and *x*");
  });

  it("preserves GFM task-list checkboxes and lists", () => {
    expect(normalizeAssistantMarkdown("- [x] done\n- [ ] todo")).toBe(
      "- [x] done\n- [ ] todo"
    );
    expect(normalizeAssistantMarkdown("* item one\n* item two")).toBe(
      "* item one\n* item two"
    );
  });

  it("skips fenced code blocks", () => {
    const code = "```python\nx = [1 , 2]\n```\n** summary **";
    expect(normalizeAssistantMarkdown(code)).toBe(
      "```python\nx = [1 , 2]\n```\n**summary**"
    );
  });
});

describe("user QA corpus (fragmented streaming artifacts)", () => {
  it("rejoins words split by fragmented streaming and fixes the literal prod artifacts", () => {
    expect(normalizeAssistantMarkdown("I 've cancelled the following tasks :")).toBe(
      "I've cancelled the following tasks:"
    );
    expect(normalizeAssistantMarkdown("Work ( tom orrow 4 \u2013 1 2 )")).toBe(
      "Work (tomorrow 4-12)"
    );
    expect(normalizeAssistantMarkdown("Pr ys m Note")).toBe("Prysm Note");
    expect(normalizeAssistantMarkdown("To use the finance feature in Pr ys m Note")).toBe(
      "To use the finance feature in Prysm Note"
    );
    expect(
      normalizeAssistantMarkdown("In Fin ance you can track Exp enses, Lo ans and De leting.")
    ).toBe("In Finance you can track Expenses, Loans and Deleting.");
  });

  it("cleans the exact user QA string (voice-dictated welcome copy) and caps variant", () => {
    expect(
      normalizeAssistantMarkdown(
        "I 'm Pr ys m AI , a hyper -int elligent task management agent designed to assist with scheduling , organizing , and optimizing your tasks and productivity ."
      )
    ).toBe(
      "I'm Prysm AI, a hyper-intelligent task management agent designed to assist with scheduling, organizing, and optimizing your tasks and productivity."
    );
    expect(normalizeAssistantMarkdown("Pr ys m AI")).toBe("Prysm AI");
  });

  it("re-splits words merged by a dropped space", () => {
    expect(normalizeAssistantMarkdown("Trackand Manage your day")).toBe("Track and Manage your day");
  });

  it("keeps emphasis markers tight even when the inner text was split", () => {
    expect(normalizeAssistantMarkdown("** Settings **")).toBe("**Settings**");
  });

  it("never changes ordinary prose (safety net)", () => {
    for (const clean of [
      "it is now the time",
      "to be or not to be",
      "new house",
      "a b c",
      "no one knows",
      "in to",
      "Track and Manage is a real feature",
    ]) {
      expect(normalizeAssistantMarkdown(clean)).toBe(clean);
    }
  });

  it("collapses stray whitespace between chars, digits, and punctuation (user spec)", () => {
    expect(normalizeAssistantMarkdown("2 5 th")).toBe("25th");
    expect(normalizeAssistantMarkdown("I 've finished the setup .")).toBe(
      "I've finished the setup."
    );
    expect(normalizeAssistantMarkdown("due next month .")).toBe("due next month.");
    expect(normalizeAssistantMarkdown("Due Date : 2026-09-05")).toBe("Due Date: 2026-09-05");
  });

  it("rejoins ISO dates split across a line break", () => {
    expect(normalizeAssistantMarkdown("Due Date : 2026 -\n09 - 05")).toBe(
      "Due Date: 2026-09-05"
    );
    expect(normalizeAssistantMarkdown("1 . Start : 2026-\n09-05\n2 . Buy supplies")).toBe(
      "1. Start: 2026-09-05\n2. Buy supplies"
    );
    // Line-broken dates inside fenced code blocks stay untouched.
    expect(normalizeAssistantMarkdown("```\n2026 -\n09 - 05\n```")).toBe(
      "```\n2026 -\n09 - 05\n```"
    );
  });
});

describe("reflowSingleTokenLines / one-token-per-line artifacts", () => {
  it("flattens the exact prod artifact (every token on its own line)", () => {
    const raw = [
      "I", "'m", "sorry", "for", "any", "inconven", "ience", ",",
      "but", "I", "currently", "don", "'t", "have", "the", "tools",
      "to", "assist", "with", "changing", "your", "payment", "date", ".",
      "However", ",", "I", "can", "guide", "you", "on", "how", "to", "do",
      "it", "yourself", ".",
      "You", "should", "be", "able", "to", "change", "your", "payment",
      "date", "by", "logging", "into", "your", "credit", "card", "account",
      "online", "or", "by", "contacting", "your", "credit", "card", "iss",
      "uer", "'s", "customer", "service", ".",
      "They", "can", "walk", "you", "through", "the", "process", "of",
      "updating", "your", "payment", "date", "to", "the", "",
      "", "2", "4", "th", "of", "each", "month", ".",
    ].join("\n");
    expect(normalizeAssistantMarkdown(raw)).toBe(
      "I'm sorry for any inconvenience, but I currently don't have the tools to assist with changing your payment date. However, I can guide you on how to do it yourself. You should be able to change your payment date by logging into your credit card account online or by contacting your credit card issuer's customer service. They can walk you through the process of updating your payment date to the 24th of each month."
    );
  });

  it("joins split-digit dates and ordinals across lines", () => {
    expect(normalizeAssistantMarkdown("the\n2026\n09\n05\nmeeting")).toBe(
      "the 2026-09-05 meeting"
    );
    expect(normalizeAssistantMarkdown("the\n2026\n-\n09\n-\n05")).toBe(
      "the 2026-09-05"
    );
    expect(normalizeAssistantMarkdown("Due\n:\n2026\n-\n09\n-05")).toBe(
      "Due: 2026-09-05"
    );
    expect(normalizeAssistantMarkdown("2\n4\nth\nof\neach\nmonth")).toBe(
      "24th of each month"
    );
  });

  it("rejoins words split across a line break", () => {
    expect(normalizeAssistantMarkdown("inconven\nience")).toBe("inconvenience");
    expect(normalizeAssistantMarkdown("iss\nuer\n's")).toBe("issuer's");
    expect(normalizeAssistantMarkdown("don\n't")).toBe("don't");
  });

  it("keeps fenced code and blank lines intact while reflowing prose", () => {
    const raw = "Here\nis\nan\nanswer\n.\n\n```\nx\ny\nz\n```\nnext\nline";
    expect(normalizeAssistantMarkdown(raw)).toBe(
      "Here is an answer.\n\n```\nx\ny\nz\n```\nnext line"
    );
  });

  it("leaves single short lines and structural markers alone", () => {
    expect(normalizeAssistantMarkdown("Done!")).toBe("Done!");
    expect(normalizeAssistantMarkdown("---\nDone")).toBe("---\nDone");
    expect(normalizeAssistantMarkdown("1.\nfoo\n2.\nbar")).toBe("1.\nfoo\n2.\nbar");
  });

  it("keeps real words apart when streaming splits them across lines", () => {
    expect(normalizeAssistantMarkdown("several\nconflicting\ntasks\non\nthe\nsame\nday")).toBe(
      "several conflicting tasks on the same day"
    );
    expect(normalizeAssistantMarkdown("in\nthe\nsame\nday")).toBe("in the same day");
  });

  it("collapses blank-line padding inside a fragmented reply", () => {
    expect(normalizeAssistantMarkdown("at\n\n\n3\np\n.m\n.")).toBe("at 3 p.m.");
    expect(normalizeAssistantMarkdown("priority\n(\npriority\n\n1\n)\n.")).toBe(
      "priority (priority 1)."
    );
    expect(normalizeAssistantMarkdown("to\nthe\n\n2\n4\nth\nof\neach\nmonth")).toBe(
      "to the 24th of each month"
    );
    expect(normalizeAssistantMarkdown("due\nSep\n\n2\n0\n,\n2\n0\n2\n6\n)")).toBe("due Sep 20, 2026)");
  });

  it("keeps blank-line paragraph breaks after a sentence end", () => {
    expect(normalizeAssistantMarkdown("known\n.\n\nNext\nline")).toBe("known.\n\nNext line");
    expect(normalizeAssistantMarkdown("answer\n.\n\nHere\nis\nmore")).toBe("answer.\n\nHere is more");
  });

  it("joins fragmented abbreviations like p.m. and e.g.", () => {
    expect(normalizeAssistantMarkdown("3\np\n.\nm\n.")).toBe("3 p.m.");
    expect(normalizeAssistantMarkdown("3 p . m .")).toBe("3 p.m.");
    expect(normalizeAssistantMarkdown("at 4 p . m . tomorrow")).toBe("at 4 p.m. tomorrow");
    expect(normalizeAssistantMarkdown("e . g . daily , weekly")).toBe("e.g. daily, weekly");
  });

  it("cleans the exact user-reported task-creation reply", () => {
    const raw = [
      "I", "'ve", "created", "the", "task", '"', "1", "2", "3", "test", '"',
      "for", "tomorrow", "at", "", "",
      "3", "p", ".m", ".",
      "However", ",", "there", "are", "several", "conflicting", "tasks", "on",
      "the", "same", "day", ",", "some", "of", "which", "have", "higher",
      "priority", "(", "priority", "", "",
      "1", ")", ".",
      "Here", "are", "the", "conflicting", "tasks", ":",
      "ne", "xo", "(", "priority", "", "1", ",", "due", "Sep", "", "2", "0", ",",
      "2", "0", "2", "6", ")",
    ].join("\n");
    expect(normalizeAssistantMarkdown(raw)).toBe(
      'I\'ve created the task "123 test" for tomorrow at 3 p.m. However, there are several conflicting tasks on the same day, some of which have higher priority (priority 1). Here are the conflicting tasks: nexo (priority 1, due Sep 20, 2026)'
    );
  });

  it("re-splits words whose halves are inflected forms", () => {
    expect(normalizeAssistantMarkdown("several conflictingtasks")).toBe(
      "several conflicting tasks"
    );
    expect(normalizeAssistantMarkdown("the conflictingtasks list")).toBe(
      "the conflicting tasks list"
    );
  });
});

describe("protectDateLineBreaks", () => {
  it("swaps ISO date hyphens for non-breaking hyphens so dates never wrap", () => {
    expect(protectDateLineBreaks("Due Date: 2026-09-05")).toBe(
      "Due Date: 2026\u201109\u201105"
    );
    expect(protectDateLineBreaks("No dates here")).toBe("No dates here");
  });

  it("skips fenced code blocks", () => {
    expect(protectDateLineBreaks("```\n2026-09-05\n```\nDue: 2026-01-02")).toBe(
      "```\n2026-09-05\n```\nDue: 2026\u201101\u201102"
    );
  });
});

describe("stripTextToolCalls", () => {
  it("removes [TOOL_CALLS] name {json} blocks but keeps surrounding prose", () => {
    expect(
      stripTextToolCalls(
        'I tried to delete them . [TOOL_CALLS] search_tasks {" query ": " work ", " limit ":\n\n2 5 0 }'
      )
    ).toBe("I tried to delete them . ");
  });

  it("handles nested braces inside the JSON", () => {
    expect(
      stripTextToolCalls(
        '[TOOL_CALLS] update_task {"task_id": "x", "fields": {"status": "done"}}'
      )
    ).toBe("");
  });

  it("strips multiple blocks in one reply", () => {
    expect(
      stripTextToolCalls(
        '[TOOL_CALLS] create_task {"title": "A"}\n[TOOL_CALLS] create_task {"title": "B"}'
      )
    ).toBe("\n");
  });

  it("keeps incomplete blocks so a mid-stream partial never corrupts text", () => {
    expect(stripTextToolCalls('text [TOOL_CALLS] search_tasks {"query": "wo')).toBe(
      'text [TOOL_CALLS] search_tasks {"query": "wo'
    );
    expect(stripTextToolCalls("text [TOOL_CALLS] search_tasks")).toBe(
      "text [TOOL_CALLS] search_tasks"
    );
  });

  it("leaves clean text untouched", () => {
    expect(stripTextToolCalls("no tools here")).toBe("no tools here");
    expect(stripTextToolCalls("")).toBe("");
  });

  it("composes with the markdown normalizer for the exact prod artifact", () => {
    const raw =
      'I tried to delete the\n\n2 work tasks , but both failed because they were not found . I \'ll search again to find the correct tasks to delete . [TOOL_CALLS] search_tasks {" query ": " work ", " limit ":\n\n2 5 0 }';
    expect(normalizeAssistantMarkdown(stripTextToolCalls(raw))).toBe(
      "I tried to delete the\n\n2 work tasks, but both failed because they were not found. I'll search again to find the correct tasks to delete."
    );
  });
  it("strips invisible unicode, normalizes whitespace and replaces em dashes", () => {
    expect(
      normalizeAssistantMarkdown("Added\u00A0task\u200B  \u2014 done\r\nnext")
    ).toBe("Added task - done\nnext");
    expect(normalizeAssistantMarkdown("a    b\t\tc  ")).toBe("a b c");
    expect(normalizeAssistantMarkdown("Due 2027\u201106\u201106 and 2027\u201106\u201107")).toBe(
      "Due 2027-06-06 and 2027-06-07"
    );
    const fenced = "```\nfoo\u2014bar   baz\n```";
    expect(normalizeAssistantMarkdown(fenced)).toBe(fenced);
  });

});
