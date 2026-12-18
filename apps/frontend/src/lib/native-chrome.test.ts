import { afterEach, describe, expect, it, vi } from "vitest";
import {
  applyNativeInsets,
  consumeNativeAction,
  markNativeWebReady,
  normalizeNativeInsets,
  syncNativeChrome,
  syncNativeInsetsFromBridge,
} from "./native-chrome";

type WindowWithChrome = Window & {
  PrysmChrome?: {
    setBaseColor?: (hex: string) => void;
    consumeAction?: () => string;
    setWebReady?: () => void;
    getInsets?: () => string;
  };
};

function withBridge(setBaseColor: (hex: string) => void) {
  (window as WindowWithChrome).PrysmChrome = { setBaseColor };
}

afterEach(() => {
  delete (window as WindowWithChrome).PrysmChrome;
  for (const side of ["top", "right", "bottom", "left"]) {
    document.documentElement.style.removeProperty(`--native-safe-${side}`);
  }
});

describe("native insets", () => {
  it("normalizes, clamps and rounds inset values", () => {
    expect(
      normalizeNativeInsets({ top: 24.4, right: "-3", bottom: "48", left: null }),
    ).toEqual({ top: 24, right: 0, bottom: 48, left: 0 });
    expect(normalizeNativeInsets("nope")).toEqual({ top: 0, right: 0, bottom: 0, left: 0 });
  });

  it("mirrors insets into the shared CSS variables", () => {
    applyNativeInsets({ top: 32, right: 0, bottom: 16, left: 4 });
    const style = document.documentElement.style;
    expect(style.getPropertyValue("--native-safe-top")).toBe("32px");
    expect(style.getPropertyValue("--native-safe-bottom")).toBe("16px");
    expect(style.getPropertyValue("--native-safe-left")).toBe("4px");
    expect(style.getPropertyValue("--native-safe-right")).toBe("0px");
  });

  it("reads the current insets from the Android bridge on startup", () => {
    (window as WindowWithChrome).PrysmChrome = {
      getInsets: () => JSON.stringify({ top: 28, right: 0, bottom: 20, left: 0 }),
    };
    expect(syncNativeInsetsFromBridge()).toEqual({ top: 28, right: 0, bottom: 20, left: 0 });
    expect(document.documentElement.style.getPropertyValue("--native-safe-bottom")).toBe("20px");
  });

  it("clears stale insets when the bridge is absent or returns bad JSON", () => {
    document.documentElement.style.setProperty("--native-safe-top", "30px");
    expect(syncNativeInsetsFromBridge()).toEqual({ top: 0, right: 0, bottom: 0, left: 0 });
    expect(document.documentElement.style.getPropertyValue("--native-safe-top")).toBe("0px");

    (window as WindowWithChrome).PrysmChrome = { getInsets: () => "{bad" };
    expect(syncNativeInsetsFromBridge()).toEqual({ top: 0, right: 0, bottom: 0, left: 0 });
  });
});

describe("syncNativeChrome", () => {
  it("forwards the theme base colour to the Android shell", () => {
    const setBaseColor = vi.fn();
    withBridge(setBaseColor);

    syncNativeChrome(" #0E121D ");

    expect(setBaseColor).toHaveBeenCalledWith("#0E121D");
  });

  it("does nothing in a browser without the native bridge", () => {
    expect(() => syncNativeChrome("#0E121D")).not.toThrow();
  });

  it("drops values that are not a plain six digit hex colour", () => {
    const setBaseColor = vi.fn();
    withBridge(setBaseColor);

    syncNativeChrome("#fff");
    syncNativeChrome("rgb(14, 18, 29)");
    syncNativeChrome("");

    expect(setBaseColor).not.toHaveBeenCalled();
  });

  it("swallows a bridge that throws so a theme switch still works", () => {
    withBridge(() => {
      throw new Error("webview gone");
    });

    expect(() => syncNativeChrome("#0E121D")).not.toThrow();
  });

  it("reads and trims a queued widget action from the Android bridge", () => {
    (window as WindowWithChrome).PrysmChrome = { consumeAction: () => " new-task " };
    expect(consumeNativeAction()).toBe("new-task");
  });

  it("returns null when no widget action is queued or the bridge is absent", () => {
    expect(consumeNativeAction()).toBeNull();
    (window as WindowWithChrome).PrysmChrome = { consumeAction: () => "" };
    expect(consumeNativeAction()).toBeNull();
  });

  it("marks the web listener ready for warm widget actions", () => {
    const setWebReady = vi.fn();
    (window as WindowWithChrome).PrysmChrome = { setWebReady };
    markNativeWebReady();
    expect(setWebReady).toHaveBeenCalledTimes(1);
  });
});
