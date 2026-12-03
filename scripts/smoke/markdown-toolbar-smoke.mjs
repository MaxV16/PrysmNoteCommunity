#!/usr/bin/env node
/**
 * Headless-DOM (Playwright) smoke test for the markdown formatting buttons.
 *
 * Guards the "formatting only works after I select text" regression: a press
 * with a bare caret must act on the word under the cursor, a line action must
 * work on an empty line, and the caret must stay where it was instead of the
 * whole line being selected (which made the next keystroke replace the text).
 *
 * It also proves the end-to-end path: the saved description renders as a real
 * checkbox list, and ticking that checkbox sticks without a manual reload.
 *
 * Usage (bash):
 *   BASE_URL=http://localhost:3000 node scripts/smoke/markdown-toolbar-smoke.mjs
 * Usage (PowerShell):
 *   $env:BASE_URL="http://localhost:3000"; node scripts/smoke/markdown-toolbar-smoke.mjs
 *
 * Requires @playwright/test. Browsers are reused from the Playwright cache or a
 * system Chromium; set EXECUTABLE_PATH to point at a specific binary.
 */

import { chromium } from "@playwright/test";
import fs from "fs";
import os from "os";
import path from "path";

const BASE_URL = process.env.BASE_URL || "http://localhost:3000";

/** Platform-aware browser lookup: Playwright cache first, then system browsers. */
function resolveExecutable() {
  if (process.env.EXECUTABLE_PATH) return process.env.EXECUTABLE_PATH;
  const cacheRoots = [
    process.env.PLAYWRIGHT_BROWSERS_PATH,
    process.env.LOCALAPPDATA && path.join(process.env.LOCALAPPDATA, "ms-playwright"),
    path.join(os.homedir(), "Library", "Caches", "ms-playwright"),
    path.join(os.homedir(), ".cache", "ms-playwright"),
  ].filter(Boolean);
  const relativeCandidates = [
    path.join("chrome-win64", "chrome.exe"),
    path.join("chrome-win", "chrome.exe"),
    path.join("chrome-mac", "Chromium.app", "Contents", "MacOS", "Chromium"),
    path.join("chrome-linux", "chrome"),
  ];
  for (const root of cacheRoots) {
    let entries = [];
    try {
      entries = fs.readdirSync(root);
    } catch {
      continue;
    }
    const chromiumDirs = entries
      .filter((d) => d.startsWith("chromium-"))
      .sort()
      .reverse();
    for (const dir of chromiumDirs) {
      for (const candidate of relativeCandidates) {
        const full = path.join(root, dir, candidate);
        if (fs.existsSync(full)) return full;
      }
    }
  }
  const systemPaths = [
    "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe",
    "C:\\Program Files (x86)\\Google\\Chrome\\Application\\chrome.exe",
    "C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe",
    "C:\\Program Files\\Microsoft\\Edge\\Application\\msedge.exe",
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
    "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
    "/usr/bin/google-chrome",
    "/usr/bin/chromium",
    "/usr/bin/chromium-browser",
  ];
  for (const p of systemPaths) {
    if (fs.existsSync(p)) return p;
  }
  return undefined;
}

function assert(cond, message) {
  if (!cond) throw new Error(`SMOKE FAIL: ${message}`);
}

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function main() {
  const email = process.env.SMOKE_EMAIL || `formattingsmoke-${Date.now()}@test.local`;
  const password = process.env.SMOKE_PASSWORD || "ui-smoke-password-1";
  const title = `formatting smoke ${Date.now()}`;
  const executablePath = resolveExecutable();
  console.log(`browser: ${executablePath ?? "playwright default"}`);

  const browser = await chromium.launch(executablePath ? { executablePath } : {});
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  page.setDefaultTimeout(20000);
  let step = 0;
  const ok = (msg) => console.log(`  [${++step}] PASS ${msg}`);

  try {
    if (process.env.SMOKE_EMAIL) {
      console.log("[setup] sign in with the provided account");
      await page.goto(`${BASE_URL}/login`);
      await page.getByPlaceholder("you@example.com").fill(email);
      await page.getByPlaceholder("Enter your password").fill(password);
      await page.getByRole("button", { name: "Sign In", exact: true }).click();
      await page.waitForURL((url) => !url.pathname.startsWith("/login"), { timeout: 30000 });
      ok("signed in and landed on the app");
    } else {
      console.log("[setup] register a fresh user");
      await page.goto(`${BASE_URL}/register`);
      await page.getByPlaceholder("Your name (optional)").fill("Formatting Smoke");
      await page.getByPlaceholder("you@example.com").fill(email);
      await page.getByPlaceholder("At least 8 characters").fill(password);
      await page.getByRole("button", { name: "Create Account" }).click();
      await page.waitForURL((url) => !url.pathname.startsWith("/register"), { timeout: 30000 });
      ok("signed up and landed on the app");
    }

    console.log("[composer] open the new-task form");
    await page.getByTestId("new-task-fab").click();
    const form = page.getByTestId("task-form");
    await form.waitFor({ state: "visible" });
    await page.getByPlaceholder("What needs to be done?").fill(title);

    const desc = page.getByLabel("Description");
    const checklistButton = page.getByRole("button", { name: "Checklist" });
    const boldButton = page.getByRole("button", { name: "Bold" });
    const italicButton = page.getByRole("button", { name: "Italic" });
    const numberedButton = page.getByRole("button", { name: "Numbered list" });

    assert(!(await checklistButton.isVisible()), "the formatting strip should stay hidden until the editor has focus");
    ok("formatting strip is hidden while the description is not focused");

    await desc.click();
    await checklistButton.waitFor({ state: "visible" });
    ok("formatting strip appears on focus");

    // 1) The reported bug: Checklist on an empty description used to do nothing.
    await checklistButton.click();
    assert(
      (await desc.inputValue()) === "- [ ] ",
      `Checklist on an empty field should insert "- [ ] ", got ${JSON.stringify(await desc.inputValue())}`
    );
    ok("Checklist inserts a marker on an empty description");

    // The caret lands after the marker, so typing continues the item.
    await page.keyboard.type("buy milk");
    assert(
      (await desc.inputValue()) === "- [ ] buy milk",
      `typing should continue the checklist item, got ${JSON.stringify(await desc.inputValue())}`
    );
    ok("caret lands after the marker and typing continues the item");

    // 2) Enter continues the checklist instead of dropping to a paragraph.
    await page.keyboard.press("Enter");
    assert(
      (await desc.inputValue()) === "- [ ] buy milk\n- [ ] ",
      `Enter should continue the checklist, got ${JSON.stringify(await desc.inputValue())}`
    );
    ok("Enter starts the next checklist item");

    // 3) The caret stays put on a line action (no whole-line selection), so
    // typing appends instead of replacing the line.
    await page.keyboard.type("second item");
    assert(
      (await desc.inputValue()) === "- [ ] buy milk\n- [ ] second item",
      `typing should fill the new checklist item, got ${JSON.stringify(await desc.inputValue())}`
    );
    await numberedButton.click();
    assert(
      (await desc.inputValue()) === "- [ ] buy milk\n1. second item",
      `Numbered should convert only the caret line, got ${JSON.stringify(await desc.inputValue())}`
    );
    await page.keyboard.type("!");
    assert(
      (await desc.inputValue()) === "- [ ] buy milk\n1. second item!",
      `typing after a toolbar press should append, got ${JSON.stringify(await desc.inputValue())}`
    );
    ok("Numbered converts only the caret line and the next keystroke appends");

    // 4) Bold with a bare caret formats the word under the cursor.
    await page.keyboard.press("ArrowUp");
    await page.keyboard.press("Home");
    for (let i = 0; i < 8; i += 1) await page.keyboard.press("ArrowRight"); // between "u" and "y" of "buy"
    await boldButton.click();
    assert(
      (await desc.inputValue()) === "- [ ] **buy** milk\n1. second item!",
      `Bold with a bare caret should wrap the word, got ${JSON.stringify(await desc.inputValue())}`
    );
    ok("Bold formats the word under the cursor without a selection");

    // 5) A second press unwraps the same word.
    await boldButton.click();
    assert(
      (await desc.inputValue()) === "- [ ] buy milk\n1. second item!",
      `a second Bold press should unwrap, got ${JSON.stringify(await desc.inputValue())}`
    );
    ok("a second Bold press unwraps the word");

    // 6) Italic does the same, and it does not confuse bold markers.
    await italicButton.click();
    assert(
      (await desc.inputValue()) === "- [ ] *buy* milk\n1. second item!",
      `Italic with a bare caret should wrap the word, got ${JSON.stringify(await desc.inputValue())}`
    );
    await italicButton.click();
    assert(
      (await desc.inputValue()) === "- [ ] buy milk\n1. second item!",
      `a second Italic press should unwrap, got ${JSON.stringify(await desc.inputValue())}`
    );
    ok("Italic formats and unwraps the word under the cursor");

    console.log("[persist] create the task and open its drawer");
    await page.getByRole("button", { name: "Create Task" }).click();
    await form.waitFor({ state: "hidden", timeout: 30000 }).catch(() => undefined);
    await page.reload();
    await page.waitForTimeout(1500);

    const drawer = page.getByTestId("task-drawer");
    const openDrawer = async () => {
      const bar = page.locator("[data-timeline-body]").getByText(title, { exact: true }).first();
      await bar.waitFor({ state: "visible", timeout: 30000 });
      await bar.click();
      await drawer.waitFor({ state: "visible" });
    };
    await openDrawer();

    assert(
      (await drawer.getByText("buy milk").count()) > 0,
      "the saved description should render the checklist item"
    );
    assert(
      (await drawer.getByText("second item").count()) > 0,
      "the saved description should render the numbered item"
    );
    const checkbox = drawer.locator('input[type="checkbox"]').first();
    await checkbox.waitFor({ state: "visible" });
    assert(!(await checkbox.isChecked()), "the rendered checklist should start unchecked");
    ok("saved description renders a real checkbox and the numbered item");

    // 8) Clicking the rendered checkbox ticks immediately (optimistic, no reload).
    await checkbox.click();
    const tickedAtOnce = await checkbox.isChecked().catch(async () => {
      await sleep(50);
      return checkbox.isChecked();
    });
    assert(tickedAtOnce, "clicking the rendered checkbox should tick it immediately");
    ok("clicking the rendered checkbox ticks it without a reload");

    // 9) The tick survives a reload, so it reached the API.
    await page.waitForTimeout(1200);
    await page.reload();
    await page.waitForTimeout(1500);
    await openDrawer();
    const checkboxAfter = drawer.locator('input[type="checkbox"]').first();
    await checkboxAfter.waitFor({ state: "visible" });
    assert(await checkboxAfter.isChecked(), "the checkbox should stay ticked after a reload");
    ok("the checkbox tick persists across a reload");

    console.log("\nSMOKE FORMATTING PASS: caret formatting, empty-line markers, caret stability, rendered checkbox toggle");
  } finally {
    await browser.close();
  }
}

main().catch((err) => {
  console.error(err.message);
  process.exit(1);
});
