import { renderHook, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { createApiClient } from "../../api/client";
import { readVaultWithRetry, useAppGate } from "../../features/onboarding/useAppGate";

const signedOut = {
  state: "signed_out",
  vault_id: null,
  created_at: null,
  recovery_kit_saved: false,
  devices_count: 0,
  usage: { files: 0, bytes: 0 },
  other_vaults: 0,
  recovery_kit_stale: false,
  reason: null,
  creation: null,
};

function ok(body: unknown): Response {
  return new Response(JSON.stringify(body), { status: 200, headers: { "content-type": "application/json" } });
}

function unavailable(): Response {
  return new Response(JSON.stringify({ detail: "starting" }), {
    status: 503,
    headers: { "content-type": "application/json" },
  });
}

/** A fetch that never settles unless its signal aborts (the API hung on its first request). */
function hanging(_input: RequestInfo | URL, init?: RequestInit): Promise<Response> {
  return new Promise((_resolve, reject) => {
    init?.signal?.addEventListener("abort", () => reject(init.signal?.reason ?? new Error("aborted")));
  });
}

const noWait = { retryDelaysMs: [0, 0, 0], sleep: () => Promise.resolve() };

afterEach(() => {
  window.localStorage.clear();
});

describe("readVaultWithRetry", () => {
  it("retries a failed first read and returns the vault", async () => {
    const fetcher = vi.fn<typeof fetch>().mockResolvedValueOnce(unavailable()).mockResolvedValueOnce(ok(signedOut));
    const vault = await readVaultWithRetry(createApiClient({ baseUrl: "/api", fetcher }), noWait);
    expect(vault?.state).toBe("signed_out");
    expect(fetcher).toHaveBeenCalledTimes(2);
  });

  it("times out a hung read instead of waiting forever", async () => {
    const fetcher = vi.fn<typeof fetch>(hanging);
    const vault = await readVaultWithRetry(createApiClient({ baseUrl: "/api", fetcher }), { ...noWait, timeoutMs: 10 });
    expect(vault).toBeNull();
    expect(fetcher).toHaveBeenCalledTimes(4);
  });
});

describe("useAppGate", () => {
  it("reaches first run on a new profile even when the first read fails", async () => {
    const fetcher = vi.fn<typeof fetch>().mockResolvedValueOnce(unavailable()).mockResolvedValue(ok(signedOut));
    const client = createApiClient({ baseUrl: "/api", fetcher });
    const { result } = renderHook(() => useAppGate(client, noWait));
    await waitFor(() => expect(result.current.gate).toEqual({ kind: "first-run" }));
    expect(window.localStorage.getItem("bento:gate")).toBeNull();
  });

  it("explains an unreachable API on a new profile instead of skipping setup", async () => {
    const fetcher = vi.fn<typeof fetch>().mockResolvedValue(unavailable());
    const client = createApiClient({ baseUrl: "/api", fetcher });
    const { result } = renderHook(() => useAppGate(client, noWait));
    await waitFor(() => expect(result.current.gate).toEqual({ kind: "unavailable" }));
    expect(window.localStorage.getItem("bento:gate")).toBeNull();
  });

  it("keeps the library open for a profile that already reached it", async () => {
    window.localStorage.setItem("bento:gate", "app");
    const fetcher = vi.fn<typeof fetch>().mockResolvedValue(unavailable());
    const client = createApiClient({ baseUrl: "/api", fetcher });
    const { result } = renderHook(() => useAppGate(client, noWait));
    await waitFor(() => expect(fetcher).toHaveBeenCalledTimes(4));
    expect(result.current.gate).toEqual({ kind: "app", vault: null });
  });
});
