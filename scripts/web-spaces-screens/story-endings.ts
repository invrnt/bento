/** How a space goes away: leaving it, being taken out of it, and deleting it; and Telegram out of reach. */

import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { waitUntil } from "../lib/engine";
import { withFakeCloud } from "../lib/fake-cloud";
import { admit, fillSpace, type Person, type PersonId, settleMs } from "./cast";
import { familia, inSpace, photo, type Stage } from "./stage";

export const endingsPeople: PersonId[] = ["ana", "carlos", "beto"];

export async function endingsStory(stage: Stage, { ana, carlos, beto }: Record<PersonId, Person>): Promise<void> {
  await Promise.all([ana, carlos, beto].map((person) => person.signIn()));
  await Promise.all([stage.ownPhotos(ana, 0), stage.ownPhotos(carlos, 4)]);
  const space = (await ana.device.post("/spaces", { color: "green", name: familia })).id;
  await admit(ana, carlos, space);
  await admit(ana, beto, space);
  const shared = await fillSpace(space, ana, carlos, (index) => stage.picture(8 + index));
  await beto.waitForAssets([...shared.ana, ...shared.carlos]);

  const trip = (await ana.device.post("/spaces", { color: "amber", name: "Viaje a la costa" })).id;
  await admit(ana, beto, trip);
  const camera = carlos.folder(stage.world.root, "Camara");
  writeFileSync(join(camera, "vieja.jpg"), stage.picture(20));
  await carlos.device.post("/backup/sources", { label: "Cámara", path: camera, space_id: space });
  let link = "";

  /** The invitation as it is opened from a chat: the page of the site hands its data to this address. */
  const invitation = () => `/invite${link.slice(link.indexOf("#"))}`;

  await stage.scene("leave", async () => {
    const screen = await stage.open(beto, inSpace(trip, "/people"));
    const leave = screen.button("people.leave", { space: "Viaje a la costa" });
    await leave.click();
    await screen.see("people.leave.body", { space: "Viaje a la costa" });
    await stage.shot(screen, "leave-dialog");
    await screen.checkDialogFocus("leave", leave);
    // Something that was not sent yet: Telegram does not answer for a while.
    await stage.ifCaught("leaving with something unsent", async () => {
      await withFakeCloud(stage.world.cloudDir, (cloud) => cloud.call("inject_fault", ["network"], { seconds: 300 }));
      try {
        await beto.upload(trip, "sin-enviar.jpg", stage.picture(21), "image/jpeg");
        await leave.click();
        await screen.dialogButton("people.leave.confirm").click();
        await screen.see("people.leave.pending.title", { space: "Viaje a la costa" });
        await stage.shot(screen, "leave-unsent-dialog");
        await screen.dialogButton("people.leave.pending.wait").click();
      } finally {
        await withFakeCloud(stage.world.cloudDir, (cloud) => cloud.call("clear_fault"));
      }
    });
    await waitUntil(async () => (await beto.device.get("/sync/status")).pending_uploads !== 1, {
      timeoutMs: 5_000,
    }).catch(() => undefined);
    await screen.goto(inSpace(trip, "/people"));
    await leave.click();
    await screen.dialogButton("people.leave.confirm").click();
    const discard = screen.dialogButton("people.leave.pending.discard");
    await stage.ifCaught("Beto while he leaves", async () => {
      await discard
        .or(screen.page.getByText(screen.t("people.leaving", { space: "Viaje a la costa" })))
        .first()
        .waitFor({ timeout: 5_000 });
      if (await discard.isVisible()) await discard.click();
      await screen.see("people.leaving", { space: "Viaje a la costa" }, 5_000);
      await stage.shot(screen, "leaving", true);
    });
    await beto.waitForEnd(trip);
    await screen.page.waitForURL("**/photos", { timeout: settleMs });
    await stage.shot(screen, "left");
  });

  await stage.scene("remove", async () => {
    const his = await stage.open(carlos, inSpace(space, "/photos"));
    await photo(his, "IMG_").waitFor();
    const screen = await stage.open(ana, inSpace(space, "/people"));
    const menu = screen.page.getByRole("button", { name: screen.t("people.menu", { name: carlos.name }) });
    const ask = async () => {
      await menu.click();
      await screen.menuItem("people.menu.remove", { space: familia }).click();
      await screen.see("people.remove.title", { name: carlos.name, space: familia });
    };
    await ask();
    await stage.shot(screen, "remove-dialog");
    await screen.checkDialogFocus("remove a person", menu);
    await ask();
    await screen.dialogButton("people.remove.confirm").click();
    await stage.ifCaught("the removal under way", async () => {
      await screen.see("people.removing", undefined, 5_000);
      await stage.shot(screen, "removing", true);
    });
    await stage.ifCaught("the removal done", async () => {
      await screen.see("people.remove.done", { name: carlos.name, space: familia }, settleMs);
      await stage.shot(screen, "removed-toast");
    });
    await carlos.waitForEnd(space);
    await his.page.waitForURL("**/photos", { timeout: settleMs });
    await his.see("spaces.ended.removed", { name: familia, owner: ana.name });
    await stage.shot(his, "removed-person-sees");
    await stage.everyVariant(carlos, "switcher-removed", "/photos", async (other) => {
      await photo(other, "IMG_").waitFor();
      await other.openSwitcher();
      await other.see("spaces.ended.removed", { name: familia, owner: ana.name });
    });
    await stage.everyVariant(carlos, "activity-removed", "/activity", (other) =>
      other.see("activity.attention.space_removed", { space: familia }),
    );
    const settings = await stage.open(carlos, "/settings/spaces");
    await settings.see("spacesSettings.ended");
    await stage.shot(settings, "settings-ended");
    const backup = await stage.open(carlos, "/settings/backup");
    await backup.page.getByLabel(backup.t("spaceBackup.labelFor", { folder: "Cámara" })).scrollIntoViewIfNeeded();
    await backup.see("spaceBackup.ended.named", { space: familia });
    await stage.shot(backup, "backup-space-ended");
    link = (await ana.invite(space)).web_link;
    const again = await stage.open(carlos, invitation());
    await again.see("joinSpace.blocked.former", { owner: ana.name });
    await stage.shot(again, "join-former-member");
  });

  await stage.scene("telegram-down", async () => {
    await withFakeCloud(stage.world.cloudDir, (cloud) => cloud.call("inject_fault", ["network"], { seconds: 60 }));
    try {
      const screen = await stage.open(ana, inSpace(space, "/people"));
      await screen.button("people.invite").click();
      await screen.dialog.getByRole("alert").waitFor({ timeout: 45_000 });
      await stage.shot(screen, "invite-telegram-down");
    } finally {
      await withFakeCloud(stage.world.cloudDir, (cloud) => cloud.call("clear_fault"));
    }
  });

  await stage.scene("delete", async () => {
    const his = await stage.open(beto, inSpace(space, "/photos"));
    await photo(his, "IMG_").waitFor();
    const screen = await stage.open(ana, inSpace(space, "/people"));
    const remove = screen.button("people.delete", { space: familia });
    await remove.click();
    const typed = screen.dialog.getByRole("textbox");
    await typed.waitFor();
    await stage.shot(screen, "delete-dialog");
    await screen.checkDialogFocus("delete the space", remove);
    await remove.click();
    await typed.fill(familia);
    await stage.shot(screen, "delete-dialog-ready");
    await screen.dialogButton("people.delete.confirm").click();
    await stage.ifCaught("the deletion under way", async () => {
      await screen.see("people.deleting", { space: familia }, 5_000);
      await stage.shot(screen, "deleting", true);
    });
    await ana.waitForEnd(space);
    await screen.page.waitForURL("**/photos", { timeout: settleMs });
    await stage.shot(screen, "deleted");
    await beto.waitForEnd(space);
    await his.page.waitForURL("**/photos", { timeout: settleMs });
    await stage.shot(his, "deleted-member-sees");
    await his.goto("/activity");
    await his.page.locator("[data-attention-id^='space_']").first().waitFor();
    await stage.shot(his, "deleted-activity");
    await his.goto("/photos");
    await his.openSwitcher();
    await stage.shot(his, "deleted-switcher");
  });
}
