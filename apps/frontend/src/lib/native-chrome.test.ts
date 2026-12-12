import { afterEach, describe, expect, it, vi } from "vitest";
import { syncNativeChrome } from "./native-chrome";

type WindowWithChrome = Window & { PrysmChrome?: { setBaseColor?: (hex: string) => void } };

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
});
