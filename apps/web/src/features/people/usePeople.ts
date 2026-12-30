import { useCallback, useEffect, useRef, useState } from "react";

import type { PeopleApi, PeopleStatus, Person } from "../../api/people";
import type { ChangeStream } from "../../lib/changeStream";
import { changeStream } from "../../lib/changeStream";

export type LoadState = "loading" | "ready" | "error";

export type PeopleState = {
  loadState: LoadState;
  people: Person[];
  reload: () => void;
  /** Replaces one person in place (after a rename or hide) without a round trip. */
  replace: (previousId: string, person: Person) => void;
  status: PeopleStatus | null;
};

/** The people grid, read again whenever the library changes (new faces from the worker or a peer). */
export function usePeople(
  api: Pick<PeopleApi, "listPeople">,
  includeHidden: boolean,
  stream: ChangeStream | null = changeStream,
): PeopleState {
  const [people, setPeople] = useState<Person[]>([]);
  const [status, setStatus] = useState<PeopleStatus | null>(null);
  const [loadState, setLoadState] = useState<LoadState>("loading");
  const turn = useRef(0);

  const read = useCallback(async () => {
    turn.current += 1;
    const mine = turn.current;
    try {
      const list = await api.listPeople({ hidden: includeHidden });
      if (mine !== turn.current) return;
      setPeople(list.items);
      setStatus(list.status);
      setLoadState("ready");
    } catch {
      if (mine !== turn.current) return;
      setLoadState((current) => (current === "ready" ? current : "error"));
    }
  }, [api, includeHidden]);

  useEffect(() => {
    setLoadState("loading");
    void read();
    const stop = stream?.subscribe(["library"], () => void read());
    return () => {
      turn.current += 1;
      stop?.();
    };
  }, [read, stream]);

  const replace = useCallback((previousId: string, person: Person) => {
    setPeople((current) => current.map((item) => (item.id === previousId ? person : item)));
  }, []);

  return { loadState, people, reload: () => void read(), replace, status };
}

/** One person for their page; `null` once they are gone (merged away, emptied). */
export function usePerson(
  api: Pick<PeopleApi, "getPerson">,
  id: string,
  stream: ChangeStream | null = changeStream,
): { loadState: LoadState; person: Person | null; reload: () => void; set: (person: Person) => void } {
  const [person, setPerson] = useState<Person | null>(null);
  const [loadState, setLoadState] = useState<LoadState>("loading");
  const turn = useRef(0);

  const read = useCallback(async () => {
    turn.current += 1;
    const mine = turn.current;
    try {
      const found = await api.getPerson(id);
      if (mine !== turn.current) return;
      setPerson(found);
      setLoadState("ready");
    } catch (caught) {
      if (mine !== turn.current) return;
      const missing = (caught as { status?: number } | null)?.status === 404;
      if (missing) {
        setPerson(null);
        setLoadState("ready");
      } else {
        setLoadState((current) => (current === "ready" ? current : "error"));
      }
    }
  }, [api, id]);

  useEffect(() => {
    setLoadState("loading");
    void read();
    const stop = stream?.subscribe(["library"], () => void read());
    return () => {
      turn.current += 1;
      stop?.();
    };
  }, [read, stream]);

  return { loadState, person, reload: () => void read(), set: setPerson };
}

/** The name shown for a person or group. */
export function personLabel(person: Pick<Person, "name">, unnamed: string): string {
  return person.name?.trim() ? person.name : unnamed;
}

/** People's status on this device, read again when the library changes (the analysis moves on). */
export function usePeopleStatus(
  api: Pick<PeopleApi, "status">,
  stream: ChangeStream | null = changeStream,
): { reload: () => void; set: (status: PeopleStatus) => void; status: PeopleStatus | null } {
  const [status, setStatus] = useState<PeopleStatus | null>(null);
  const read = useCallback(() => {
    api
      .status()
      .then(setStatus)
      .catch(() => undefined);
  }, [api]);
  useEffect(() => {
    read();
    const stop = stream?.subscribe(["library", "jobs"], read);
    return () => stop?.();
  }, [read, stream]);
  return { reload: read, set: setStatus, status };
}
