/** Deletes the test spaces through Bento, says what is left for the person, and signs the devices out. */

import { type Fleet, type Json, people } from "./fleet";
import { say } from "./sanitize";
import type { DeviceId, PersonId, Store } from "./state";

/** `CHANNEL_TITLES` of `bento-domain/src/vault.rs` and `space_channels.rs` of the MTProto adapter. */
const vaultTitles = ["Bento · Archivos", "Bento · Sync", "Bento · Bandeja"];
const spaceTitles = ["Bento · Compartido · Archivos", "Bento · Compartido · Sync"];
const over = ["closed", "left", "removed"];

export async function cleanUp(fleet: Fleet, store: Store): Promise<boolean> {
  const { state } = store;
  fleet.step = "cleanup";
  const devices = (Object.keys(state.devices) as DeviceId[]).filter((id) => state.devices[id] === "in");
  for (const id of devices) {
    await fleet.start(id);
    await fleet.account(id).catch(() => undefined);
  }
  let clean = true;
  if (devices.includes("ana-laptop")) clean = await deleteSpaces(fleet, store);
  else if (Object.values(state.spaces).some((space) => !space.ended)) clean = false;

  for (const id of devices) {
    // Without Ana's session nothing could delete the spaces that are left.
    if (id === "ana-laptop" && !clean) {
      say("ana-laptop stays signed in: run cleanup again to delete the space that is left");
      continue;
    }
    try {
      await fleet.call(id, "POST", "/account/logout");
      if ((await fleet.call(id, "GET", "/account")).step === "authorized") throw new Error("still signed in");
      state.devices[id] = "out";
      store.save();
      say(`${id}: signed out`);
    } catch (error) {
      clean = false;
      say(`${id}: could not be signed out (${(error as Error).message}); close it in Telegram › Settings › Devices`);
    }
  }
  fleet.watch();
  for (const { device, name, step } of state.observations) {
    if (step === "cleanup" && name === "log_out_not_confirmed") {
      say(`${device}: Telegram did not confirm the sign-out; close it in Telegram › Settings › Devices`);
    }
  }
  leftForThePerson(store, clean);
  return clean;
}

/** Only spaces this test wrote down before creating them. */
async function deleteSpaces(fleet: Fleet, store: Store): Promise<boolean> {
  let clean = true;
  const { items } = await fleet.call("ana-laptop", "GET", "/spaces");
  for (const [key, note] of Object.entries(store.state.spaces)) {
    const space = items.find(
      (item: Json) =>
        item.kind === "shared" && item.role === "owner" && (item.id === note.id || item.name === note.name),
    );
    if (!space || over.includes(space.state)) {
      // Never created, or gone already.
      note.ended = true;
      continue;
    }
    try {
      if (!space.deleting) {
        await fleet.call("ana-laptop", "DELETE", `/spaces/${space.id}`, { confirm_name: space.name });
      }
      await fleet.until(
        `the end of the space "${key}"`,
        async () => {
          const now = (await fleet.call("ana-laptop", "GET", "/spaces")).items;
          const found = now.find((item: Json) => item.id === space.id);
          return !found || over.includes(found.state);
        },
        { wake: ["ana-laptop"] },
      );
      note.ended = true;
      say(`space "${key}": deleted, with its channels`);
    } catch (error) {
      clean = false;
      say(`space "${key}": not deleted yet (${(error as Error).message})`);
    }
  }
  store.save();
  return clean;
}

function leftForThePerson(store: Store, clean: boolean): void {
  const withVault = (Object.entries(store.state.people) as [PersonId, { vault: string }][])
    .filter(([, { vault }]) => vault !== "none")
    .map(([person]) => person);
  if (withVault.length > 0) {
    say("\nBento does not delete a vault. With each test account, in Telegram (look in Archived chats), delete:");
    for (const person of withVault) {
      const titles = person === "ana" && !clean ? [...vaultTitles, ...spaceTitles] : vaultTitles;
      say(`  ${person}: ${titles.join(", ")}`);
    }
    say("  and the chat folder called Bento, if it stayed. If a title is there twice, stop: one is not of this test.");
  }
  const signedIn = (Object.keys(people) as DeviceId[]).filter((id) => store.state.devices[id] === "in");
  if (signedIn.length === 0) say("\nThen delete the directory of the test: it holds keys of the test vaults.");
}
