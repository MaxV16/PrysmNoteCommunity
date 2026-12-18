"use client";

import { useEffect } from "react";
import { initCapbridge } from "@/lib/capbridge";
import {
  applyNativeInsets,
  consumeNativeAction,
  markNativeWebReady,
  NATIVE_INSETS_EVENT,
  NATIVE_PENDING_ACTION_KEY,
  syncNativeInsetsFromBridge,
} from "@/lib/native-chrome";

function routeNativeAction(action: string): void {
  if (!action) return;
  const path = window.location.pathname;
  if (path === "/") {
    try {
      sessionStorage.setItem(NATIVE_PENDING_ACTION_KEY, action);
    } catch {
      // Storage can be blocked; the event below still reaches AppShell if mounted.
    }
    window.dispatchEvent(new CustomEvent("prysm-ui-action", { detail: action }));
    return;
  }
  if (action === "capture") {
    if (path !== "/capture") window.location.assign("/capture");
    return;
  }
  try {
    sessionStorage.setItem(NATIVE_PENDING_ACTION_KEY, action);
  } catch {
    // Still navigate home; the action degrades to opening the app.
  }
  window.location.assign("/");
}

/**
 * Mounted once in the root layout. Wires the Capacitor native bridges (SSO
 * deep links, hardware back button, keyboard, status bar) and the Android
 * shortcut-widget action queue when the app runs inside the WebView.
 */
export function CapbridgeInit() {
  useEffect(() => {
    initCapbridge();
    const onNativeAction = (event: Event) => {
      const detail = (event as CustomEvent<unknown>).detail;
      if (typeof detail === "string") routeNativeAction(detail);
      else if (detail && typeof (detail as { action?: unknown }).action === "string") {
        routeNativeAction((detail as { action: string }).action);
      }
    };
    const onNativeInsets = (event: Event) => {
      applyNativeInsets((event as CustomEvent<unknown>).detail);
    };
    window.addEventListener("prysm-native-action", onNativeAction);
    window.addEventListener(NATIVE_INSETS_EVENT, onNativeInsets);
    syncNativeInsetsFromBridge();
    const pending = consumeNativeAction();
    if (pending) routeNativeAction(pending);
    markNativeWebReady();
    return () => {
      window.removeEventListener("prysm-native-action", onNativeAction);
      window.removeEventListener(NATIVE_INSETS_EVENT, onNativeInsets);
    };
  }, []);
  return null;
}