#!/usr/bin/env node
/**
 * Add per-route `script-src` hashes to the built Next.js headers manifest.
 *
 * Next.js prerenders one HTML document per route, and every document carries a
 * handful of inline bootstrap/RSC scripts whose bytes are fixed at build time.
 * A nonce cannot be used here: a nonce must be unique per request, which would
 * force every page to render dynamically and give up the static output this
 * site depends on. Hashes are the correct primitive for prerendered HTML.
 *
 * The inline bytes differ per route (the RSC flight payload names the route),
 * so a single global hash list would be thousands of entries and blow past the
 * header size limits. This script computes the list for each route and writes
 * one header rule per route into `routes-manifest.json`, which is the file the
 * Next server reads at boot. Known routes therefore only allow their own exact
 * scripts. Unknown paths fall through to the catch-all rule, which allows the
 * not-found document's hashes.
 *
 * The catch-all is also deliberately kept free of 'unsafe-inline': if this
 * script ever fails to record a route, the browser blocks the script instead
 * of silently accepting arbitrary inline code. `npm run build` fails when the
 * script throws, so a broken manifest never reaches an image.
 */

import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";

const appDir = process.cwd();
const nextDir = path.join(appDir, ".next");
const appHtmlDir = path.join(nextDir, "server", "app");

const SCRIPT_RE = /<script\b([^>]*)>([\s\S]*?)<\/script>/gi;
const ATTR_RE = /([a-zA-Z_:][-a-zA-Z0-9_:.]*)\s*=\s*"([^"]*)"/g;

function walk(dir, out = []) {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) walk(full, out);
    else if (entry.isFile() && entry.name.endsWith(".html")) out.push(full);
  }
  return out;
}

/** Map a prerendered HTML file to the URL path the Next server serves. */
function routeFor(file) {
  const rel = path.relative(appHtmlDir, file).split(path.sep).join("/");
  const noExt = rel.slice(0, -".html".length);
  if (noExt === "index") return "/";
  if (noExt === "_not-found") return "/_not-found";
  return "/" + noExt;
}

function hashesForHtml(html) {
  const hashes = new Set();
  for (const match of html.matchAll(SCRIPT_RE)) {
    const attrs = match[1] || "";
    // An external script is covered by the 'self' source, not by a hash.
    if (/(^|\s)src\s*=/i.test(attrs)) continue;
    const body = match[2] || "";
    const digest = crypto.createHash("sha256").update(body, "utf8").digest("base64");
    hashes.add(`'sha256-${digest}'`);
  }
  return [...hashes];
}

/**
 * Dynamic route patterns from the build. `[slug]` becomes `:slug` (path-to-
 * regexp syntax used by the headers manifest). Route handlers are included too;
 * a CSP on a non-HTML response is inert.
 */
function dynamicRouteSources() {
  const known = [
    "/marketing/use-cases/:path*",
    "/marketing/learn/:path*",
    "/marketing/vs/:path*",
    "/notes/sticky/:id",
  ];
  const manifestPath = path.join(nextDir, "app-path-routes-manifest.json");
  if (!fs.existsSync(manifestPath)) return known;
  const sources = new Set(known);
  try {
    const map = JSON.parse(fs.readFileSync(manifestPath, "utf8"));
    for (const route of Object.values(map)) {
      if (typeof route !== "string" || !route.includes("[")) continue;
      sources.add(
        route
          .replace(/\[\.\.\.([^\]]+)\]/g, ":$1*")
          .replace(/\[([^\]]+)\]/g, ":$1")
      );
    }
  } catch {
    // The known list above keeps the important app routes covered.
  }
  return [...sources];
}

function buildRouteHashes() {
  if (!fs.existsSync(appHtmlDir)) {
    throw new Error(`CSP hashes: no prerendered HTML at ${appHtmlDir}`);
  }
  const routes = new Map();
  let notFound = [];
  for (const file of walk(appHtmlDir)) {
    const html = fs.readFileSync(file, "utf8");
    const hashes = hashesForHtml(html);
    if (hashes.length === 0) continue;
    const route = routeFor(file);
    if (route === "/_not-found") notFound = hashes;
    else routes.set(route, hashes);
  }
  if (routes.size === 0) {
    throw new Error("CSP hashes: no routes with inline scripts were found");
  }
  if (notFound.length === 0) {
    // The 404 document is always prerendered; falling back to the union of all
    // hashes would be wrong, so fail loudly instead.
    throw new Error("CSP hashes: the not-found document has no inline scripts");
  }
  return { routes, notFound };
}

/** Replace only the script-src directive, preserving every other directive. */
function withScriptSrc(csp, source) {
  const directives = csp
    .split(";")
    .map((part) => part.trim())
    .filter(Boolean);
  const next = directives.filter((part) => !part.startsWith("script-src "));
  next.push(`script-src ${source}`);
  return next.join("; ");
}

function findManifests() {
  const manifests = [];
  const primary = path.join(nextDir, "routes-manifest.json");
  if (fs.existsSync(primary)) manifests.push(primary);
  const standalone = path.join(nextDir, "standalone");
  if (fs.existsSync(standalone)) {
    const stack = [standalone];
    while (stack.length > 0) {
      const dir = stack.pop();
      for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
        const full = path.join(dir, entry.name);
        if (entry.isDirectory()) {
          if (entry.name === "node_modules") continue;
          stack.push(full);
        } else if (entry.name === "routes-manifest.json") {
          if (full !== primary) manifests.push(full);
        }
      }
    }
  }
  return manifests;
}

function patchManifest(manifestPath, { routes, notFound }, cloudflareScript) {
  const manifest = JSON.parse(fs.readFileSync(manifestPath, "utf8"));
  const headers = manifest.headers;
  if (!Array.isArray(headers)) {
    throw new Error(`CSP hashes: ${manifestPath} has no headers array`);
  }

  const catchAllIndex = headers.findIndex((rule) =>
    Array.isArray(rule.headers) &&
    rule.headers.some(
      (header) =>
        header.key === "Content-Security-Policy" && header.value.includes("script-src")
    )
  );
  if (catchAllIndex === -1) {
    throw new Error(`CSP hashes: ${manifestPath} has no Content-Security-Policy rule`);
  }

  const catchAll = headers[catchAllIndex];
  const cspHeader = catchAll.headers.find((h) => h.key === "Content-Security-Policy");
  const notFoundSource = ["'self'", ...notFound, cloudflareScript].join(" ");
  cspHeader.value = withScriptSrc(cspHeader.value, notFoundSource);
  // Keep the catch-all lightweight and make it the first rule; per-route rules
  // are appended after it so the stricter hash list wins either way the server
  // merges matching rules (overwrite or append/intersection).
  headers.splice(catchAllIndex, 1);
  headers.unshift(catchAll);

  // Dynamic routes render per request, so their inline flight payload carries
  // request data (a slug, a note id) and cannot be hashed at build time. They
  // are few and carry no user-authored HTML, so they keep 'unsafe-inline'.
  // Everything prerendered above stays on the strict hash allowlist.
  const dynamicSource = ["'self'", "'unsafe-inline'", cloudflareScript].join(" ");
  const dynamicRules = dynamicRouteSources().map((source) => ({
    source,
    headers: [
      {
        key: "Content-Security-Policy",
        value: withScriptSrc(cspHeader.value, dynamicSource),
      },
    ],
  }));

  const routeRules = [...routes.entries()]
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([route, hashes]) => ({
      source: route,
      headers: [
        {
          key: "Content-Security-Policy",
          value: withScriptSrc(
            cspHeader.value,
            ["'self'", ...hashes, cloudflareScript].join(" ")
          ),
        },
      ],
    }));

  manifest.headers = [catchAll, ...dynamicRules, ...routeRules];
  fs.writeFileSync(manifestPath, JSON.stringify(manifest));
  return routeRules.length;
}

const { routes, notFound } = buildRouteHashes();
const cloudflareScript = "https://static.cloudflareinsights.com";
const manifests = findManifests();
if (manifests.length === 0) {
  throw new Error("CSP hashes: no routes-manifest.json was found");
}
let patched = 0;
for (const manifest of manifests) {
  patched += patchManifest(manifest, { routes, notFound }, cloudflareScript);
}
console.log(
  `csp-hashes: ${routes.size} routes, ${notFound.length} not-found hashes, ${manifests.length} manifest(s)`
);
