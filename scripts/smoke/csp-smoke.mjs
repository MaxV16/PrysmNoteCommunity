#!/usr/bin/env node
/**
 * Content-Security-Policy regression check.
 *
 * Every prerendered route now ships a per-route sha256 allowlist for its
 * inline bootstrap/RSC scripts (see scripts/csp-hashes.mjs). A wrong hash does
 * not fail the build: it fails silently in the browser and the page stops
 * hydrating, which is exactly the failure a build-time unit test cannot see.
 *
 * This smoke loads real pages in a real Chromium, asserts the response CSP has
 * no 'unsafe-inline' in script-src and does carry hashes, and fails on any CSP
 * violation or uncaught page error.
 *
 * Usage:
 *   BASE_URL=http://localhost:3000 node scripts/smoke/csp-smoke.mjs
 *   BASE_URL=https://prysmnote.com node scripts/smoke/csp-smoke.mjs
 */

import { chromium } from "@playwright/test";
import fs from "fs";
import os from "os";

const BASE_URL = (process.env.BASE_URL || "http://localhost:3000").replace(/\/$/, "");

// One page from each shape: landing, plain marketing, auth form, SEO article,
// docs (MDX-ish), and a pricing page with interactive client components.
const PATHS = [
  { path: "/", status: 200 },
  { path: "/about", status: 200 },
  { path: "/login", status: 200 },
  { path: "/pricing", status: 200 },
  { path: "/marketing/learn/a-book-of-lists", status: 200 },
  { path: "/docs", status: 200 },
  // Unknown paths render the prerendered not-found document; its hashes live
  // in the catch-all rule, so this proves the fallback is correct too.
  { path: "/csp-smoke-missing-page", status: 404 },
];

function resolveExecutable() {
  if (process.env.EXECUTABLE_PATH) return process.env.EXECUTABLE_PATH;
  const cacheRoot =
    process.env.PLAYWRIGHT_BROWSERS_PATH ||
    (process.platform === "win32"
      ? `${process.env.LOCALAPPDATA}\\ms-playwright`
      : `${os.homedir()}/Library/Caches/ms-playwright`);
  const layouts = [
    ["chrome-win/headless_shell.exe", "chrome-win/chrome.exe"],
    ["chrome-mac/headless_shell", "chrome-mac/Chromium"],
    ["chrome-linux/headless_shell", "chrome-linux/chrome"],
  ];
  try {
    for (const dir of fs.readdirSync(cacheRoot)) {
      if (!dir.startsWith("chromium")) continue;
      for (const group of layouts) {
        for (const candidate of group) {
          const p = `${cacheRoot}/${dir}/${candidate}`;
          if (fs.existsSync(p)) return p;
        }
      }
    }
  } catch {}
  return undefined;
}

function scriptSrcOf(header) {
  if (!header) return "";
  return header
    .split(";")
    .map((part) => part.trim())
    .find((part) => part.startsWith("script-src ")) || "";
}

const browser = await chromium.launch({ headless: true, executablePath: resolveExecutable() });
let failures = 0;

for (const { path, status: expectedStatus } of PATHS) {
  const page = await browser.newPage();
  const problems = [];
  page.on("console", (msg) => {
    const text = msg.text();
    // Only script execution matters here. A local build often points
    // NEXT_PUBLIC_API_URL at localhost:8000 while the production header omits
    // that origin, which shows up as an expected connect-src refusal; the
    // deploy image builds with the same-origin /api value.
    if (
      /script-src/i.test(text) ||
      /Refused to execute inline/i.test(text) ||
      /Refused to apply inline/i.test(text)
    ) {
      problems.push(text);
    }
  });
  page.on("pageerror", (err) => problems.push(`pageerror: ${err.message}`));

  // "load" rather than "networkidle": the app keeps background connections
  // open (session refresh, live updates), so networkidle never settles.
  const response = await page.goto(BASE_URL + path, { waitUntil: "load", timeout: 30000 });
  await page.waitForTimeout(1000);
  const csp = (await response?.allHeaders())?.["content-security-policy"] || "";
  const scriptSrc = scriptSrcOf(csp);
  const textLen = (await page.locator("body").innerText().catch(() => "")).length;

  const checks = [];
  if (!response || response.status() !== expectedStatus)
    checks.push(`status ${response?.status()} (expected ${expectedStatus})`);
  if (!scriptSrc) checks.push("missing script-src");
  if (scriptSrc.includes("'unsafe-inline'")) checks.push("script-src still allows unsafe-inline");
  if (!scriptSrc.includes("'sha256-")) checks.push("script-src has no sha256 hash");
  if (textLen < 20) checks.push("page body is empty");

  const allProblems = [...checks, ...problems];
  console.log(
    `${path} status=${response?.status()} hashes=${(scriptSrc.match(/'sha256-/g) || []).length} textLen=${textLen} problems=${allProblems.length}`
  );
  for (const problem of allProblems) console.log("   ! " + problem.slice(0, 300));
  if (allProblems.length > 0) failures++;
  await page.close();
}

await browser.close();
console.log(failures === 0 ? "CSP CHECK PASS" : `CSP CHECK FAIL (${failures} route(s))`);
process.exit(failures === 0 ? 0 : 1);
