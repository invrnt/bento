import { describe, expect, it, vi } from "vitest";

import { createSearchApi } from "./search";

describe("search api device filter", () => {
  it("sends device_id when set", async () => {
    const fetcher = vi
      .fn<typeof fetch>()
      .mockImplementation(
        async () => new Response(JSON.stringify({ facets: [], items: [], next_cursor: null }), { status: 200 }),
      );
    const api = createSearchApi({ baseUrl: "/api", fetcher });

    await api.search({ deviceId: "dev_1", q: "playa", type: "photo" });

    expect(fetcher).toHaveBeenCalledWith("/api/search?q=playa&type=photo&device_id=dev_1", expect.anything());
  });
});
