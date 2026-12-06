import { describe, expect, it, vi } from "vitest";

import { ackSuggestions, addBackupSource, importOnce, updateBackupPolicy } from "./backup";
import { createApiClient } from "./client";

function jsonClient(body: unknown = {}) {
  const fetcher = vi
    .fn<typeof fetch>()
    .mockImplementation(async () => new Response(JSON.stringify(body), { status: 200 }));
  return { client: createApiClient({ baseUrl: "/api", fetcher }), fetcher };
}

function sent(fetcher: ReturnType<typeof jsonClient>["fetcher"], index = 0) {
  const [url, init] = fetcher.mock.calls[index];
  return { body: init?.body ? JSON.parse(String(init.body)) : undefined, method: init?.method, url };
}

describe("backup api", () => {
  it("imports a folder once", async () => {
    const { client, fetcher } = jsonClient({ id: "src_1", one_shot: true });

    await importOnce("/home/me/Pictures/Viaje", client);

    expect(sent(fetcher)).toEqual({
      body: { path: "/home/me/Pictures/Viaje" },
      method: "POST",
      url: "/api/backup/import-once",
    });
  });

  it("acknowledges suggestions", async () => {
    const { client, fetcher } = jsonClient();

    await ackSuggestions(client);

    expect(sent(fetcher)).toEqual({ body: undefined, method: "POST", url: "/api/backup/suggestions/ack" });
  });

  it("adds sources with since_ms and keeps the old call shape", async () => {
    const { client, fetcher } = jsonClient();

    await addBackupSource("/a", undefined, client);
    await addBackupSource("/b", "Fotos", client, { since_ms: 1_700_000_000_000 });

    expect(sent(fetcher, 0).body).toEqual({ path: "/a" });
    expect(sent(fetcher, 1).body).toEqual({ label: "Fotos", path: "/b", since_ms: 1_700_000_000_000 });
  });

  it("patches the new policy flags", async () => {
    const { client, fetcher } = jsonClient();

    await updateBackupPolicy({ camera_auto: false, include_videos: false }, client);

    expect(sent(fetcher)).toEqual({
      body: { camera_auto: false, include_videos: false },
      method: "PATCH",
      url: "/api/backup/policy",
    });
  });
});
