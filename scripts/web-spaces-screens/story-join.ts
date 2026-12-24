/** From having no shared space to three people in one: creating, inviting, asking, admitting, and the people page. */

import { waitUntil } from "../lib/engine";
import { vaultChannels, withFakeCloud } from "../lib/fake-cloud";
import { type Json, type Person, type PersonId, settleMs } from "./cast";
import type { Screen } from "./screen";
import { familia, inSpace, photo, type Stage } from "./stage";

export const joinPeople: PersonId[] = ["ana", "carlos", "beto", "dani"];

export async function joinStory(stage: Stage, { ana, carlos, beto, dani }: Record<PersonId, Person>): Promise<void> {
  await Promise.all([ana, carlos, beto].map((person) => person.signIn()));
  await Promise.all([stage.ownPhotos(ana, 0), stage.ownPhotos(carlos, 4)]);
  let space = "";
  let link = "";

  await stage.scene("empty", async () => {
    await stage.everyVariant(ana, "settings-no-spaces", "/settings/spaces", (screen) =>
      screen.see("spacesSettings.empty"),
    );
    const screen = await stage.open(ana, "/photos");
    await photo(screen, "IMG_").waitFor();
    await screen.openSwitcher();
    await stage.shot(screen, "switcher-only-mine");
  });

  await stage.scene("create", async () => {
    const screen = await stage.open(ana, "/photos");
    await photo(screen, "IMG_").waitFor();
    const create = async () => {
      await screen.openSwitcher();
      await screen.menuItem("spaces.menu.create").click();
      await screen.see("createSpace.title");
    };
    await create();
    await screen.checkDialogFocus("create space", screen.switcher);
    await create();
    await stage.shot(screen, "create-dialog");
    const name = screen.dialog.getByRole("textbox", { name: screen.t("createSpace.name") });
    await name.fill("");
    await screen.dialogButton("createSpace.submit").click();
    await screen.see("createSpace.name.empty");
    await stage.shot(screen, "create-dialog-no-name");
    await name.fill(familia);
    await screen.dialog.getByText(screen.t("createSpace.color.green")).click();
    await screen.dialogButton("createSpace.submit").click();
    await stage.ifCaught("creating the space", async () => {
      await screen.see("createSpace.creating.body", undefined, 3_000);
      await stage.shot(screen, "creating", true);
    });
    await screen.dialogButton("inviteSpace.copy").waitFor({ timeout: settleMs });
    await stage.shot(screen, "created-invite");
    await screen.dialogButton("inviteSpace.copy").click();
    await screen.see("inviteSpace.copied");
    await stage.shot(screen, "invite-copied");
    link = await screen.page.evaluate(() => navigator.clipboard.readText());
    if (!link.startsWith("https://bento.example/invite#")) throw new Error("the copied link is not an invitation");
    await screen.dialogButton("common.close").click();
    await screen.see("photos.uploadFirst");
    await stage.shot(screen, "new-space-empty");
    space = (await ana.device.get("/spaces")).items.find((item: Json) => item.name === familia).id;
    await screen.goto(inSpace(space, "/drive"));
    await screen.see("spaces.destination", { name: familia });
    await stage.shot(screen, "new-space-empty-drive");
  });

  /** The invitation as it is opened from a chat: the page of the site hands its data to this address. */
  const invitation = () => `/invite${link.slice(link.indexOf("#"))}`;

  await stage.scene("invite-code", async () => {
    await stage.everyVariant(ana, "people-alone-with-invitation", inSpace(space, "/people"), (screen) =>
      screen.see("people.invitations.title"),
    );
    await stage.everyVariant(ana, "invite-dialog", inSpace(space, "/people"), async (screen) => {
      await screen.button("people.invitation.show").click();
      await screen.dialogButton("inviteSpace.copy").waitFor();
    });
    const screen = await stage.open(ana, inSpace(space, "/people"));
    const show = screen.button("people.invitation.show");
    await show.click();
    await screen.checkDialogFocus("invite", show);
    await screen.page.getByRole("button", { name: /Cancelar la invitación/ }).click();
    await screen.see("people.invitation.cancel.title");
    await stage.shot(screen, "cancel-invitation");
  });

  await stage.scene("open-link", async () => {
    await stage.everyVariant(carlos, "join-offer", invitation(), (screen) => screen.button("joinSpace.ask").waitFor());
    const mine = await stage.open(ana, invitation());
    await mine.see("joinSpace.blocked.own");
    await stage.shot(mine, "join-own-invitation");
    const broken = await stage.open(carlos, "/invite#v=1&d=abc");
    await broken.see("joinSpace.invalid");
    await stage.shot(broken, "join-broken-link");
    const none = await stage.open(carlos, "/invite");
    await none.see("joinSpace.none");
    await stage.shot(none, "join-no-link");
    await stage.everyVariant(dani, "join-without-bento", invitation(), (screen) =>
      screen.button("joinSpace.setUp").waitFor(),
    );
    const newcomer = await stage.open(dani, invitation());
    await newcomer.button("joinSpace.setUp").click();
    await newcomer.see("spaces.invitation.body");
    await stage.shot(newcomer, "first-run-with-invitation", true);
    // The code of the kit is on this screen, so there is no picture of it.
    await newcomer.button("recovery.later").click();
    await newcomer.button("firstRun.done.open").waitFor();
    await stage.shot(newcomer, "first-run-done");
    await newcomer.button("firstRun.done.open").click();
    await newcomer.button("joinSpace.ask").waitFor();
    await stage.shot(newcomer, "back-to-the-invitation");
  });

  const shownEmojis = (screen: Screen) =>
    screen.page
      .getByRole("list", { name: screen.t("safety.label") })
      .first()
      .locator("li > span:first-child")
      .allInnerTexts();

  await stage.scene("ask-and-wait", async () => {
    const screen = await stage.open(carlos, invitation());
    // With the keyboard alone, from the title that has the focus.
    const ask = screen.button("joinSpace.ask");
    await ask.waitFor();
    await screen.page.keyboard.press("Tab");
    if (!(await ask.evaluate((element) => element === document.activeElement))) {
      throw new Error("Tab does not reach «Pedir entrar» first");
    }
    await screen.page.keyboard.press("Enter");
    await screen.see("joinSpace.waiting.body", { owner: ana.name });
    await screen.page.getByRole("list", { name: screen.t("safety.label") }).waitFor();
    await stage.shot(screen, "waiting-after-asking");
    const cancel = screen.button("joinSpace.waiting.cancel");
    await cancel.click();
    await screen.see("joinSpace.cancel.title");
    await stage.shot(screen, "waiting-cancel-dialog");
    await screen.checkDialogFocus("cancel the request", cancel);
    await stage.everyVariant(carlos, "waiting", invitation(), (other) =>
      other.page.getByRole("list", { name: other.t("safety.label") }).waitFor(),
    );
    const library = await stage.open(carlos, "/photos");
    await photo(library, "IMG_").waitFor();
    await library.openSwitcher();
    await stage.shot(library, "switcher-pending");
    const settings = await stage.open(carlos, "/settings/spaces");
    await settings.see("spacesSettings.joins");
    await stage.shot(settings, "settings-pending");
  });

  await stage.scene("request", async () => {
    await ana.waitForRequest(space, carlos.userId);
    const library = await stage.open(ana, "/photos");
    await photo(library, "IMG_").waitFor();
    await stage.shot(library, "mine-while-someone-asks");
    await library.openSwitcher();
    await library.see("spaces.requests.one", { count: 1 });
    await stage.shot(library, "switcher-request");
    await stage.everyVariant(ana, "activity-request", "/activity", (screen) =>
      screen.see("activity.attention.space_join_request", { name: carlos.name, space: familia }),
    );
    await stage.everyVariant(ana, "request-card", inSpace(space, "/people"), (screen) =>
      screen.button("people.request.admit").waitFor(),
    );
  });

  await stage.scene("admit", async () => {
    const screen = await stage.open(ana, inSpace(space, "/people"));
    const guest = await stage.open(carlos, invitation());
    await guest.see("joinSpace.waiting.title", { space: familia });
    await screen.button("people.request.admit").click();
    await stage.ifCaught("Ana while Carlos gets his keys", async () => {
      await screen.see("people.granting", { name: carlos.name }, 5_000);
      await stage.shot(screen, "granting-list", true);
    });
    await stage.ifCaught("Carlos while he gets his keys", async () => {
      await guest.see("joinSpace.joining.title", { space: familia }, 5_000);
      await stage.shot(guest, "joining", true);
    });
    // The page of the invitation opens the space by itself.
    await guest.page.waitForURL(`**${inSpace(space, "/photos")}`, { timeout: settleMs });
    await stage.shot(guest, "arrived-in-the-space");
    await screen.page
      .getByRole("button", { name: screen.t("people.menu", { name: carlos.name }) })
      .waitFor({ timeout: settleMs });
    await stage.shot(screen, "admitted");
    await carlos.waitForSpace(space);
  });

  await stage.scene("admit-while-closed", async () => {
    // Beto asks and closes Bento; Ana lets him in from the dialog of the invitation, and closes hers.
    const screen = await stage.open(ana, inSpace(space, "/people"));
    await screen.button("people.invite").click();
    await screen.dialogButton("inviteSpace.copy").waitFor({ timeout: settleMs });
    await screen.dialogButton("inviteSpace.copy").click();
    await screen.see("inviteSpace.copied");
    link = await screen.page.evaluate(() => navigator.clipboard.readText());
    const guest = await stage.open(beto, invitation());
    await guest.button("joinSpace.ask").click();
    await guest.see("joinSpace.waiting.title", { space: familia });
    await screen.dialogButton("people.request.admit").waitFor({ timeout: settleMs });
    await stage.shot(screen, "invite-dialog-request");
    await stage.close(guest);
    await beto.quit();
    await screen.dialogButton("people.request.admit").click();
    await stage.ifCaught("the dialog while Beto has Bento closed", async () => {
      await screen.see("people.granting", { name: beto.name }, 5_000);
      await stage.shot(screen, "invite-dialog-granting", true);
    });
    await beto.relaunch();
    await stage.ifCaught("the dialog when Beto is in", async () => {
      await screen.see("people.joined", { name: beto.name, space: familia }, settleMs);
      await stage.shot(screen, "invite-dialog-joined");
    });
    await beto.waitForSpace(space);
    await waitUntil(async () => (await carlos.device.get(`/spaces/${space}/members`)).items.length === 3, {
      intervalMs: 500,
      timeoutMs: settleMs,
      what: "three people on the device of carlos",
    });
  });

  await stage.scene("people", async () => {
    await stage.everyVariant(ana, "people-organizer", inSpace(space, "/people"), (screen) =>
      screen.page.getByText(beto.name).first().waitFor(),
    );
    await stage.everyVariant(carlos, "people-member", inSpace(space, "/people"), (screen) =>
      screen.page.getByText(beto.name).first().waitFor(),
    );
    const screen = await stage.open(ana, inSpace(space, "/people"));
    const menu = screen.page.getByRole("button", { name: screen.t("people.menu", { name: carlos.name }) });
    await menu.click();
    await stage.shot(screen, "person-menu");
    await screen.menuItem("people.menu.verify").click();
    await screen.see("people.verify.title", { name: carlos.name });
    await stage.shot(screen, "verify-dialog");
    await screen.checkDialogFocus("verify", menu);
    await menu.click();
    await screen.menuItem("people.menu.verify").click();
    await screen.dialogButton("people.request.different").click();
    await screen.see("people.mismatch.title");
    await stage.shot(screen, "verify-emojis-differ");
    await screen.dialogButton("people.mismatch.back").click();
    await screen.dialogButton("people.request.same").click();
    await screen.see("people.verified");
    await stage.shot(screen, "verified");
    const edit = screen.button("people.edit");
    await edit.click();
    await screen.see("people.edit.body");
    await stage.shot(screen, "edit-dialog");
    await screen.checkDialogFocus("name and color", edit);
    const repair = screen.button("people.repair.confirm");
    await repair.click();
    await screen.see("people.repair.title", { space: familia });
    await stage.shot(screen, "repair-dialog");
    await screen.checkDialogFocus("repair", repair);
    await repair.scrollIntoViewIfNeeded();
    await screen.button("people.delete", { space: familia }).scrollIntoViewIfNeeded();
    await stage.shot(screen, "people-organizer-bottom");
  });

  await stage.scene("regain-access", async () => {
    // Beto lost every device and the kit, and starts again with the same account: only here are the emojis compared
    // before letting someone in. Telegram's own app is where he deleted his old cloud.
    await beto.quit();
    await withFakeCloud(stage.world.cloudDir, async (cloud) => {
      const actor = beto.userId;
      for (const chat of Object.values(vaultChannels(await cloud.call("dialogs", [], { actor })))) {
        await cloud.call("delete_channel", [chat], { actor });
      }
    });
    const again = await stage.join("beto", "new-laptop");
    await again.signIn();
    const inviting = await ana.invite(space);
    link = inviting.web_link;
    const guest = await stage.open(again, invitation());
    await guest.button("joinSpace.ask").click();
    // This account is already in the channels, so nobody has to admit it: the screen of who waits is skipped.
    await guest.see("joinSpace.readmission.title", { owner: ana.name });
    const [asked] = (await again.device.get("/spaces/joins")).items;
    const emojis: string[] = asked.safety_emojis;
    await stage.shot(guest, "regain-asking");
    await stage.everyVariant(again, "regain-settings", "/settings/spaces", (screen) =>
      screen.see("joinSpace.state.readmission", { owner: ana.name }),
    );
    await stage.everyVariant(ana, "regain-card", inSpace(space, "/people"), (screen) =>
      screen.see("people.readmit.title", { name: beto.name }, settleMs),
    );
    const screen = await stage.open(ana, inSpace(space, "/people"));
    await screen.button("people.readmit.admit").waitFor();
    const seen = await shownEmojis(screen);
    if (seen.length !== 10 || seen.join() !== emojis.join()) {
      throw new Error(`the emojis differ: Beto sees ${emojis.join("")} and Ana sees ${seen.join("")}`);
    }
    await screen.button("people.request.different").click();
    await screen.see("people.mismatch.title");
    await stage.shot(screen, "regain-emojis-differ");
    await screen.button("people.request.same").click();
    await stage.shot(screen, "regain-emojis-match");
    await screen.button("people.readmit.admit").click();
    await guest.page.waitForURL(`**${inSpace(space, "/photos")}`, { timeout: settleMs });
    await again.waitForSpace(space);
    await stage.shot(screen, "regained");
  });

  await stage.scene("activity", async () => {
    await stage.everyVariant(carlos, "activity-member", "/activity", (screen) =>
      screen.see("activity.attention.space_joined", { space: familia }),
    );
  });

  await stage.scene("stranger", async () => {
    link = (await ana.invite(space)).web_link;
    await dani.device.post("/spaces/joins", { link });
    await ana.waitForRequest(space, dani.userId);
    const screen = await stage.open(ana, inSpace(space, "/people"));
    await screen.see("people.request.stranger");
    await stage.shot(screen, "request-stranger");
    await screen.button("people.request.reject").click();
    await screen.see("people.request.rejected", { name: dani.name });
    await stage.shot(screen, "request-rejected");
    // Another invitation, cancelled before he opens it.
    const cancelled = await ana.invite(space);
    await ana.device.request("DELETE", `/spaces/${space}/invites/${cancelled.id}`);
    link = cancelled.web_link;
    const late = await stage.open(dani, invitation());
    await late.button("joinSpace.ask").click();
    await stage.ifCaught("asking with a cancelled invitation", async () => {
      await late.see("joinSpace.blocked.used", { owner: ana.name });
      await stage.shot(late, "join-cancelled-invitation");
    });
  });
}
