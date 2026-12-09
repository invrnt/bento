import { describe, expect, it, vi } from "vitest";

import { createApiClient } from "../../api/client";
import { cancelIndexRepair, getReindexEstimate, listJobs, retryJob, startIndexRepair } from "../../api/jobs";
import { getWorkSummary, pauseWork, resumeWork } from "../../api/work";

describe("jobs api", () => {
  it("uses the contracted jobs endpoints", async () => {
    const fetcher = vi.fn<typeof fetch>().mockResolvedValue(
      new Response(JSON.stringify({ items: [] }), {
        headers: { "content-type": "application/json" },
        status: 200,
      }),
    );
    const client = createApiClient({ baseUrl: "/api", fetcher });

    await listJobs({ limit: 10 }, client);

    expect(fetcher).toHaveBeenCalledWith("/api/jobs?limit=10", expect.any(Object));
  });

  it("posts failed job retries and missing-only index repairs", async () => {
    const fetcher = vi.fn<typeof fetch>().mockImplementation(() =>
      Promise.resolve(
        new Response(JSON.stringify({ id: "job 1" }), {
          headers: { "content-type": "application/json" },
          status: 200,
        }),
      ),
    );
    const client = createApiClient({ baseUrl: "/api", fetcher });

    await retryJob("job 1", client);
    await startIndexRepair("missing_only", client);
    await getReindexEstimate("missing_only", client);
    await cancelIndexRepair("rep 1", client);

    expect(fetcher).toHaveBeenNthCalledWith(1, "/api/jobs/job%201/retry", expect.objectContaining({ method: "POST" }));
    expect(fetcher).toHaveBeenNthCalledWith(
      2,
      "/api/admin/reindex",
      expect.objectContaining({ body: JSON.stringify({ scope: "missing_only" }), method: "POST" }),
    );
    expect(fetcher).toHaveBeenNthCalledWith(3, "/api/admin/reindex/estimate?scope=missing_only", expect.any(Object));
    expect(fetcher).toHaveBeenNthCalledWith(
      4,
      "/api/admin/reindex/rep%201/cancel",
      expect.objectContaining({ method: "POST" }),
    );
  });

  it("reads, pauses and resumes the work summary", async () => {
    const fetcher = vi
      .fn<typeof fetch>()
      .mockImplementation(() =>
        Promise.resolve(new Response("{}", { headers: { "content-type": "application/json" }, status: 200 })),
      );
    const client = createApiClient({ baseUrl: "/api", fetcher });

    await getWorkSummary(client);
    await pauseWork(client);
    await resumeWork(client);

    expect(fetcher).toHaveBeenNthCalledWith(1, "/api/work/summary", expect.any(Object));
    expect(fetcher).toHaveBeenNthCalledWith(2, "/api/work/pause", expect.objectContaining({ method: "POST" }));
    expect(fetcher).toHaveBeenNthCalledWith(3, "/api/work/resume", expect.objectContaining({ method: "POST" }));
  });
});
