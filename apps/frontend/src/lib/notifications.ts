"use client";

import { useCallback, useEffect, useState } from "react";
import { api } from "@/lib/api";
import { ensureServiceWorker } from "@/lib/service-worker";

export interface NotificationPrefs {
  inapp_reminders: boolean;
  reminder_time: string;
  email_reminders: boolean;
  due_alerts: boolean;
  email_digest: boolean;
  push_enabled: boolean;
  sound: boolean;
}

export const DEFAULT_PREFS: NotificationPrefs = {
  inapp_reminders: true,
  reminder_time: "20:00",
  email_reminders: false,
  due_alerts: true,
  email_digest: false,
  push_enabled: false,
  sound: true,
};

const SOUND_KEY = "prysm_notif_sound";
const REMINDER_TIME_KEY = "prysm_notif_reminder_time";
// Settings, the task drawer and the reminder engine each call
// useNotificationPrefs(). Broadcast optimistic patches so every mounted copy
// reacts immediately instead of waiting for a reload.
const PREFS_EVENT = "prysm:notification-prefs-updated";

function broadcastPrefs(patch: Partial<NotificationPrefs>) {
  if (typeof window === "undefined") return;
  try {
    window.dispatchEvent(new CustomEvent(PREFS_EVENT, { detail: patch }));
  } catch {
    /* older WebView: the next mount still loads the saved prefs */
  }
}

export function setSoundLocal(value: boolean) {
  try {
    localStorage.setItem(SOUND_KEY, JSON.stringify(value));
  } catch {}
}

/**
 * Cache the server reminder time locally so a task form opened before the prefs
 * request finishes can still suggest the user's usual time.
 */
export function setReminderTimeLocal(value: string) {
  try {
    localStorage.setItem(REMINDER_TIME_KEY, value);
  } catch {}
}

/** The last known global reminder time (HH:MM), defaulting to 20:00. */
export function getDefaultReminderTime(): string {
  if (typeof window === "undefined") return DEFAULT_PREFS.reminder_time;
  try {
    const raw = localStorage.getItem(REMINDER_TIME_KEY);
    return raw && /^\d{2}:\d{2}$/.test(raw) ? raw : DEFAULT_PREFS.reminder_time;
  } catch {
    return DEFAULT_PREFS.reminder_time;
  }
}

/** True when this environment can show a real system notification. */
export function notificationsSupported(): boolean {
  return typeof window !== "undefined" && "Notification" in window;
}

/** Current Notification permission, or "unsupported" when the API is missing. */
export function notificationPermission(): NotificationPermission | "unsupported" {
  if (!notificationsSupported()) return "unsupported";
  return Notification.permission;
}

/**
 * Ask for notification permission (call from a user gesture). Returns true when
 * notifications are allowed. Never throws.
 */
export async function requestNotificationPermission(): Promise<boolean> {
  if (!notificationsSupported()) return false;
  try {
    const perm = await Notification.requestPermission();
    return perm === "granted";
  } catch {
    return false;
  }
}

/**
 * Deliver a reminder as a real system notification. Best-effort: returns false
 * (and does nothing) when permission is missing, so callers keep the in-app
 * card as the always-on fallback.
 *
 * Prefer the service worker registration: `new Notification(...)` throws or is
 * ignored on Android Chrome/Brave and is unsupported on iOS/WebKit, while
 * `ServiceWorkerRegistration.showNotification` is the supported path there.
 */
export async function showSystemNotification(title: string, body: string): Promise<boolean> {
  if (notificationPermission() !== "granted") return false;

  if (typeof navigator !== "undefined" && "serviceWorker" in navigator) {
    try {
      const reg = await navigator.serviceWorker.getRegistration();
      if (reg && "showNotification" in reg) {
        await reg.showNotification(title, { body, tag: "prysm-reminder" });
        return true;
      }
    } catch {}
  }

  try {
    const notification = new Notification(title, { body, tag: "prysm-reminder" });
    notification.onclick = () => {
      try {
        window.focus();
        notification.close();
      } catch {}
    };
    return true;
  } catch {
    return false;
  }
}

export async function registerServiceWorker(): Promise<boolean> {
  return (await ensureServiceWorker()) !== null;
}

/**
 * Subscribe the current browser to Web Push using the backend's VAPID key, then
 * persist the subscription. Returns true on success.
 */
export async function subscribeToPush(): Promise<boolean> {
  if (typeof window === "undefined" || !("serviceWorker" in navigator)) return false;
  try {
    const sw = await registerServiceWorker();
    if (!sw) return false;
    const reg = await navigator.serviceWorker.ready;
    const { public_key } = await api.get<{ public_key: string }>("/notifications/vapid-public-key");
    if (!public_key) return false;
    let sub = await reg.pushManager.getSubscription();
    if (!sub) {
      const keyBytes = Uint8Array.from(atob(public_key), (c) => c.charCodeAt(0));
      sub = await reg.pushManager.subscribe({
        userVisibleOnly: true,
        applicationServerKey: keyBytes,
      });
    }
    const json = sub.toJSON();
    if (!json.endpoint || !json.keys) return false;
    await api.post("/notifications/subscribe", {
      endpoint: json.endpoint,
      p256dh: json.keys.p256dh,
      auth: json.keys.auth,
    });
    return true;
  } catch {
    return false;
  }
}

export async function unsubscribeFromPush(): Promise<boolean> {
  if (typeof window === "undefined" || !("serviceWorker" in navigator)) return false;
  try {
    const reg = await navigator.serviceWorker.ready;
    const sub = await reg.pushManager.getSubscription();
    if (sub && sub.toJSON().endpoint) {
      await api.delete(`/notifications/subscribe?endpoint=${encodeURIComponent(sub.toJSON().endpoint!)}`);
    }
    if (sub) await sub.unsubscribe();
    return true;
  } catch {
    return false;
  }
}

/**
 * Server-backed notification prefs with a localStorage fallback so the app works
 * offline. The `sound` value is mirrored to `prysm_notif_sound` (read by the
 * task-completion sound gate).
 */
export function useNotificationPrefs() {
  const [prefs, setPrefs] = useState<NotificationPrefs>(() => {
    if (typeof window === "undefined") return DEFAULT_PREFS;
    try {
      const raw = localStorage.getItem(SOUND_KEY);
      const time = localStorage.getItem(REMINDER_TIME_KEY);
      return {
        ...DEFAULT_PREFS,
        sound: raw === null ? true : raw === "true",
        reminder_time:
          time && /^\d{2}:\d{2}$/.test(time) ? time : DEFAULT_PREFS.reminder_time,
      };
    } catch {
      return DEFAULT_PREFS;
    }
  });
  const [loaded, setLoaded] = useState(false);

  useEffect(() => {
    let cancelled = false;
    const request = api.get<Partial<NotificationPrefs>>("/notifications/prefs");
    if (!request || typeof request.then !== "function") {
      setLoaded(true);
      return () => {
        cancelled = true;
      };
    }
    request
      .then((data) => {
        if (cancelled || !data) return;
        setPrefs((prev) => ({ ...prev, ...data }));
        if (data.sound !== undefined) setSoundLocal(data.sound);
        if (data.reminder_time !== undefined) setReminderTimeLocal(data.reminder_time);
      })
      .catch(() => {})
      .finally(() => {
        if (!cancelled) setLoaded(true);
      });
    return () => {
      cancelled = true;
    };
  }, []);

  useEffect(() => {
    const onPrefs = (event: Event) => {
      const patch = (event as CustomEvent<Partial<NotificationPrefs>>).detail;
      if (!patch || typeof patch !== "object") return;
      setPrefs((prev) => {
        const next = { ...prev, ...patch };
        if (patch.sound !== undefined) setSoundLocal(next.sound);
        if (patch.reminder_time !== undefined) setReminderTimeLocal(next.reminder_time);
        return next;
      });
    };
    window.addEventListener(PREFS_EVENT, onPrefs);
    return () => window.removeEventListener(PREFS_EVENT, onPrefs);
  }, []);

  const update = useCallback(async (patch: Partial<NotificationPrefs>) => {
    setPrefs((prev) => {
      const next = { ...prev, ...patch };
      if (patch.sound !== undefined) setSoundLocal(next.sound);
      if (patch.reminder_time !== undefined) setReminderTimeLocal(next.reminder_time);
      return next;
    });
    broadcastPrefs(patch);
    try {
      const saved = await api.patch<NotificationPrefs>("/notifications/prefs", patch);
      if (!saved) return false;
      setPrefs((prev) => ({ ...prev, ...saved }));
      setSoundLocal(saved.sound);
      setReminderTimeLocal(saved.reminder_time);
      broadcastPrefs(saved);
      return true;
    } catch {
      return false;
    }
  }, []);

  return { prefs, update, loaded };
}
