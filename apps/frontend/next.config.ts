import path from "path";
import fs from "fs";
import type { NextConfig } from "next";
import bundleAnalyzer from "@next/bundle-analyzer";


const uploadedImageOrigin = (() => {
  try {
    return new URL(process.env.NEXT_PUBLIC_API_URL || "").origin;
  } catch {
    return "";
  }
})();

const nextConfig: NextConfig = {
  output: "standalone",
  // The framework version is not useful to clients and only helps fingerprint
  // the stack, so do not advertise it.
  poweredByHeader: false,
  // Serve future raster content as modern formats first. Icons deliberately
  // stay PNG (favicon/apple-touch/PWA): WebP is not a valid <link rel="icon">
  // for every browser.
  images: {
    formats: ["image/avif", "image/webp"],
  },
  // Strict type/ESLint checks on production builds (CI + deploy), so a TS or
  // lint error fails the build instead of shipping. Local `next dev` keeps the
  // lenient settings for fast iteration (M5).
  typescript: {
    ignoreBuildErrors: process.env.NODE_ENV !== "production",
  },
  eslint: {
    ignoreDuringBuilds: process.env.NODE_ENV !== "production",
  },
  async headers() {
    const isProd = process.env.NODE_ENV === "production";
    // Local dev normally talks to localhost:8000, but smoke/test stacks run the
    // API on another loopback port. Allow that exact origin without opening the
    // policy to arbitrary hosts.
    let devApiOrigin = "";
    try {
      const apiUrl = new URL(process.env.NEXT_PUBLIC_API_URL || "");
      if (apiUrl.hostname === "localhost" || apiUrl.hostname === "127.0.0.1") {
        devApiOrigin = apiUrl.origin;
      }
    } catch {
      /* relative or missing URL: keep the default */
    }
    return [
      {
        source: "/(.*)",
        headers: [
          {
            key: "Content-Security-Policy",
            value: [
              "default-src 'self'",
              // Cloudflare Web Analytics beacon (static.cloudflareinsights.com)
              // is loaded as an afterInteractive script when
              // NEXT_PUBLIC_CF_ANALYTICS_BEACON is set.
              // Prerendered pages get an exact per-route sha256 allowlist from
              // scripts/csp-hashes.mjs after the build; the static value here is
              // the fallback used before that step (dev) and for unknown paths.
              "script-src 'self' https://static.cloudflareinsights.com" +
                (isProd ? "" : " 'unsafe-inline' 'unsafe-eval'"),
              "style-src 'self' 'unsafe-inline' https://fonts.googleapis.com",
              // TMDB hosts: posters/search thumbs/provider logos (image.tmdb.org)
              // + the TMDB attribution logo in the watchlist footer
              // (www.themoviedb.org).
              `img-src 'self' data: blob: https://image.tmdb.org https://www.themoviedb.org${uploadedImageOrigin ? ` ${uploadedImageOrigin}` : ""}`,
              "font-src 'self' https://fonts.gstatic.com data:",
              // Browser-side LLM calls go straight to the provider APIs, and the
              // Google Fonts stylesheet is loaded from its CDN. The google.com hosts
              // are required by the browser Web Speech API (SpeechRecognition) for
              // speech-to-text - not by app code - so keep them explicit, no wildcards.
              // Chrome has used https://speech.google.com and wss://www.google.com
              // across versions in addition to www.google.com / speech.googleapis.com.
              // cloudflareinsights.com serves the Web Analytics beacon's beacons
              // (sendBeacon -> https://cloudflareinsights.com/cdn-cgi/rum) once the
              // static.cloudflareinsights.com script is allowed above.
              "connect-src 'self' https://api.openai.com https://generativelanguage.googleapis.com https://api.deepseek.com https://openrouter.ai https://fonts.googleapis.com https://www.google.com https://speech.google.com https://speech.googleapis.com wss://www.google.com https://cloudflareinsights.com" +
                (isProd
                  ? ""
                  : ` http://localhost:8000${devApiOrigin && devApiOrigin !== "http://localhost:8000" ? ` ${devApiOrigin}` : ""}`),
              // Behind Cloudflare's proxy the page origin is always https, but if
              // nginx ever serves plain http (e.g. trailing-slash 307 redirects
              // from a mis-trusted X-Forwarded-Proto), upgrade any subresource
              // request to https - mirrors the backend middleware harden.
              ...(isProd ? ["upgrade-insecure-requests"] : []),
              "frame-ancestors 'none'",
              "frame-src 'none'",
              "object-src 'none'",
              "base-uri 'self'",
              "form-action 'self'",
            ].join("; "),
          },
          { key: "X-Content-Type-Options", value: "nosniff" },
          { key: "X-Frame-Options", value: "DENY" },
          { key: "Referrer-Policy", value: "strict-origin-when-cross-origin" },
          { key: "Permissions-Policy", value: "camera=(), microphone=(self), geolocation=()" },
          ...(isProd
            ? [{ key: "Strict-Transport-Security", value: "max-age=31536000; includeSubDomains" }]
            : []),
        ],
      },
    ];
  },
};

const withBundleAnalyzer = bundleAnalyzer({
  enabled: process.env.ANALYZE === "true",
});

export default withBundleAnalyzer(nextConfig);
