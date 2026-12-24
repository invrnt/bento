/** A space with things in it: what each surface of the library says about whose it is and where things go. */

import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { waitUntil } from "../lib/engine";
import { admit, fillSpace, type Person, type PersonId, photoName, settleMs } from "./cast";
import { familia, inSpace, photo, type Stage } from "./stage";

export const libraryPeople: PersonId[] = ["ana", "carlos", "beto"];

export async function libraryStory(stage: Stage, { ana, carlos, beto }: Record<PersonId, Person>): Promise<void> {
  await Promise.all([ana, carlos, beto].map((person) => person.signIn()));
  const [, own] = await Promise.all([stage.ownPhotos(ana, 0), stage.ownPhotos(carlos, 4)]);
  const space = (await ana.device.post("/spaces", { color: "green", name: familia })).id;
  await admit(ana, carlos, space);
  await admit(ana, beto, space);
  const shared = await fillSpace(space, ana, carlos, (index) => stage.picture(8 + index));
  await beto.waitForAssets([...shared.ana, ...shared.carlos]);

  await stage.scene("library", async () => {
    // The strip only shows what this person has not seen: it has to be the first visit of every window.
    await stage.everyVariant(ana, "library-organizer", inSpace(space, "/photos"), async (screen) => {
      await photo(screen, "IMG_").waitFor();
      await screen.page.getByRole("complementary", { name: screen.t("spaceNews.label", { space: familia }) }).waitFor();
    });
    await stage.everyVariant(carlos, "switcher", inSpace(space, "/photos"), async (screen) => {
      await photo(screen, "IMG_").waitFor();
      await screen.openSwitcher();
      await screen.see("spaces.menu.people");
    });
    await stage.everyVariant(ana, "info-panel", inSpace(space, "/photos"), async (screen) => {
      await photo(screen, photoName(0, 21)).click();
      await screen.button("viewer.info.title").click();
      await screen.page
        .getByText(screen.t("spaces.addedBy", { name: carlos.name }))
        .or(screen.page.getByText(carlos.name))
        .first()
        .waitFor();
    });
    await stage.everyVariant(ana, "drive", inSpace(space, "/drive"), (screen) =>
      screen.page.getByText("recibo-luz.txt").filter({ visible: true }).first().waitFor(),
    );
    const news = await stage.open(ana, inSpace(space, "/photos"));
    await news.page.getByRole("button", { name: new RegExp(`^${news.t("spaceNews.open")}: `) }).click();
    await news.page.getByRole("button", { name: news.t("spaceNews.dismiss") }).waitFor();
    await stage.shot(news, "news-open");
    const details = await stage.open(ana, inSpace(space, "/drive"));
    await details.button("drive.toolbar.details").click();
    const pane = details.page.getByRole("complementary", { name: details.t("drive.pane.label") });
    // The last one is the file itself; before it are the recent ones, which open it.
    await details.page
      .getByText("lista-del-viaje.txt")
      .filter({ visible: true })
      .last()
      .click({ modifiers: ["Control"] });
    await pane.getByText(carlos.name).waitFor();
    await stage.shot(details, "drive-details");
    const albums = await stage.open(beto, inSpace(space, "/albums"));
    await albums.page.getByText("Vacaciones").first().waitFor({ timeout: settleMs });
    await stage.shot(albums, "albums");
    const search = await stage.open(ana, inSpace(space, "/search?q=recibo"));
    await search.page.getByText("recibo-luz.txt").first().waitFor();
    await stage.shot(search, "search-in-the-space");
    const favorites = await stage.open(ana, inSpace(space, "/favorites"));
    await favorites.see("spaces.favorites.title", { name: familia });
    await stage.shot(favorites, "favorites-empty");
  });

  await stage.scene("upload", async () => {
    const screen = await stage.open(carlos, inSpace(space, "/photos"));
    await photo(screen, "IMG_").waitFor();
    const names = [18, 19].map((index) => photoName(0, index));
    await screen.page
      .locator('input[type="file"]')
      .first()
      .setInputFiles(
        names.map((name, index) => ({ buffer: Buffer.from(stage.picture(18 + index)), mimeType: "image/jpeg", name })),
      );
    await screen.page.getByRole("region", { name: screen.t("photos.upload.trayLabel") }).waitFor();
    await photo(screen, names[0] as string).waitFor({ timeout: settleMs });
    await stage.shot(screen, "upload-tray");
  });

  await stage.scene("transfer", async () => {
    const screen = await stage.open(carlos, "/photos");
    const mine = photo(screen, own[0] as string);
    const choose = async (key: "spaceTransfers.copy.to" | "spaceTransfers.move.to") => {
      await mine.focus();
      await mine.click({ button: "right" });
      await screen.menuItem(key, { space: familia }).waitFor();
      if (key === "spaceTransfers.copy.to") await stage.shot(screen, "photo-menu");
      await screen.menuItem(key, { space: familia }).click();
      await screen.see("spaceTransfers.dialog.visible.one", { space: familia });
    };
    await mine.waitFor();
    await choose("spaceTransfers.copy.to");
    await stage.shot(screen, "copy-dialog");
    await screen.dialog.getByText(screen.t("spaceTransfers.dialog.folder")).click();
    await screen.see("spaceTransfers.dialog.folderNeeded");
    await screen.dialog.getByText("Recibos de la casa").waitFor();
    await stage.shot(screen, "copy-dialog-folder");
    await screen.checkDialogFocus("copy to a space", mine);
    await choose("spaceTransfers.move.to");
    await stage.shot(screen, "move-dialog");
    await screen.dialogButton("spaceTransfers.dialog.startMove").click();
    await stage.ifCaught("the move under way", async () => {
      await screen.see("spaceTransfers.title.moving.one", { count: 1, space: familia }, 3_000);
      await stage.shot(screen, "moving", true);
    });
    await screen.button("spaceTransfers.undo").waitFor({ timeout: settleMs });
    await screen.page
      .getByRole("complementary", { name: screen.t("spaceTransfers.trayLabel") })
      .getByText(screen.t("spaceTransfers.title.moved.one", { count: 1, space: familia }))
      .waitFor({ timeout: settleMs });
    await stage.shot(screen, "moved");
    await photo(screen, own[1] as string).click({ button: "right" });
    await screen.menuItem("spaceTransfers.recent.menu").click();
    await screen.see("spaceTransfers.recent.body");
    await stage.shot(screen, "recent-moves");
    const from = await stage.open(carlos, inSpace(space, "/photos"));
    await photo(from, photoName(0, 20)).hover();
    await photo(from, photoName(0, 20)).click({ button: "right" });
    await from.menuItem("spaceTransfers.move.personal").waitFor();
    await stage.shot(from, "photo-menu-in-the-space");
    await from.menuItem("spaceTransfers.move.personal").click();
    await from.dialogButton("spaceTransfers.dialog.startMove").waitFor();
    await stage.shot(from, "move-to-mine-dialog");
  });

  await stage.scene("backup-folder", async () => {
    const path = carlos.folder(stage.world.root, "Camara");
    writeFileSync(join(path, "vieja.jpg"), stage.picture(20));
    await carlos.device.post("/backup/sources", { label: "Cámara", path });
    const screen = await stage.open(carlos, "/settings/backup");
    const picker = screen.page.getByLabel(screen.t("spaceBackup.labelFor", { folder: "Cámara" }));
    await picker.scrollIntoViewIfNeeded();
    await stage.shot(screen, "backup-destination");
    await picker.focus();
    await picker.selectOption({ label: familia });
    await screen.see("spaceBackup.dialog.visible", { space: familia });
    await stage.shot(screen, "backup-dialog");
    await screen.checkDialogFocus("backup destination", picker);
    await picker.selectOption({ label: familia });
    await screen.dialogButton("spaceBackup.confirm", { space: familia }).click();
    await screen.see("spaceBackup.visible", { space: familia });
    await stage.shot(screen, "backup-in-the-space");
  });

  await stage.scene("trash", async () => {
    const [anas] = shared.ana as [string];
    const [his] = shared.carlos as [string];
    await carlos.device.request("DELETE", `/assets/${anas}`);
    await carlos.device.request("DELETE", `/assets/${his}`);
    await waitUntil(async () => (await ana.device.get(`/trash?space=${space}`)).items.length === 2, {
      intervalMs: 300,
      timeoutMs: settleMs,
      what: "the trash of the space on the device of ana",
    });
    await stage.everyVariant(ana, "trash-organizer", inSpace(space, "/trash"), (screen) =>
      screen.button("trash.emptyAction").waitFor(),
    );
    await stage.everyVariant(carlos, "trash-member", inSpace(space, "/trash"), (screen) =>
      screen.button("trash.emptyAction").waitFor(),
    );
    const screen = await stage.open(carlos, inSpace(space, "/trash"));
    const empty = screen.button("trash.emptyAction");
    await empty.click();
    await screen.see("trash.emptyDialog.title");
    await stage.shot(screen, "trash-empty-dialog-member");
    await screen.checkDialogFocus("empty the trash", empty);
  });

  await stage.scene("several-spaces", async () => {
    const trip = (await ana.device.post("/spaces", { color: "amber", name: "Viaje a la costa" })).id;
    await ana.device.post("/spaces", { color: "shu", name: "Abuelos, tíos y primos de toda la vida" });
    await ana.device.post("/spaces", { color: "indigo", name: "Casa" });
    await admit(ana, beto, trip);
    await stage.everyVariant(ana, "switcher-full", inSpace(space, "/photos"), async (screen) => {
      await photo(screen, "IMG_").waitFor();
      await screen.openSwitcher();
      await screen.see("spaces.create.limit", { count: 4 });
    });
    await stage.everyVariant(ana, "settings-full", "/settings/spaces", (screen) =>
      screen.page.getByText("Viaje a la costa").filter({ visible: true }).first().waitFor(),
    );
    const screen = await stage.open(ana, inSpace(space, "/photos"));
    await photo(screen, photoName(0, 22)).click({ button: "right" });
    await screen.menuItem("spaceTransfers.copy.elsewhere").hover();
    await screen.page.getByRole("menuitem", { name: "Casa" }).waitFor();
    await stage.shot(screen, "photo-menu-several-spaces");
    const search = await stage.open(ana, inSpace(space, "/search?q=recibo"));
    await search.button("spaces.search.all").click();
    await search.page.getByText("recibo-luz.txt").first().waitFor();
    await stage.shot(search, "search-everywhere");
  });
}
