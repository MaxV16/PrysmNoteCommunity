import { afterEach, describe, expect, it, vi } from "vitest";
import {
  consumeNativeAction,
  markNativeWebReady,
  syncNativeChrome,
} from "./native-chrome";

type WindowWithChrome = Window & {
  PrysmChrome?: {
    setBaseColor?: (hex: string) => void;
    consumeAction?: () => string;
    setWebReady?: () => void;
  };
};

function withBridge(setBaseColor: (hex: string) => void) {
  (window as WindowWithChrome).PrysmChrome = { setBaseColor };
}

afterEach(() => {
  delete (window as WindowWithChrome).PrysmChrome;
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
