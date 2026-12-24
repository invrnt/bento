import { apiClient } from "../api/client";

/** Topics of `GET /api/events` (`api/jobs-events-contract.md` § Change Stream). */
export type ChangeTopic = "library" | "jobs" | "imports" | "sync" | "spaces";

/** The subset of `EventSource` the stream uses, so tests can pass a fake. */
export type ChangeSource = {
  addEventListener: (type: string, listener: (event: MessageEvent) => void) => void;
  close: () => void;
  onerror: ((event: Event) => void) | null;
};

export type ChangeStream = {
  /** True between the server's `ready` event and the next error or close. */
  isOpen: () => boolean;
  /** Calls `onChange` when one of `topics` changed, and once on every (re)connect since nothing is replayed. */
  subscribe: (topics: readonly ChangeTopic[], onChange: () => void) => () => void;
};

type Subscriber = { onChange: () => void; topics: ReadonlySet<string> };

function defaultSource(): ChangeSource | null {
  if (typeof EventSource === "undefined") {
    return null;
  }
  return new EventSource(`${apiClient.baseUrl}/events`) as unknown as ChangeSource;
}

/**
 * One shared Server-Sent Events connection for every subscriber, opened with the first and closed with the last.
 * The browser reconnects by itself (`retry: 3000`). Without `EventSource` (tests, old hosts) it does nothing and the
 * callers keep polling.
 */
export function createChangeStream(openSource: () => ChangeSource | null = defaultSource): ChangeStream {
  const subscribers = new Set<Subscriber>();
  let source: ChangeSource | null = null;
  let connected = false;

  function notify(topics: readonly string[] | null) {
    for (const subscriber of [...subscribers]) {
      if (!topics || topics.some((topic) => subscriber.topics.has(topic))) {
        subscriber.onChange();
      }
    }
  }

  function connect() {
    source = openSource();
    if (!source) {
      return;
    }
    source.addEventListener("ready", () => {
      connected = true;
      notify(null);
    });
    source.addEventListener("change", (event) => notify(parseTopics(event.data)));
    source.onerror = () => {
      connected = false;
    };
  }

  return {
    isOpen: () => connected,
    subscribe(topics, onChange) {
      const subscriber: Subscriber = { onChange, topics: new Set(topics) };
      subscribers.add(subscriber);
      if (subscribers.size === 1) {
        connect();
      }

      return () => {
        subscribers.delete(subscriber);
        if (subscribers.size === 0) {
          source?.close();
          source = null;
          connected = false;
        }
      };
    },
  };
}

function parseTopics(data: unknown): string[] {
  try {
    const parsed: unknown = typeof data === "string" ? JSON.parse(data) : null;
    const topics = parsed && typeof parsed === "object" ? (parsed as { topics?: unknown }).topics : null;
    return Array.isArray(topics) ? topics.filter((topic): topic is string => typeof topic === "string") : [];
  } catch {
    return [];
  }
}

export const changeStream = createChangeStream();
