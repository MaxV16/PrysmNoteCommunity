import { describe, it, expect, afterEach, vi } from "vitest";

afterEach(() => {
  vi.unstubAllGlobals();
  try {
    window.localStorage.clear();
  } catch {
    // Storage unavailable in this environment.
  }
});

function stubLocation() {
  const location = {
    origin: "https://prysmnote.com",
    href: "https://prysmnote.com/login",
    replace: vi.fn(),
  };
  vi.stubGlobal("location", location);
  return location;
}

/**
 * Android can reclaim the WebView while the user is in the browser, so the
 * return deep link sometimes lands in a fresh JS context. These tests import a
 * fresh module copy (vitest isolates files) and rely only on what was persisted.
 */
describe("mobile SSO after a WebView restart", () => {
  it("redeems a code whose nonce survived in storage", async () => {
    window.localStorage.setItem(
      "prysm.sso.pending",
      JSON.stringify({ nonce: "kept-nonce", at: Date.now() }),
    );
    const location = stubLocation();
    const fetchMock = vi.fn().mockResolvedValue({ ok: true, status: 200 });
    vi.stubGlobal("fetch", fetchMock);

    const { handleMobileUrl } = await import("./capbridge");
    handleMobileUrl("com.prysmnote.app://oauth/client?code=restart&nonce=kept-nonce");

    await vi.waitFor(() => expect(location.replace).toHaveBeenCalledWith("/"));
    expect(window.localStorage.getItem("prysm.sso.pending")).toBeNull();
  });

  it("ignores a nonce that is older than the sign-in window", async () => {
    window.localStorage.setItem(
      "prysm.sso.pending",
      JSON.stringify({ nonce: "stale-nonce", at: Date.now() - 11 * 60 * 1000 }),
    );
    const location = stubLocation();
    const fetchMock = vi.fn().mockResolvedValue({ ok: true, status: 200 });
    vi.stubGlobal("fetch", fetchMock);

    const { handleMobileUrl } = await import("./capbridge");
    handleMobileUrl("com.prysmnote.app://oauth/client?code=old&nonce=stale-nonce");

    expect(fetchMock).not.toHaveBeenCalled();
    expect(location.replace).not.toHaveBeenCalled();
  });
});
