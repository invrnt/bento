import { useState } from "react";
import type { JobRecord, JobsListResponse, ListJobsParams } from "../../api/jobs";
import { usePolledResource } from "../../lib/usePolledResource";

export const jobsLogPageSize = 25;
export const jobsLogPollMs = 10_000;

export type JobsLog = {
  error: Error | null;
  goNewer: () => void;
  goOlder: () => void;
  hasNewer: boolean;
  hasOlder: boolean;
  isLoading: boolean;
  jobs: JobRecord[];
  /** 1-based page number, for the pager label. */
  page: number;
  refresh: () => Promise<void>;
  retry: (jobId: string) => Promise<void>;
  retryingJobId: string | null;
};

export type JobsLogApi = {
  listJobs: (params: ListJobsParams) => Promise<JobsListResponse>;
  retryJob: (jobId: string) => Promise<unknown>;
};

/**
 * The raw job list for "Technical details": `GET /jobs`, cursor-paginated (`next_cursor` leads to older jobs).
 * Mount it only while the details are open; it re-reads the current page every 10 s.
 */
export function useJobsLog(api: JobsLogApi, pollMs: number | null = jobsLogPollMs): JobsLog {
  // Cursors of the pages visited so far; the last one is the page on screen (`null` = newest).
  const [cursors, setCursors] = useState<Array<string | null>>([null]);
  const cursor = cursors[cursors.length - 1] ?? null;
  const [retryingJobId, setRetryingJobId] = useState<string | null>(null);
  const resource = usePolledResource(() => api.listJobs({ cursor, limit: jobsLogPageSize }), pollMs, cursor);
  const nextCursor = resource.data?.next_cursor ?? null;

  return {
    error: resource.error,
    goNewer: () => setCursors((current) => (current.length > 1 ? current.slice(0, -1) : current)),
    goOlder: () => {
      if (nextCursor) setCursors((current) => [...current, nextCursor]);
    },
    hasNewer: cursors.length > 1,
    hasOlder: Boolean(nextCursor),
    isLoading: resource.isLoading,
    jobs: resource.data?.items ?? [],
    page: cursors.length,
    refresh: resource.refresh,
    async retry(jobId) {
      setRetryingJobId(jobId);
      try {
        await api.retryJob(jobId);
        await resource.refresh();
      } finally {
        setRetryingJobId(null);
      }
    },
    retryingJobId,
  };
}
