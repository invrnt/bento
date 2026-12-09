import { afterEach, describe, expect, it, vi } from "vitest";
import { createWorkSummaryStore } from "../../features/activity/workStore";
import type { ChangeSource } from "../../lib/changeStream";
import { createChangeStream } from "../../lib/changeStream";

function fakeSource() {
  const handlers = new Map<string, (event: MessageEvent) => void>();
  const source: ChangeSource & { emit: (type: string, data?: unknown) => void } = {
    addEventListener: (type, listener) => handlers.set(type, listener),
    close: vi.fn(),
    emit: (type, data) => handlers.get(type)?.({ data: JSON.stringify(data) } as MessageEvent),
    onerror: null,
  };
  return source;
}

describe("change stream", () => {
  afterEach(() => vi.useRealTimers());

  it("shares one connection, notifies by topic and on every (re)connect, and closes with the last subscriber", () => {
    const source = fakeSource();
    const open = vi.fn(() => source);
    const stream = createChangeStream(open);
    const onJobs = vi.fn();
    const onLibrary = vi.fn();

    const stopJobs = stream.subscribe(["jobs", "sync"], onJobs);
    const stopLibrary = stream.subscribe(["library"], onLibrary);
    expect(open).toHaveBeenCalledOnce();
    expect(stream.isOpen()).toBe(false);

    source.emit("ready", { topics: ["library", "jobs"] });
    expect(stream.isOpen()).toBe(true);
    expect(onJobs).toHaveBeenCalledTimes(1);
    expect(onLibrary).toHaveBeenCalledTimes(1);

    source.emit("change", { topics: ["jobs"] });
    expect(onJobs).toHaveBeenCalledTimes(2);
    expect(onLibrary).toHaveBeenCalledTimes(1);

    source.onerror?.(new Event("error"));
    expect(stream.isOpen()).toBe(false);

    stopJobs();
    expect(source.close).not.toHaveBeenCalled();
    stopLibrary();
    expect(source.close).toHaveBeenCalledOnce();
  });

  it("does nothing without EventSource", () => {
    const stream = createChangeStream(() => null);
    const stop = stream.subscribe(["jobs"], vi.fn());
    expect(stream.isOpen()).toBe(false);
    stop();
  });

  it("refetches the work summary on a jobs change and polls slower while the stream is open", async () => {
    vi.useFakeTimers();
    const source = fakeSource();
    const fetcher = vi.fn(async () => ({ headline: { state: "working" } }));
    const store = createWorkSummaryStore(
      fetcher,
      undefined,
      createChangeStream(() => source),
    );
    const unsubscribe = store.subscribe(() => undefined);

    await vi.advanceTimersByTimeAsync(0);
    expect(fetcher).toHaveBeenCalledTimes(1);

    source.emit("ready", { topics: ["jobs"] });
    await vi.advanceTimersByTimeAsync(0);
    source.emit("change", { topics: ["jobs"] });
    await vi.advanceTimersByTimeAsync(0);
    const afterEvents = fetcher.mock.calls.length;
    expect(afterEvents).toBeGreaterThan(1);

    // Working would poll every 3 s; with the stream open the safety poll is 10 s.
    await vi.advanceTimersByTimeAsync(9_999);
    expect(fetcher).toHaveBeenCalledTimes(afterEvents);
    await vi.advanceTimersByTimeAsync(1);
    expect(fetcher).toHaveBeenCalledTimes(afterEvents + 1);

    unsubscribe();
    expect(source.close).toHaveBeenCalledOnce();
  });
});
