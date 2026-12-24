import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { clientForSpace } from "../../../api/client";
import type { SpaceEvent, SpacesApi } from "../../../api/spaces";
import { createSpacesApi } from "../../../api/spaces";
import type { ChangeStream } from "../../../lib/changeStream";
import { changeStream } from "../../../lib/changeStream";

export type NewsApi = Pick<SpacesApi, "ackEvents" | "listEvents">;

const none: SpaceEvent[] = [];

/** What others did in a space, read again when its content or its marks change. Without an answer there is no news. */
export function useSpaceNews(
  spaceId: string,
  api?: NewsApi,
  stream: ChangeStream | null = changeStream,
): { events: SpaceEvent[]; markSeen: (event: SpaceEvent) => Promise<void> } {
  const bound = useMemo(() => api ?? createSpacesApi(clientForSpace(spaceId)), [api, spaceId]);
  const [state, setState] = useState<{ events: SpaceEvent[]; spaceId: string }>({ events: none, spaceId });
  /** Grows with every request: only the answer to the last one counts, and none after leaving the space. */
  const turn = useRef(0);

  const show = useCallback(
    async (request: Promise<{ items: SpaceEvent[] }>) => {
      turn.current += 1;
      const mine = turn.current;
      try {
        const { items } = await request;
        if (mine === turn.current && Array.isArray(items)) setState({ events: items, spaceId });
      } catch {
        // News are an extra: what is on screen stays, and the next change asks again.
      }
    },
    [spaceId],
  );

  useEffect(() => {
    let reading = false;
    let again = false;
    let active = true;
    // A long download announces many changes: one request at a time, and one more at the end.
    async function read() {
      if (reading) {
        again = true;
        return;
      }
      reading = true;
      await show(bound.listEvents(spaceId));
      reading = false;
      if (active && again) {
        again = false;
        void read();
      }
    }
    void read();
    const stop = stream?.subscribe(["library", "spaces"], () => void read());
    return () => {
      active = false;
      turn.current += 1;
      stop?.();
    };
  }, [bound, show, spaceId, stream]);

  const markSeen = useCallback(
    // Exactly what was shown goes back, so what arrived meanwhile stays new.
    ({ count, id, last_at }: SpaceEvent) =>
      show(bound.ackEvents(spaceId, { items: [{ count, id, last_at }], mark: "seen" })),
    [bound, show, spaceId],
  );

  return { events: state.spaceId === spaceId ? state.events : none, markSeen };
}
