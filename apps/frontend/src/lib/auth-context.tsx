"use client";

import { createContext, useContext, useState, useCallback, useEffect, useLayoutEffect, useMemo, useRef, type ReactNode } from "react";
import type { User } from "@/types/user";
import { clearUserData } from "@/lib/clear-user-data";
import { refreshSessionCookie, tryRefresh } from "@/lib/api";

const API_URL = process.env.NEXT_PUBLIC_API_URL || "http://localhost:8000/api";

// Seeding the user from a persisted snapshot before paint lets a returning
// visitor skip the full-screen spinner; the network check below still runs and
// clears the snapshot if the session is gone.
const useIsoLayoutEffect = typeof window === "undefined" ? useEffect : useLayoutEffect;

interface AuthContextValue {
  user: User | null;
  loading: boolean;
  login: (email: string, password: string) => Promise<void>;
  register: (email: string, password: string, displayName?: string, turnstileToken?: string, riskProfile?: Record<string, unknown> | null) => Promise<{ requiresVerification: boolean }>;
  logout: () => void;
  refreshSession: () => Promise<boolean>;
}

const AuthContext = createContext<AuthContextValue | null>(null);

/** Thrown when a correct password is rejected because the email isn't verified yet. */
export class EmailNotVerifiedError extends Error {
  constructor() {
    super("email_not_verified");
    this.name = "EmailNotVerifiedError";
  }
}

// Tracks the last authenticated account so we only clear user-owned local state
// (API keys, filters, etc.) when the ACCOUNT actually changes - not on every
// re-login to the same account. Re-login after a session expiry (or a container
// restart) must not wipe your saved AI provider keys.
const USER_ID_KEY = "prysm_user_id";
const USER_SNAPSHOT_KEY = "prysm_user_snapshot";

function getStoredUserId(): string | null {
  try {
    return localStorage.getItem(USER_ID_KEY);
  } catch {
    return null;
  }
}

function readUserSnapshot(): User | null {
  try {
    const raw = localStorage.getItem(USER_SNAPSHOT_KEY);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as User | null;
    if (!parsed || typeof parsed !== "object" || !parsed.id) return null;
    return parsed;
  } catch {
    return null;
  }
}

function rememberUserSnapshot(user: User | null): void {
  try {
    if (user) localStorage.setItem(USER_SNAPSHOT_KEY, JSON.stringify(user));
    else localStorage.removeItem(USER_SNAPSHOT_KEY);
  } catch {
    /* storage unavailable */
  }
}

function rememberUser(userId: string | undefined): void {
  try {
    if (userId) localStorage.setItem(USER_ID_KEY, userId);
  } catch {
    /* storage unavailable */
  }
}

/**
 * True only for an explicit "not signed in" answer. A 5xx/429 or a network
 * error is transient (the backend container restarting during a deploy, an
 * edge blip) and must never end the session: the snapshot is kept and the next
 * check recovers.
 */

export function AuthProvider({ children }: { children: ReactNode }) {
  const [user, setUser] = useState<User | null>(null);
  const [loading, setLoading] = useState(true);
  // Bumped on every explicit login/register/logout so a slow boot-time
  // `/auth/session` probe cannot apply its stale answer over the new session.
  const authEpochRef = useRef(0);

  useIsoLayoutEffect(() => {
    const snapshot = readUserSnapshot();
    if (snapshot) {
      setUser(snapshot);
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    const epoch = authEpochRef.current;
    const stale = () => authEpochRef.current !== epoch;
    (async () => {
      // `/auth/session` answers 200 either way ("are you signed in?"), unlike
      // `/auth/me`, which replies 401 for a logged-out visitor. Public marketing
      // pages boot this provider too, and the 401 path logged four console
      // errors per anonymous visit (me, both refresh attempts, billing).
      const readSession = async () => {
        const res = await fetch(`${API_URL}/auth/session`, { credentials: "include" });
        if (!res.ok) return null;
        return (await res.json()) as {
          authenticated?: boolean;
          refreshable?: boolean;
          user?: User;
        };
      };
      try {
        const session = await readSession();
        if (stale()) return;
        if (!session) {
          // Transient failure: preserve the seeded snapshot/user.
        } else if (session.authenticated && session.user) {
          rememberUserSnapshot(session.user);
          setUser(session.user);
        } else if (session.refreshable) {
          // The access token is expired/invalid: try the 7-day refresh cookie
          // once. Only an explicit unauthenticated answer ends the session; a
          // transient 5xx/network error keeps the snapshot so a deploy-window
          // blip cannot log the user out.
          const outcome = await refreshSessionCookie();
          if (stale()) return;
          if (outcome === "ok") {
            const retry = await readSession();
            if (stale()) return;
            if (retry?.authenticated && retry.user) {
              rememberUserSnapshot(retry.user);
              setUser(retry.user);
            } else if (retry) {
              rememberUserSnapshot(null);
              setUser(null);
            }
          } else if (outcome === "unauthenticated") {
            // A bare 401 is not proof the session is over (a clock boundary on
            // the access token or a moment of backend unavailability produced
            // exactly that). Ask the server once more: it reports `refreshable`
            // from the actual refresh-token state, so only a definitive "no
            // access token and no usable refresh cookie" clears the user.
            const confirm = await readSession().catch(() => null);
            if (stale()) return;
            if (confirm?.authenticated && confirm.user) {
              rememberUserSnapshot(confirm.user);
              setUser(confirm.user);
            } else if (confirm && !confirm.refreshable) {
              rememberUserSnapshot(null);
              setUser(null);
            }
            // Otherwise keep the snapshot: retry on the next check.
          }
        } else {
          // No session and no refresh cookie: definitively logged out.
          rememberUserSnapshot(null);
          setUser(null);
        }
      } catch {
        // Network error: keep the snapshot.
      }
      if (!stale()) setLoading(false);
    })();
  }, []);

  const login = useCallback(async (email: string, password: string) => {
    const res = await fetch(`${API_URL}/auth/login`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      credentials: "include",
      body: JSON.stringify({ email, password }),
    });
    if (!res.ok) {
      if (res.status === 403) throw new EmailNotVerifiedError();
      const err = await res.json().catch(() => ({ detail: "Login failed" }));
      throw new Error(err.detail || "Login failed");
    }
    const data = await res.json();
    // Account change: only wipe local state (incl. API keys) if this login is for
    // a DIFFERENT account than the one stored. Re-login to the same account keeps
    // the user's cached provider keys.
    const prevUserId = getStoredUserId();
    if (prevUserId && prevUserId !== data.id) {
      clearUserData();
    }
    authEpochRef.current += 1;
    rememberUser(data.id);
    rememberUserSnapshot(data as User);
    setUser(data as User);
  }, []);

  const register = useCallback(
    async (email: string, password: string, displayName?: string, turnstileToken?: string, riskProfile?: Record<string, unknown> | null) => {
      const res = await fetch(`${API_URL}/auth/register`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        credentials: "include",
        body: JSON.stringify({
          email,
          password,
          display_name: displayName,
          turnstile_token: turnstileToken,
          risk_profile: riskProfile,
        }),
      });
      if (!res.ok) {
        const body = await res.json().catch(() => ({ detail: "Registration failed" }));
        const e = new Error(
          typeof body.detail === "string" ? body.detail : body.detail?.message || "Registration failed"
        ) as Error & { code?: string; score?: number; reference?: string; status?: number };
        e.code = body.detail?.code;
        e.score = body.detail?.score;
        e.reference = body.detail?.reference;
        e.status = res.status;
        throw e;
      }
      const data = await res.json();
      // When the deployment requires email confirmation, register does NOT log
      // the user in - they must click the emailed verification link first.
      if (data.requires_verification) {
        return { requiresVerification: true };
      }
      const prevUserId = getStoredUserId();
      if (prevUserId && prevUserId !== data.id) {
        clearUserData();
      }
      authEpochRef.current += 1;
      rememberUser(data.id);
      rememberUserSnapshot(data as User);
      setUser(data as User);
      return { requiresVerification: false };
    },
    []
  );

  const logout = useCallback(async () => {
    authEpochRef.current += 1;
    await fetch(`${API_URL}/auth/logout`, { method: "POST", credentials: "include" }).catch(() => {});
    clearUserData();
    localStorage.removeItem(USER_ID_KEY);
    rememberUserSnapshot(null);
    setUser(null);
  }, []);

  const refreshSession = useCallback(async () => {
    const outcome = await tryRefresh();
    if (outcome === "ok") {
      const meRes = await fetch(`${API_URL}/auth/me`, { credentials: "include" });
      if (meRes.ok) {
        const me = (await meRes.json()) as User;
        rememberUserSnapshot(me);
        setUser(me);
        return true;
      }
    }
    return false;
  }, []);

  const value = useMemo(
    () => ({ user, loading, login, register, logout, refreshSession }),
    [user, loading, login, register, logout, refreshSession]
  );

  return (
    <AuthContext.Provider value={value}>
      {children}
    </AuthContext.Provider>
  );
}

export function useAuth() {
  const ctx = useContext(AuthContext);
  if (!ctx) throw new Error("useAuth must be used within AuthProvider");
  return ctx;
}
