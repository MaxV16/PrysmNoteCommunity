/**
 * Native shell chrome.
 *
 * The Android shell draws the WebView edge-to-edge behind the status bar and
 * navigation bar, then reports the real system bar / cutout insets in CSS px
 * through `PrysmChrome` (a WebView sees `env(safe-area-inset-*)` as 0 on
 * Android). The web layout mirrors them into `--native-safe-*`, which feed the
 * shared `--safe-*` tokens. iOS uses CSS `env()` directly.
 */
export type NativeInsets = {
  top: number;
  right: number;
  bottom: number;
  left: number;
};

type ChromeBridge = {
  setBaseColor?: (hex: string) => void;
  consumeAction?: () => string;
  setWebReady?: () => void;
  getInsets?: () => string;
};

export const NATIVE_PENDING_ACTION_KEY = "prysm.native.pendingAction";
export const NATIVE_INSETS_EVENT = "prysm-native-insets";

const EMPTY_INSETS: NativeInsets = { top: 0, right: 0, bottom: 0, left: 0 };
const INSET_VARS: Array<{ key: keyof NativeInsets; cssVar: string }> = [
  { key: "top", cssVar: "--native-safe-top" },
  { key: "right", cssVar: "--native-safe-right" },
  { key: "bottom", cssVar: "--native-safe-bottom" },
  { key: "left", cssVar: "--native-safe-left" },
];

function chromeBridge(): ChromeBridge | undefined {
  if (typeof window === "undefined") return undefined;
  return (window as unknown as { PrysmChrome?: ChromeBridge }).PrysmChrome;
}

function clampInset(value: unknown): number {
  const num = typeof value === "number" ? value : Number(value);
  if (!Number.isFinite(num) || num <= 0) return 0;
  return Math.round(num);
}

/** Normalizes an inset payload from the bridge or a native event. */
export function normalizeNativeInsets(raw: unknown): NativeInsets {
  if (!raw || typeof raw !== "object") return { ...EMPTY_INSETS };
  const value = raw as Partial<Record<keyof NativeInsets, unknown>>;
  return {
    top: clampInset(value.top),
    right: clampInset(value.right),
    bottom: clampInset(value.bottom),
    left: clampInset(value.left),
  };
}

/** Writes the inset values onto the document for the shared safe-area CSS. */
export function applyNativeInsets(raw: unknown): NativeInsets {
  const insets = normalizeNativeInsets(raw);
  if (typeof document !== "undefined") {
    const root = document.documentElement;
    for (const { key, cssVar } of INSET_VARS) {
      root.style.setProperty(cssVar, `${insets[key]}px`);
    }
  }
  return insets;
}

/** Reads the current insets synchronously from the Android shell bridge. */
export function syncNativeInsetsFromBridge(): NativeInsets {
  const bridge = chromeBridge();
  if (!bridge || typeof bridge.getInsets !== "function") return applyNativeInsets(EMPTY_INSETS);
  try {
    const raw = bridge.getInsets();
    const parsed: unknown = typeof raw === "string" ? JSON.parse(raw) : raw;
    return applyNativeInsets(parsed);
  } catch {
    return applyNativeInsets(EMPTY_INSETS);
  }
}

/** Reads and clears a shortcut action queued by an Android home-screen widget. */
export function consumeNativeAction(): string | null {
  const bridge = chromeBridge();
  if (!bridge || typeof bridge.consumeAction !== "function") return null;
  try {
    const action = bridge.consumeAction();
    return typeof action === "string" && action.trim() ? action.trim() : null;
  } catch {
    return null;
  }
}

/** Tells the Android shell the web listener is ready for warm widget actions. */
export function markNativeWebReady(): void {
  const bridge = chromeBridge();
  if (!bridge || typeof bridge.setWebReady !== "function") return;
  try {
    bridge.setWebReady();
  } catch {
    // A dead WebView bridge must never break startup.
  }
}

export function syncNativeChrome(color: string): void {
  const bridge = chromeBridge();
  if (!bridge || typeof bridge.setBaseColor !== "function") return;
  const hex = color.trim();
  if (!/^#[0-9a-fA-F]{6}$/.test(hex)) return;
  try {
    bridge.setBaseColor(hex);
  } catch {
    // A dead WebView bridge must never break a theme switch.
  }
}
