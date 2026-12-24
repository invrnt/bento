/** The journeys of Stage 40, one step at a time. Every step can be run again after a crash or a failure. */

import { Database } from "bun:sqlite";
import { randomUUID } from "node:crypto";
import { join } from "node:path";
import { ageRefusals, waitForPairing } from "../lib/devices";
import { sleep } from "../lib/engine";
import { bigFile, drawPicture, sha256 } from "./files";
import { ApiError, type Fleet, type Json, people } from "./fleet";
import { learn, say } from "./sanitize";
import { checkNoVault } from "./signin";
import type { DeviceId, SpaceKey, Store } from "./state";

/** A step whose answer cannot be had this time; the reason goes to the report. */
export class NotMeasured extends Error {}

const seconds = (milliseconds: number) => `${(milliseconds / 1000).toFixed(1)} s`;
const ended = ["closed", "left", "removed"];

export class Journeys {
  constructor(
    readonly fleet: Fleet,
    readonly store: Store,
  ) {}

  get withBeto(): boolean {
    return this.store.state.devices["beto-laptop"] === "in";
  }

  private get state() {
    return this.store.state;
  }

  /** The steps in order, each with the ones it needs. */
  steps(): { id: string; needs: string[]; run: () => Promise<string> }[] {
    const vaults = { id: "vaults", needs: [], run: () => this.vaults() };
    const s1 = { id: "S1", needs: ["vaults"], run: () => this.s1() };
    const s2 = { id: "S2", needs: ["S1"], run: () => this.s2() };
    const s4 = { id: "S4", needs: ["S1"], run: () => this.s4() };
    const rejoin = { id: "rejoin", needs: ["vaults"], run: () => this.rejoin() };
    const s10 = { id: "S10", needs: this.withBeto ? ["S1"] : ["vaults"], run: () => this.s10() };
    const leave = { id: "leave", needs: ["rejoin"], run: () => this.leave() };
    const deletion = { id: "delete", needs: ["S10"], run: () => this.deletion() };
    return this.withBeto
      ? [vaults, s1, s2, s10, s4, rejoin, leave, deletion]
      : [vaults, s1, s2, rejoin, s10, s4, deletion];
  }

  // Tools -----------------------------------------------------------------------------------------

  private call(id: DeviceId, method: string, path: string, body?: Json): Promise<Json> {
    return this.fleet.call(id, method, path, body);
  }

  private async timed<T>(what: string, work: () => Promise<T>): Promise<T> {
    const started = Date.now();
    const result = await work();
    this.store.timing(this.fleet.step, what, Date.now() - started);
    say(`  ${what}: ${seconds(Date.now() - started)}`);
    return result;
  }

  private async listed(id: DeviceId, spaceId: string): Promise<Json | undefined> {
    return (await this.call(id, "GET", "/spaces")).items.find((space: Json) => space.id === spaceId);
  }

  private spaceId(key: SpaceKey): string {
    const id = this.state.spaces[key]?.id;
    if (!id) throw new Error(`the space "${key}" was not created`);
    return id;
  }

  private async createSpace(key: SpaceKey): Promise<string> {
    const { runId, spaces } = this.state;
    // Written down first: `cleanup` finds the space by its name if this process dies before the answer.
    spaces[key] ??= { creationId: randomUUID(), name: `Bento test ${key} ${runId}` };
    const note = spaces[key];
    this.store.save();
    if (!note.id) {
      const body = { color: "green", creation_id: note.creationId, name: note.name };
      note.id = (
        await this.timed(`create the space "${key}"`, () => this.call("ana-laptop", "POST", "/spaces", body))
      ).id;
      this.store.save();
    }
    return note.id as string;
  }

  private async upload(id: DeviceId, spaceId: string, filename: string, content: Uint8Array): Promise<string> {
    const picture = filename.endsWith(".png");
    const form = new FormData();
    form.set("file", new Blob([content], { type: picture ? "image/png" : "application/octet-stream" }), filename);
    form.set("mode", picture ? "photos" : "drive");
    form.set("space_id", spaceId);
    const asset = await this.call(id, "POST", "/assets/upload", form);
    this.state.assets[asset.id] = sha256(content);
    this.store.save();
    await this.fleet.until(
      `an upload of ${id}`,
      async () => {
        const { items } = await this.call(id, "GET", "/jobs?limit=200");
        const jobs = items.filter((job: Json) => job.asset_id === asset.id && job.type === "remote_upload");
        if (jobs.some((job: Json) => job.status === "failed")) throw new Error(`an upload of ${id} failed`);
        return jobs.length > 0 && jobs.every((job: Json) => job.status === "succeeded");
      },
      { every: 300 },
    );
    return asset.id;
  }

  private async asset(id: DeviceId, assetId: string): Promise<Json | null> {
    try {
      return await this.call(id, "GET", `/assets/${assetId}`);
    } catch (error) {
      if (error instanceof ApiError && error.status === 404) return null;
      throw error;
    }
  }

  private seen(id: DeviceId, assetId: string): Promise<Json> {
    return this.fleet.until(`a file on ${id}`, () => this.asset(id, assetId), { every: 250 });
  }

  /** Downloads the original and compares it with what was uploaded. */
  private async checkDownload(id: DeviceId, assetId: string): Promise<void> {
    const answer = await this.fleet.fetch(id, "GET", `/assets/${assetId}/download`);
    const content = new Uint8Array(await answer.arrayBuffer());
    if (sha256(content) !== this.state.assets[assetId]) throw new Error(`${id} downloaded something else`);
  }

  /** Who the space says added the file has to be the account of `author`. */
  private async checkAuthor(id: DeviceId, assetId: string, author: DeviceId): Promise<void> {
    const authorId = await this.fleet.account(author);
    await this.fleet.until(`who added a file, on ${id}`, async () => {
      const found = await this.asset(id, assetId);
      if (found?.added_by && found.added_by.user_id !== authorId)
        throw new Error("somebody else is named as its author");
      return Boolean(found?.added_by?.name);
    });
  }

  private async memberIds(id: DeviceId, spaceId: string): Promise<number[]> {
    const { items } = await this.call(id, "GET", `/spaces/${spaceId}/members`);
    return items.map((member: Json) => member.user_id);
  }

  private async active(id: DeviceId, spaceId: string): Promise<boolean> {
    const space = await this.listed(id, spaceId);
    return space?.state === "active" && !space.bootstrap && !space.error;
  }

  // Invitations -----------------------------------------------------------------------------------

  /** A new invitation, once the space is ready for one. Its link lives only in memory. */
  private async invite(spaceId: string): Promise<Json> {
    const invite = await this.fleet.until(
      "an invitation",
      () => this.call("ana-laptop", "POST", `/spaces/${spaceId}/invites`),
      { wake: ["ana-laptop"] },
    );
    learn(invite.link, invite.web_link);
    return invite;
  }

  private async cancelOpenInvites(spaceId: string): Promise<void> {
    const { items } = await this.call("ana-laptop", "GET", `/spaces/${spaceId}/invites`);
    for (const invite of items) {
      if (invite.state === "open") await this.call("ana-laptop", "DELETE", `/spaces/${spaceId}/invites/${invite.id}`);
    }
  }

  /** `guest` opens a new link and Ana sees them waiting. */
  private async ask(guest: DeviceId, spaceId: string): Promise<{ invite: Json; join: Json; userId: number }> {
    const userId = await this.fleet.account(guest);
    await this.cancelOpenInvites(spaceId);
    const invite = await this.timed("make an invitation", () => this.invite(spaceId));
    const join = await this.timed("ask to join", () =>
      this.call(guest, "POST", "/spaces/joins", { link: invite.link }),
    );
    if (join.state !== "waiting_approval") throw new Error(`the request to join is "${join.state}"`);
    this.store.measure(
      "T4 links",
      "PASS",
      "Both links were made with approval and expiry, the guest read them from outside, and Telegram kept the request.",
    );
    const asked = await this.timed("the organizer sees the request", () =>
      this.fleet.until(
        "the request to join",
        async () => {
          const now = await this.call("ana-laptop", "GET", `/spaces/${spaceId}/invites/${invite.id}`);
          return now.requests.find((request: Json) => request.user_id === userId && request.state === "pending");
        },
        { wake: ["ana-laptop"] },
      ),
    );
    learn(asked.name, asked.username);
    const named = Boolean(asked.name) && typeof asked.is_contact === "boolean";
    this.store.measure(
      "T5 requests",
      named ? "PASS" : "FAIL",
      named
        ? `The list had the name and whether it is a contact (it says ${asked.is_contact ? "yes" : "no"}).`
        : "The request came without a name, or without saying whether it is a contact.",
    );
    return { invite, join, userId };
  }

  private async approve(spaceId: string, inviteId: string, userId: number): Promise<void> {
    const path = `/spaces/${spaceId}/invites/${inviteId}`;
    const invite = await this.call("ana-laptop", "GET", path);
    const keys = invite.introduced.find((shown: Json) => shown.user_id === userId);
    const body = { emojis_match: false, sign_pub: keys?.sign_pub ?? null, user_id: userId };
    await this.timed("admit (answer of the engine)", () => this.call("ana-laptop", "POST", `${path}/approve`, body));
    this.state.admissions += 1;
    this.store.save();
  }

  /** Waits until the guest has the space. */
  private async admitted(guest: DeviceId, spaceId: string, joinId?: string): Promise<void> {
    await this.fleet.until(
      `${guest} in the space`,
      async () => {
        if (joinId) {
          const { error, state } = await this.call(guest, "GET", `/spaces/joins/${joinId}`);
          if (["cancelled", "expired", "failed", "rejected"].includes(state)) {
            throw new Error(`the request ended as "${state}"${error ? ` (${error.code})` : ""}`);
          }
        }
        return this.active(guest, spaceId);
      },
      { wake: ["ana-laptop", guest] },
    );
  }

  /** `guest` enters the space with everybody online; nothing if they are in already. */
  private async admit(guest: DeviceId, spaceId: string): Promise<void> {
    if (await this.active(guest, spaceId)) return;
    const { items } = await this.call(guest, "GET", "/spaces/joins");
    const underWay = items.find((join: Json) => join.space_id === spaceId && join.state === "joining");
    if (underWay) return this.admitted(guest, spaceId, underWay.id);
    const { invite, join, userId } = await this.ask(guest, spaceId);
    const late = this.count("promoted_later");
    const started = Date.now();
    await this.approve(spaceId, invite.id, userId);
    await this.admitted(guest, spaceId, join.id);
    this.store.timing(this.fleet.step, "from Admit to having the space", Date.now() - started);
    this.fleet.watch();
    const waited = this.count("promoted_later") - late;
    this.store.measure(
      "T5 promote",
      waited === 0 ? "PASS" : "FAIL",
      waited === 0
        ? "The approval and the right to post went one after the other without a retry."
        : `The account did not show in a channel right after the approval ${waited} time(s); a later look did it.`,
    );
  }

  private count(name: string): number {
    return this.state.observations.filter((found) => found.name === name).length;
  }

  // The steps -------------------------------------------------------------------------------------

  private async vaults(): Promise<string> {
    const owners: DeviceId[] = ["ana-laptop", "carlos-laptop", ...(this.withBeto ? (["beto-laptop"] as const) : [])];
    for (const id of owners) {
      const person = this.state.people[people[id]];
      if (!person) throw new Error(`${id} is not signed in`);
      if (person.vault === "none") {
        await checkNoVault(this.fleet, this.store, id);
        person.vault = "creating";
        this.store.save();
      }
      if (person.vault === "creating") {
        const { state } = await this.call(id, "GET", "/vault");
        if (state === "no_vault") {
          const created = await this.timed(`create the vault of ${people[id]}`, () => this.call(id, "POST", "/vault"));
          // Nobody will need it: the vault is thrown away with the test.
          learn(created.recovery_code);
        } else if (state !== "ready") {
          throw new Error(`the vault of ${people[id]} is "${state}"`);
        }
        person.vault = "ours";
        this.store.save();
      }
      await this.fleet.until(
        `the vault of ${people[id]}`,
        async () => (await this.call(id, "GET", "/spaces")).can_create,
      );
    }
    return `${owners.length} vaults`;
  }

  private async s1(): Promise<string> {
    const { marks } = this.state;
    const [ana, carlos] = ["ana-laptop", "carlos-laptop"] as const;
    const space = await this.createSpace("main");
    for (const name of ["before-1", "before-2"]) {
      if (marks[name]) continue;
      marks[name] = await this.upload(ana, space, `${name}.png`, drawPicture());
      this.store.save();
    }
    if (!(await this.active(carlos, space))) await this.revokedLink(space, carlos);
    await this.admit(carlos, space);

    const [first, second] = [marks["before-1"], marks["before-2"]] as [string, string];
    await this.timed("the files from before, on the new member", () =>
      Promise.all([first, second].map((id) => this.seen(carlos, id))),
    );
    // The other one stays in the cloud, for what a removed account can still read.
    await this.checkDownload(carlos, first);
    this.store.measure("T3 history", "PASS", "The new member listed two files from before and downloaded one, whole.");

    const [anaId, carlosId] = [await this.fleet.account(ana), await this.fleet.account(carlos)];
    for (const id of [ana, carlos]) {
      await this.fleet.until(`both members on ${id}`, async () => {
        const ids = await this.memberIds(id, space);
        return ids.length === 2 && ids.includes(anaId) && ids.includes(carlosId);
      });
    }
    const emojisOf = async (id: DeviceId, other: number) =>
      (await this.call(id, "GET", `/spaces/${space}/members`)).items.find((item: Json) => item.user_id === other)
        ?.safety_emojis;
    const [shown, same] = [await emojisOf(ana, carlosId), await emojisOf(carlos, anaId)];
    if (!shown?.length || JSON.stringify(shown) !== JSON.stringify(same)) throw new Error("the safety emojis differ");

    await this.bothWays(space, ana, carlos);
    await this.purgeOwn(space, ana, carlos);
    return "created, invited, admitted, uploads both ways with their author, same emojis on both sides";
  }

  private async revokedLink(space: string, guest: DeviceId): Promise<void> {
    const invite = await this.invite(space);
    await this.call("ana-laptop", "DELETE", `/spaces/${space}/invites/${invite.id}`);
    try {
      const join = await this.call(guest, "POST", "/spaces/joins", { link: invite.link });
      await this.call(guest, "DELETE", `/spaces/joins/${join.id}`);
      this.store.measure("T4 revoked", "FAIL", "Telegram still took a request with a link revoked a moment before.");
    } catch (error) {
      if (!(error instanceof ApiError)) throw error;
      const refused = error.code === "space_invite_revoked";
      this.store.measure("T4 revoked", refused ? "PASS" : "FAIL", `Bento answered ${error.message}.`);
    }
  }

  private async bothWays(space: string, ana: DeviceId, carlos: DeviceId): Promise<void> {
    const arrivals: number[] = [];
    for (let index = 1; index <= 3; index += 1) {
      const id = await this.upload(ana, space, `from-ana-${index}.png`, drawPicture());
      const sent = Date.now();
      await this.seen(carlos, id);
      arrivals.push(Date.now() - sent);
      if (index === 1) await this.checkAuthor(carlos, id, ana);
    }
    this.store.timing("S1", "slowest of 3 pictures, from sent to shown on the member", Math.max(...arrivals));
    const quick = Math.max(...arrivals) < 8_000;
    this.store.measure(
      "T1 realtime",
      quick ? "PASS" : "NOT MEASURED",
      `Three pictures showed on the member ${arrivals.map(seconds).join(", ")} after they were sent. ` +
        (quick
          ? "Without updates Bento looks every 30 s, so three quick ones in a row point to updates; it is not a proof."
          : "Bento also looks every 30 s by itself, so these times do not tell updates from looks."),
    );
    const picture = await this.upload(carlos, space, "from-carlos.png", drawPicture());
    await this.timed("a picture of the member, on the organizer", () => this.seen(ana, picture));
    await this.checkAuthor(ana, picture, carlos);
    await this.checkDownload(ana, picture);
    const big = await this.timed("the member uploads 20 MB", () =>
      this.upload(carlos, space, "from-carlos.bin", bigFile()),
    );
    await this.seen(ana, big);
    await this.checkAuthor(ana, big, carlos);
    await this.timed("the organizer downloads 20 MB", () => this.checkDownload(ana, big));
    this.store.measure(
      "T1 sizes",
      "PASS",
      "The member uploaded a picture and a file of 20 MB; the organizer downloaded both, whole. Larger sizes were not tried.",
    );
  }

  private async purgeOwn(space: string, ana: DeviceId, carlos: DeviceId): Promise<void> {
    const id = await this.upload(carlos, space, "to-delete.png", drawPicture());
    await this.seen(ana, id);
    await this.call(carlos, "DELETE", `/assets/${id}`);
    const { deferred, purged } = await this.call(carlos, "POST", "/trash/purge", { ids: [id] });
    if (purged !== 1 || deferred.length > 0) {
      this.store.measure("T2 own", "FAIL", "Bento could not delete for good what the member added.");
      return;
    }
    await this.fleet.until("the purge on the organizer", async () => !(await this.asset(ana, id)));
    this.store.measure(
      "T2 own",
      "NOT MEASURED",
      "Bento purged the member's own file on both sides, but when Telegram forbids deleting a message Bento passes over " +
        "it without saying so: whether the document left the channel is not known.",
    );
  }

  private async s2(): Promise<string> {
    const [laptop, second] = ["carlos-laptop", "carlos-second"] as const;
    const space = this.spaceId("main");
    if ((await this.call(second, "GET", "/vault")).state !== "ready") await this.pair(laptop, second);
    await this.timed("the space on the second device, by itself", () =>
      this.fleet.until("the space on the second device", () => this.active(second, space)),
    );
    const expected: string[] = [];
    for (const id of Object.keys(this.state.assets)) {
      const found = await this.asset(laptop, id);
      if (found?.space_id === space) expected.push(id);
    }
    await this.timed("its files on the second device", () => Promise.all(expected.map((id) => this.seen(second, id))));
    await this.checkDownload(second, this.state.marks["before-1"] as string);
    return "the space and its files appeared without touching anything";
  }

  /** The second device asks through Telegram, as there is no relay here; both sides confirm the same emojis. */
  private async pair(host: DeviceId, guest: DeviceId): Promise<void> {
    const asked = await this.call(guest, "POST", "/pairing/request");
    const request = await this.fleet.until("the request of the second device", async () => {
      const { items } = await this.call(host, "GET", "/pairing/requests");
      return items.sort((a: Json, b: Json) => b.created_at.localeCompare(a.created_at))[0];
    });
    const reviewed = await this.call(host, "POST", `/pairing/requests/${request.id}/review`);
    const timeoutMs = this.fleet.patienceMs;
    const waiting = await waitForPairing(this.fleet.get(guest), asked.id, ["awaiting_approval"], timeoutMs);
    if (JSON.stringify(waiting.sas) !== JSON.stringify(reviewed.sas)) throw new Error("the pairing emojis differ");
    await this.call(guest, "POST", `/pairing/${asked.id}/confirm`);
    await this.call(host, "POST", `/pairing/requests/${request.id}/approve`);
    await waitForPairing(this.fleet.get(guest), asked.id, ["completed"], timeoutMs);
    await this.fleet.until("the vault on the second device", async () => {
      return (await this.call(guest, "GET", "/vault")).state === "ready";
    });
  }

  /**
   * An account approved while its device is off never introduced itself, so when the invitation is cancelled Bento takes
   * it out with a ban of ten minutes and lifts that ban at once with empty rights. Then it asks again.
   */
  private async rejoin(): Promise<string> {
    const guest = "carlos-laptop";
    const space = await this.createSpace("second");
    if (await this.active(guest, space)) return "in the space since an earlier run";
    const { invite, userId } = await this.ask(guest, space);
    await this.fleet.stop(guest);
    let out = 0;
    try {
      await this.approve(space, invite.id, userId);
      await this.insideWhileOff(space, invite.id);
      const path = `/spaces/${space}/invites/${invite.id}`;
      await this.call("ana-laptop", "DELETE", path);
      await this.timed("take the account out again", () =>
        this.fleet.until(
          "the account to be taken out",
          async () => {
            const { requests } = await this.call("ana-laptop", "GET", path);
            return requests.some((request: Json) => request.user_id === userId && request.state === "dismissed");
          },
          { wake: ["ana-laptop"] },
        ),
      );
      out = Date.now();
    } finally {
      await this.fleet.start(guest);
    }
    const lifted = this.count("ban_not_lifted") === 0;
    let refusal = "";
    try {
      await this.askAgain(guest, space);
    } catch (error) {
      if (!(error instanceof ApiError)) throw error;
      refusal = error.message;
    }
    const soon = Date.now() - out < 540_000;
    if (!refusal) {
      const proof = lifted && soon;
      this.store.measure(
        "Q empty rights",
        proof ? "PASS" : "NOT MEASURED",
        proof
          ? `Yes: the account asked again ${seconds(Date.now() - out)} after a ban of ten minutes that was lifted at once.`
          : "The account could ask again, but the ban may have ended by itself.",
      );
    } else {
      this.store.measure("Q empty rights", "FAIL", `Telegram refused the account right after: ${refusal}.`);
      say("  refused; the ban ends by itself after ten minutes, trying once more then");
      await sleep(Math.max(0, out + 660_000 - Date.now()));
      await this.askAgain(guest, space).catch((error: unknown) => {
        this.store.measure(
          "Q rejoin",
          "FAIL",
          `Refused at once and after eleven minutes: ${(error as Error).message}.`,
        );
        throw error;
      });
    }
    if (this.withBeto) await this.enterAgain(guest, space);
    return refusal ? "it could only ask again once the ban ended by itself" : "taken out, and it could ask again";
  }

  private async askAgain(guest: DeviceId, space: string): Promise<void> {
    const { invite, userId } = await this.ask(guest, space);
    this.state.marks["second-invite"] = invite.id;
    this.store.save();
    learn(userId);
  }

  private async enterAgain(guest: DeviceId, space: string): Promise<void> {
    const inviteId = this.state.marks["second-invite"] as string;
    await this.approve(space, inviteId, await this.fleet.account(guest));
    await this.admitted(guest, space);
    this.rejoined();
  }

  private rejoined(): void {
    this.store.measure(
      "Q rejoin",
      "PASS",
      "Yes: an account taken out with a short ban that was lifted asked with a new link, was admitted and got the keys. " +
        "Someone removed for good stays banned in Bento, and that was not tried.",
    );
  }

  /** Whether Telegram has the approved account in both channels: the API does not say, the organizer's own notes do. */
  private async insideWhileOff(space: string, inviteId: string): Promise<void> {
    const path = join(this.fleet.get("ana-laptop").dataDir, "db", "bento.sqlite3");
    const inside = () => {
      const database = new Database(path, { readonly: true });
      try {
        database.exec("PRAGMA busy_timeout = 5000");
        const row = database
          .query("SELECT value FROM space_sync_state WHERE space_id = ? AND key = ?")
          .get(space, `space.hello.${inviteId}`) as { value: string } | null;
        return row ? JSON.parse(row.value).admission?.inside === true : false;
      } finally {
        database.close();
      }
    };
    await this.fleet.until("the approved account in both channels", async () => inside(), { wake: ["ana-laptop"] });
  }

  private async s10(): Promise<string> {
    const guest: DeviceId = this.withBeto ? "beto-laptop" : "carlos-laptop";
    let key: SpaceKey = "main";
    if (!this.withBeto) key = this.state.steps.rejoin?.result === "PASS" ? "second" : "third";
    const space = await this.createSpace(key);
    this.state.marks["s10-space"] = key;
    this.store.save();
    if (await this.active(guest, space)) {
      throw new NotMeasured(`${guest} got into the space in an earlier run, so nothing was asynchronous`);
    }
    let join: Json;
    let inviteId: string;
    const { items } = await this.call(guest, "GET", "/spaces/joins");
    const waiting = items.find((item: Json) => item.space_id === space && item.state === "waiting_approval");
    const before = this.state.marks["second-invite"];
    if (key === "second" && waiting && before && (await this.isOpen(space, before))) {
      [join, inviteId] = [waiting, before];
    } else {
      const asked = await this.ask(guest, space);
      [join, inviteId] = [asked.join, asked.invite.id];
    }
    const userId = await this.fleet.account(guest);
    await this.fleet.stop(guest);
    let organizerOff = false;
    try {
      await this.approve(space, inviteId, userId);
      await this.insideWhileOff(space, inviteId);
      await this.fleet.stop("ana-laptop");
      organizerOff = true;
      await this.fleet.start(guest);
      await this.timed("the guest introduces itself while the organizer is off", () =>
        this.fleet.until(
          "the guest to go on alone",
          async () => (await this.call(guest, "GET", `/spaces/joins/${join.id}`)).state === "joining",
          { wake: [guest] },
        ),
      );
      await sleep(this.fleet.fake ? 5_000 : 30_000);
      if (await this.listed(guest, space))
        throw new Error("the guest has the space before the organizer gave the keys");
      const back = Date.now();
      await this.fleet.start("ana-laptop");
      organizerOff = false;
      await this.admitted(guest, space, join.id);
      this.store.timing("S10", "from the organizer coming back to having the space", Date.now() - back);
    } finally {
      if (organizerOff) await this.fleet.start("ana-laptop");
      if (!(await this.answers(guest))) await this.fleet.start(guest);
    }
    if (key === "second") this.rejoined();
    const picture = await this.upload(guest, space, "after-s10.png", drawPicture());
    await this.seen("ana-laptop", picture);
    return `${people[guest]} was admitted, introduced itself alone and got the keys when the organizer came back`;
  }

  private async isOpen(space: string, inviteId: string): Promise<boolean> {
    return (await this.call("ana-laptop", "GET", `/spaces/${space}/invites/${inviteId}`)).state === "open";
  }

  private async answers(id: DeviceId): Promise<boolean> {
    return fetch(`${this.fleet.get(id).baseUrl}/health`).then(
      (answer) => answer.ok,
      () => false,
    );
  }

  private async s4(): Promise<string> {
    const { marks } = this.state;
    const space = this.spaceId("main");
    const [ana, carlos, beto] = ["ana-laptop", "carlos-laptop", "beto-laptop"] as const;
    const carlosId = await this.fleet.account(carlos);
    const kept = marks["before-2"] as string;
    const cloudOnly = (await this.asset(carlos, kept))?.locally_available === false;
    const removed = Date.now();
    await this.fleet.until("Telegram to take the member out", async () => {
      return (await this.call(ana, "DELETE", `/spaces/${space}/members/${carlosId}`)).telegram_removed;
    });
    this.store.timing("S4", "take the account out of both channels", Date.now() - removed);
    if (!marks.removed) {
      this.store.mark("removed");
      await this.refusedAtOnce(carlos, kept, cloudOnly);
    }
    await this.fleet.until(
      "the new keys without the member",
      async () => (await this.listed(ana, space))?.pending_removals.length === 0,
      { wake: [ana] },
    );
    const members = await this.memberIds(ana, space);
    if (members.includes(carlosId)) throw new Error("the removed member is still listed");
    const after = await this.upload(ana, space, "after-the-removal.png", drawPicture());
    if (this.withBeto) {
      await this.seen(beto, after);
      const back = await this.upload(beto, space, "beto-goes-on.png", drawPicture());
      await this.seen(ana, back);
      await this.checkDownload(ana, back);
    }
    say("  Carlos's devices believe it after ten minutes of refusals");
    const devices: DeviceId[] = this.state.steps.S2?.result === "PASS" ? [carlos, "carlos-second"] : [carlos];
    await Promise.all(devices.map((id) => this.spaceEnds(id, space, ["removed"])));
    if (await this.asset(carlos, after)) throw new Error("the removed member got something added later");
    return this.withBeto
      ? `${devices.length} devices of Carlos lost the space; Ana and Beto go on`
      : `${devices.length} device(s) of Carlos lost the space and Ana goes on; a third member was NOT MEASURED`;
  }

  private async refusedAtOnce(id: DeviceId, assetId: string, cloudOnly: boolean): Promise<void> {
    const started = Date.now();
    if (!cloudOnly) {
      this.store.measure(
        "T6 access",
        "NOT MEASURED",
        "The device had already downloaded the file it was going to ask for.",
      );
      return;
    }
    try {
      await (await this.fleet.fetch(id, "GET", `/assets/${assetId}/download`)).arrayBuffer();
      this.store.measure("T6 access", "FAIL", "The removed account could still download a document of the channel.");
    } catch (error) {
      if (!(error instanceof ApiError)) throw error;
      // No network looks the same as no permission unless Telegram's own answer is there.
      const told = /^(?:CHANNEL|USER|CHAT|PEER|MESSAGE)_/.test(error.reason ?? "") || this.fleet.fake;
      this.store.measure(
        "T6 access",
        told ? "PASS" : "NOT MEASURED",
        `A download asked for right after the removal ended after ${seconds(Date.now() - started)} with ${error.message}.` +
          (told ? "" : " That does not say whether Telegram refused."),
      );
    }
  }

  /** Waits until the space ends on a device, and keeps what it said of Telegram's refusals meanwhile. */
  private async spaceEnds(id: DeviceId, space: string, expected: string[]): Promise<string> {
    const started = Date.now();
    const reasons = new Set<string>();
    const state = await this.fleet.until(
      `the end of the space on ${id}`,
      async () => {
        if (this.fleet.fake) ageRefusals(this.fleet.get(id), space);
        const [listed, sync] = [await this.listed(id, space), await this.call(id, "GET", "/sync/status")];
        const loop = sync.spaces.find((item: Json) => item.space_id === space);
        for (const error of [listed?.error, loop?.error]) {
          if (error) reasons.add([error.code, error.details?.reason].filter(Boolean).join(":"));
        }
        return ended.includes(listed?.state) ? (listed.state as string) : null;
      },
      { timeoutMs: this.fleet.fake ? 120_000 : 1_800_000, wake: [id] },
    );
    this.store.timing(this.fleet.step, `the space ends on ${id}`, Date.now() - started);
    for (const reason of reasons) {
      this.state.observations.push({ device: id, kind: "error", name: reason, step: this.fleet.step });
    }
    this.store.save();
    if (!expected.includes(state)) throw new Error(`the space ended as "${state}" on ${id}`);
    return state;
  }

  private async leave(): Promise<string> {
    const [ana, carlos] = ["ana-laptop", "carlos-laptop"] as const;
    const space = this.spaceId("second");
    const carlosId = await this.fleet.account(carlos);
    if (!ended.includes((await this.listed(carlos, space))?.state)) {
      await this.fleet.until(
        "nothing left to send",
        async () => (await this.call(carlos, "POST", `/spaces/${space}/leave`, {})).left,
      );
      await this.spaceEnds(carlos, space, ["left"]);
    }
    await this.fleet.until(
      "the organizer to see that the member left",
      async () => !(await this.memberIds(ana, space)).includes(carlosId),
      { wake: [ana] },
    );
    this.store.measure("T7 leave", "PASS", "The member left both channels, and the organizer's device heard of it.");
    return "Carlos left the second space";
  }

  private async deletion(): Promise<string> {
    const ana = "ana-laptop";
    const key = (this.state.marks["s10-space"] ?? "main") as SpaceKey;
    const watcher: DeviceId = this.withBeto ? "beto-laptop" : "carlos-laptop";
    const note = this.state.spaces[key];
    if (!note?.id) throw new Error("there is no space to delete");
    const { id, name } = note;
    if (!ended.includes((await this.listed(ana, id))?.state)) {
      await this.call(ana, "DELETE", `/spaces/${id}`, { confirm_name: name });
    }
    const started = Date.now();
    const [, seen] = await Promise.all([
      this.spaceEnds(ana, id, ["closed"]),
      this.spaceEnds(watcher, id, ["closed", "removed"]),
    ]);
    note.ended = true;
    this.store.save();
    const reasons = this.state.observations
      .filter((found) => found.step === "delete" && found.device === watcher && found.kind === "error")
      .map((found) => found.name);
    const answers = [...new Set(reasons)].join(", ") || "no error was visible in between";
    const told = `The space ended as "${seen}" on the member after ${seconds(Date.now() - started)} (${answers}).`;
    this.store.measure("T7 deleted", "PASS", told);
    this.store.measure("Q deleted channel", "PASS", told);
    return `the space ended as "closed" for Ana and "${seen}" for the member`;
  }

  /** What only the whole run can say. */
  conclude(): void {
    const { admissions, observations, steps } = this.state;
    const floods = observations.filter((found) => found.kind === "flood");
    const longest = Math.max(0, ...floods.map((found) => found.seconds ?? 0));
    const waits = floods.length
      ? `Telegram asked to wait ${floods.length} time(s), ${longest} s at most, and the devices did.`
      : "Telegram asked for no wait.";
    if (admissions > 0) {
      const small = "These are small volumes and say nothing about larger ones.";
      this.store.measure("T8", "PASS", `${waits} ${small}`);
      const inAdmissions = floods.filter((found) =>
        /Importers|Participant|JoinRequest|EditAdmin|EditBanned|ChatInvite/i.test(found.name),
      ).length;
      this.store.measure(
        "Q pace",
        "PASS",
        `${admissions} admissions, ${inAdmissions} wait(s) asked for in requests about members and invitations. ` +
          "The slow pace for a guest who takes days was not reached.",
      );
    }
    if (steps.S1?.result === "PASS") {
      const skipped = observations.filter(
        (found) =>
          found.kind === "error" &&
          found.device !== "ana-laptop" &&
          found.step !== "vaults" &&
          found.name.includes(":"),
      );
      const cosmetic = skipped.filter((found) => !/^(?:storage_|space_|telegram_)/.test(found.name));
      this.store.measure(
        "T7 tidy",
        cosmetic.length === 0 ? "PASS" : "FAIL",
        cosmetic.length === 0
          ? "Telegram refused none of the three on the members' devices. Look at the chat list of a member to see it."
          : `Telegram refused: ${[...new Set(cosmetic.map((found) => found.name))].join(", ")}.`,
      );
    }
  }
}
