import type { SpacesApi, SpaceTransfer, SpaceTransferRequest } from "../../../api/spaces";
import { spacesApi } from "../../../api/spaces";
import type { ChangeStream } from "../../../lib/changeStream";
import { changeStream } from "../../../lib/changeStream";
import { createPollingStore } from "../../../lib/pollingStore";
import { errorCode } from "../../onboarding/apiErrors";
import { announceTransfer } from "./transferActions";
import { transferPhase } from "./transferModel";

export type TransfersState = {
  /** The ones with a card in sight, newest first: running, or ended and not dismissed yet. */
  followed: SpaceTransfer[];
  /** What the engine lists: running, or still possible to undo. */
  recent: SpaceTransfer[];
};

export type TransfersStore = {
  cancel: (id: string) => Promise<void>;
  /** Takes its card away; a running one goes on, and its result is told all the same. */
  dismiss: (id: string) => void;
  getSnapshot: () => TransfersState;
  /** Where "Ver" goes: the page the transfer was started from, in the target space. */
  hrefOf: (id: string) => string;
  /** Calls `listener` when a transfer (or its undo) ends. */
  onSettled: (listener: (transfer: SpaceTransfer) => void) => () => void;
  start: (request: SpaceTransferRequest, origin: { href: string; sourceSpaceId: string }) => Promise<void>;
  subscribe: (listener: () => void) => () => void;
  undo: (id: string) => Promise<void>;
};

type TransfersApi = Pick<
  SpacesApi,
  "cancelTransfer" | "getTransfer" | "listTransfers" | "startTransfer" | "undoTransfer"
>;

/** While files are copied: the bar moves with them. */
export const transfersActivePollMs = 2_000;
/** While only the upload is awaited. */
export const transfersUploadingPollMs = 10_000;
export const transfersIdlePollMs = 60_000;
/** Safety polls while the change stream is open, which tells of every change of the jobs. */
export const transfersStreamPollMs = 10_000;
export const transfersStreamUploadingPollMs = 30_000;

const defaultHref = "/photos";

/**
 * The copies and moves between spaces of this device. It belongs to the window, not to a page: it follows what is
 * running through a change of page or of space, and whatever ends with no card in sight is told by `onUnseen`.
 */
export function createTransfersStore({
  api = spacesApi,
  onUnseen,
  stream = changeStream,
}: {
  api?: TransfersApi;
  onUnseen?: (transfer: SpaceTransfer, store: TransfersStore) => void;
  stream?: ChangeStream | null;
} = {}): TransfersStore {
  const known = new Map<string, SpaceTransfer>();
  const hrefs = new Map<string, string>();
  const dismissed = new Set<string>();
  const listeners = new Set<() => void>();
  const settledListeners = new Set<(transfer: SpaceTransfer) => void>();
  /** When each transfer was last answered by an action: a list asked for before that says something older. */
  const answeredAt = new Map<string, number>();
  let clock = 0;
  let followed: string[] = [];
  let recent: string[] = [];
  let snapshot: TransfersState = { followed: [], recent: [] };
  let release: (() => void) | null = null;
  /** The engine said that shared spaces are off: nothing is asked until a page or an action needs it again. */
  let off = false;

  const isRunning = (id: string) => known.get(id)?.state === "running";
  const anyRunning = () => [...known.keys()].some(isRunning);
  const pick = (ids: string[]) => ids.flatMap((id) => known.get(id) ?? []);

  function pollDelay(): number {
    const running = [...known.values()].filter((transfer) => transfer.state === "running");
    if (running.length === 0) return transfersIdlePollMs;
    const open = stream?.isOpen() ?? false;
    if (running.every((transfer) => transferPhase(transfer) === "uploading")) {
      return open ? transfersStreamUploadingPollMs : transfersUploadingPollMs;
    }
    return open ? transfersStreamPollMs : transfersActivePollMs;
  }

  const polling = createPollingStore(load, pollDelay, {
    connect: stream ? (refetch) => stream.subscribe(["jobs"], refetch) : undefined,
  });

  function publish() {
    snapshot = { followed: pick(followed), recent: pick(recent) };
    // While something runs it is followed even with no page that shows it.
    if (anyRunning()) release ??= polling.subscribe(() => undefined);
    else if (release) {
      const stop = release;
      release = null;
      stop();
    }
    for (const listener of [...listeners]) listener();
  }

  function follow(id: string) {
    if (!followed.includes(id)) followed = [id, ...followed];
  }

  /** Records what the engine said. Returns the transfer when this is its end. */
  function record(transfer: SpaceTransfer): SpaceTransfer | null {
    const previous = known.get(transfer.id);
    known.set(transfer.id, transfer);
    if (transfer.state === "running") {
      if (!dismissed.has(transfer.id)) follow(transfer.id);
      return null;
    }
    const ended = previous !== undefined && (previous.state === "running" || previous.undone_at !== transfer.undone_at);
    if (!ended) return null;
    dismissed.delete(transfer.id);
    follow(transfer.id);
    return transfer;
  }

  function forget(id: string) {
    known.delete(id);
    hrefs.delete(id);
    dismissed.delete(id);
    followed = followed.filter((candidate) => candidate !== id);
    recent = recent.filter((candidate) => candidate !== id);
  }

  function settle(ended: Array<SpaceTransfer | null>) {
    // Before publishing: with no card in sight there is nobody else to tell it.
    const unseen = listeners.size === 0;
    publish();
    for (const transfer of ended) {
      if (!transfer) continue;
      for (const listener of [...settledListeners]) listener(transfer);
      if (unseen) onUnseen?.(transfer, store);
    }
  }

  function turnOff() {
    off = true;
    known.clear();
    hrefs.clear();
    dismissed.clear();
    answeredAt.clear();
    followed = [];
    recent = [];
    publish();
  }

  async function load(): Promise<void> {
    if (off) return;
    const askedAt = clock;
    const isStale = (id: string) => (answeredAt.get(id) ?? 0) > askedAt;
    let answer: Awaited<ReturnType<TransfersApi["listTransfers"]>>;
    try {
      answer = await api.listTransfers();
    } catch (error) {
      if (errorCode(error) !== "spaces_disabled") throw error;
      // An action answered meanwhile knows better.
      if (clock === askedAt) turnOff();
      return;
    }
    const listed = Array.isArray(answer?.items) ? answer.items : [];
    const listedIds = new Set(listed.map((transfer) => transfer.id));
    // One that ended with nothing to undo leaves the list: ask for it by its id to know how it went.
    const missing = [...known.keys()].filter((id) => isRunning(id) && !listedIds.has(id));
    const found = await Promise.all(
      missing.map(async (id) => {
        try {
          return await api.getTransfer(id);
        } catch (error) {
          if (errorCode(error) === "space_transfer_not_found" && !isStale(id)) forget(id);
          return null;
        }
      }),
    );
    recent = listed.map((transfer) => transfer.id);
    const fresh = [...listed, ...found].filter((transfer) => transfer !== null && !isStale(transfer.id));
    // Oldest first, so that the newest card ends on top.
    settle(fresh.reverse().map((transfer) => (transfer ? record(transfer) : null)));
  }

  function answered(transfer: SpaceTransfer) {
    off = false;
    clock += 1;
    answeredAt.set(transfer.id, clock);
    settle([record(transfer)]);
    if (transfer.state === "running") void polling.refresh();
  }

  const store: TransfersStore = {
    async cancel(id) {
      answered(await api.cancelTransfer(id));
    },
    dismiss(id) {
      dismissed.add(id);
      followed = followed.filter((candidate) => candidate !== id);
      publish();
    },
    getSnapshot: () => snapshot,
    hrefOf: (id) => hrefs.get(id) ?? defaultHref,
    onSettled(listener) {
      settledListeners.add(listener);
      return () => {
        settledListeners.delete(listener);
      };
    },
    async start(request, { href, sourceSpaceId }) {
      const { accepted, transfer_id } = await api.startTransfer(request);
      hrefs.set(transfer_id, href);
      answered({
        cancelled: 0,
        copied: 0,
        created_at: new Date().toISOString(),
        done: 0,
        failed: 0,
        failures: [],
        finished_at: null,
        id: transfer_id,
        mode: request.mode,
        source_space_id: sourceSpaceId,
        state: "running",
        target_album_id: request.target_album_id ?? null,
        target_space_id: request.target_space_id,
        total: accepted,
        // An empty folder has nothing to put back.
        undoable: accepted > 0,
        undone_at: null,
      });
    },
    subscribe(listener) {
      off = false;
      listeners.add(listener);
      const stop = polling.subscribe(() => undefined);
      return () => {
        listeners.delete(listener);
        stop();
      };
    },
    async undo(id) {
      dismissed.delete(id);
      answered(await api.undoTransfer(id));
    },
  };
  return store;
}

export const transfersStore = createTransfersStore({ onUnseen: announceTransfer });
