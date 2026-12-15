/**
 * Android shell chrome.
 *
 * The Capacitor shell insets its WebView below the status bar and above the
 * navigation bar (Android 15 edge-to-edge means the page itself cannot see
 * those bars: `env(safe-area-inset-*)` stays 0 in a WebView). The padding is
 * painted with the WebView background colour, so the shell exposes
 * `PrysmChrome.setBaseColor` for the web app to keep those strips in the
 * current theme instead of a fixed brand black.
 */
type ChromeBridge = {
  setBaseColor?: (hex: string) => void;
  consumeAction?: () => string;
  setWebReady?: () => void;
};

export const NATIVE_PENDING_ACTION_KEY = "prysm.native.pendingAction";

function chromeBridge(): ChromeBridge | undefined {
  if (typeof window === "undefined") return undefined;
  return (window as unknown as { PrysmChrome?: ChromeBridge }).PrysmChrome;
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
