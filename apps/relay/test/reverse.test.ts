import { runInDurableObject } from "cloudflare:test";
import { describe, expect, it } from "vitest";

import { NAMEPLATE_ATTEMPT_LIMIT } from "../src/protocol";
import { ROOM_STATE_KEY, type RoomState } from "../src/room";
import {
  type TestSocket,
  bytes,
  connect,
  expectError,
  expectPeerLeft,
  freshNameplate,
  openHost,
  openPair,
  randomIp,
  roomStub,
} from "./helpers";

function readState(nameplate: string): Promise<RoomState | undefined> {
  return runInDurableObject(roomStub(nameplate), (_instance, ctx) => ctx.storage.kv.get<RoomState>(ROOM_STATE_KEY));
}

/** Guest opens (shows the code), host joins (scans it); all join frames consumed. */
async function openReversePair(nameplate: string): Promise<{ host: TestSocket; guest: TestSocket }> {
  const guest = await connect(nameplate, "guest", undefined, "open");
  const guestWelcome = await guest.nextJson();
  expect(guestWelcome).toEqual({ type: "welcome", role: "guest", expires_at: expect.any(String) });

  const host = await connect(nameplate, "host", undefined, "join");
  expect(await host.nextJson()).toEqual({ type: "welcome", role: "host", expires_at: guestWelcome.expires_at });
  expect(await host.nextJson()).toEqual({ type: "peer_joined" });
  expect(await guest.nextJson()).toEqual({ type: "peer_joined" });
  return { host, guest };
}

describe("reverse flow (guest opens, host joins)", () => {
  it("pairs and relays frames both ways", async () => {
    const nameplate = freshNameplate();
    const { host, guest } = await openReversePair(nameplate);

    host.send(bytes(32, 1));
    expect(await guest.nextBinary()).toEqual(bytes(32, 1));
    guest.send(bytes(48, 2));
    expect(await host.nextBinary()).toEqual(bytes(48, 2));
    host.send(bytes(8, 3));
    expect(await guest.nextBinary()).toEqual(bytes(8, 3));

    expect(await readState(nameplate)).toMatchObject({
      opener: "guest",
      guest_joined: true,
      host_frames: 2,
      guest_frames: 1,
    });

    guest.send(JSON.stringify({ type: "close" }));
    expect(await guest.nextJson()).toEqual({ type: "closed", reason: "burned" });
    await expectPeerLeft(host);
  });

  it("persists the opener role", async () => {
    const nameplate = freshNameplate();
    const guest = await connect(nameplate, "guest", undefined, "open");
    expect(await guest.nextJson()).toMatchObject({ type: "welcome", role: "guest" });
    expect(await readState(nameplate)).toMatchObject({ opener: "guest", guest_joined: false });
    guest.close();
  });

  it("rejects a guest joining a guest-opened room with room_not_found", async () => {
    const nameplate = freshNameplate();
    const opener = await connect(nameplate, "guest", undefined, "open");
    expect(await opener.nextJson()).toMatchObject({ type: "welcome", role: "guest" });

    await expectError(await connect(nameplate, "guest"), "room_not_found");
    await expectError(await connect(nameplate, "guest", undefined, "join"), "room_not_found");

    // The opener is untouched and a host can still join.
    expect(opener.pending()).toEqual([]);
    const host = await connect(nameplate, "host", undefined, "join");
    expect(await host.nextJson()).toMatchObject({ type: "welcome", role: "host" });
    expect(await host.nextJson()).toEqual({ type: "peer_joined" });
    expect(await opener.nextJson()).toEqual({ type: "peer_joined" });
    opener.close();
  });

  it("rejects a host joining a host-opened room with room_not_found", async () => {
    const nameplate = freshNameplate();
    const host = await openHost(nameplate);
    await expectError(await connect(nameplate, "host", undefined, "join"), "room_not_found");
    expect(host.pending()).toEqual([]);
    host.close();
  });

  it("rejects a host joining when no room is open with room_not_found", async () => {
    await expectError(await connect(freshNameplate(), "host", undefined, "join"), "room_not_found");
  });

  it("rejects a guest opener on a taken nameplate with nameplate_taken", async () => {
    const nameplate = freshNameplate();
    const host = await openHost(nameplate);
    await expectError(await connect(nameplate, "guest", undefined, "open"), "nameplate_taken");
    host.close();

    const other = freshNameplate();
    const guest = await connect(other, "guest", undefined, "open");
    expect(await guest.nextJson()).toMatchObject({ type: "welcome", role: "guest" });
    await expectError(await connect(other, "guest", undefined, "open"), "nameplate_taken");
    await expectError(await connect(other, "host"), "nameplate_taken");
    guest.close();
  });

  it("rejects a third connection with room_full (host joiner) or nameplate_taken (opener)", async () => {
    const nameplate = freshNameplate();
    const { host, guest } = await openReversePair(nameplate);
    await expectError(await connect(nameplate, "host", undefined, "join"), "room_full");
    await expectError(await connect(nameplate, "guest", undefined, "open"), "nameplate_taken");
    host.close();
    await expectPeerLeft(guest);
  });

  it("treats a stored room without an opener as host-opened", async () => {
    const nameplate = freshNameplate();
    const host = await openHost(nameplate);
    await runInDurableObject(roomStub(nameplate), (_instance, ctx) => {
      const state = ctx.storage.kv.get<RoomState>(ROOM_STATE_KEY);
      if (state === undefined) {
        throw new Error("expected a room");
      }
      delete state.opener;
      ctx.storage.kv.put(ROOM_STATE_KEY, state);
    });

    await expectError(await connect(nameplate, "host", undefined, "join"), "room_not_found");
    const guest = await connect(nameplate, "guest");
    expect(await guest.nextJson()).toMatchObject({ type: "welcome", role: "guest" });
    expect(await guest.nextJson()).toEqual({ type: "peer_joined" });
    expect(await host.nextJson()).toEqual({ type: "peer_joined" });
    host.close();
  });
});

describe("explicit default modes", () => {
  it("host mode=open and guest mode=join behave like the defaults", async () => {
    const nameplate = freshNameplate();
    const host = await connect(nameplate, "host", undefined, "open");
    expect(await host.nextJson()).toMatchObject({ type: "welcome", role: "host" });
    const guest = await connect(nameplate, "guest", undefined, "join");
    expect(await guest.nextJson()).toMatchObject({ type: "welcome", role: "guest" });
    expect(await guest.nextJson()).toEqual({ type: "peer_joined" });
    expect(await host.nextJson()).toEqual({ type: "peer_joined" });
    expect(await readState(nameplate)).toMatchObject({ opener: "host", guest_joined: true });
    host.close();
  });

  it("default (no mode) pairing records the host as opener", async () => {
    const nameplate = freshNameplate();
    const { host, guest } = await openPair(nameplate);
    expect(await readState(nameplate)).toMatchObject({ opener: "host", guest_joined: true });
    guest.send(bytes(4));
    expect(await host.nextBinary()).toEqual(bytes(4));
    host.close();
  });
});

describe("per-nameplate budget by mode", () => {
  it("over budget: openers get nameplate_taken, joiners get rate_limited", async () => {
    const nameplate = freshNameplate();
    for (let i = 0; i < NAMEPLATE_ATTEMPT_LIMIT; i += 1) {
      await expectError(await connect(nameplate, "host", randomIp(), "join"), "room_not_found");
    }
    await expectError(await connect(nameplate, "guest", randomIp(), "open"), "nameplate_taken");
    await expectError(await connect(nameplate, "host", randomIp(), "join"), "rate_limited");
    // Defaults are unchanged.
    await expectError(await connect(nameplate, "host", randomIp()), "nameplate_taken");
    await expectError(await connect(nameplate, "guest", randomIp()), "rate_limited");
  });
});
