/**
 * Screenshots of every shared-spaces screen of the web UI, against the real engine and the fake Telegram cloud.
 *
 *     bun scripts/web-spaces-screens/run.ts --out <dir> [--root <dir>] [--web apps/web/dist]
 *
 * Ana organizes a space, Carlos and Beto join it and Dani does not get in. What a person does goes through the UI; the
 * API only prepares the rest. A scene that fails leaves a screenshot and the next ones still run; the exit code is 1
 * then. `<out>/index.json` lists every image with the console errors and failed requests of its page, and what the
 * keyboard found in each dialog. It runs in GitHub Actions (`web-spaces-screens.yml`), which has the engine and a browser.
 */

import { mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { parseArgs } from "node:util";
import { type Browser, chromium, type Locator } from "playwright";
import { World } from "../lib/devices";
import { REPO_ROOT, sleep, waitUntil } from "../lib/engine";
import { withFakeCloud } from "../lib/fake-cloud";
import { admit, drawPhotos, type Json, keepAwake, Person, photoName, settleMs } from "./cast";
import { base, Recorder, Screen, type Variant, variants } from "./screen";

const familia = "Familia";
const personal = "personal";

const { values: options } = parseArgs({
  options: {
    out: { type: "string" },
    root: { type: "string" },
    web: { default: join(REPO_ROOT, "apps/web/dist"), type: "string" },
  },
});
if (!options.out) throw new Error("--out is required");

const out = resolve(options.out);
const root = resolve(options.root ?? mkdtempSync(join(tmpdir(), "bento-screens-")));
const recorder = new Recorder(out);
const world = new World(root);
const screens = new Set<Screen>();
const encoder = new TextEncoder();

// Scenes ------------------------------------------------------------------------------------------

/** A part of the story. What fails in it is recorded with what was on screen. */
async function scene(name: string, body: () => Promise<void>): Promise<void> {
  recorder.scenario = name;
  const started = Date.now();
  try {
    await body();
    console.log(`ok    ${name} (${((Date.now() - started) / 1000).toFixed(1)} s)`);
  } catch (error) {
    const message = (error as Error).message.split("\n").slice(0, 12).join("\n");
    console.error(`FAIL  ${name}\n${message}`);
    let number = 0;
    for (const screen of screens) {
      number += 1;
      const file = `FAIL-${name}-${number}-${screen.person}.png`;
      const taken = await screen.page.screenshot({ path: join(out, file), timeout: 5_000 }).then(
        () => file,
        () => null,
      );
      recorder.failures.push({ error: message, file: taken, scenario: name });
    }
    if (screens.size === 0) recorder.failures.push({ error: message, file: null, scenario: name });
  }
  await Promise.all([...screens].map((screen) => close(screen)));
  recorder.save();
}

/** A state that passes too fast to be sure of it: written down when it was not caught, without failing. */
async function ifCaught(what: string, body: () => Promise<void>): Promise<void> {
  try {
    await body();
  } catch (error) {
    const reason = (error as Error).message.split("\n")[0] ?? "";
    console.log(`miss  ${what}: ${reason}`);
    recorder.notCaptured.push({ reason, scenario: what });
  }
}

async function open(browser: Browser, person: Person, path: string, variant: Variant = base): Promise<Screen> {
  const screen = await Screen.open(browser, recorder, person.id, person.web.url, variant);
  screens.add(screen);
  await screen.goto(path);
  return screen;
}

async function close(screen: Screen): Promise<void> {
  screens.delete(screen);
  await screen.close().catch(() => undefined);
}

/** The same screen in light, dark, a phone and English, each in a window of its own. */
async function everyVariant(
  browser: Browser,
  person: Person,
  name: string,
  path: string,
  show: (screen: Screen) => Promise<unknown>,
): Promise<void> {
  const numbered = recorder.number(name);
  await Promise.all(
    variants.map(async (variant) => {
      const screen = await open(browser, person, path, variant);
      await show(screen);
      await screen.shot(numbered);
      await close(screen);
    }),
  );
}

const shot = (screen: Screen, name: string) => screen.shot(recorder.number(name));

const photo = (screen: Screen, name: string): Locator => screen.page.getByRole("gridcell", { name }).first();

const inSpace = (id: string, path: string) => `/spaces/${encodeURIComponent(id)}${path}`;

// The story ---------------------------------------------------------------------------------------

async function story(browser: Browser): Promise<void> {
  const dist = resolve(options.web as string);
  const [ana, carlos, beto, dani] = await Promise.all(
    (["ana", "carlos", "beto", "dani"] as const).map((id) => Person.start(world, id, dist)),
  );
  if (!ana || !carlos || !beto || !dani) throw new Error("someone did not start");
  const people = [ana, carlos, beto, dani];
  const stopNudging = keepAwake(people);
  try {
    await tell(browser, ana, carlos, beto, dani);
  } finally {
    stopNudging();
    for (const person of people) {
      writeFileSync(join(root, `${person.id}.log`), `${person.device.logTail("api", 400)}\n`);
      await person.web.stop();
    }
  }
}

async function tell(browser: Browser, ana: Person, carlos: Person, beto: Person, dani: Person): Promise<void> {
  await Promise.all([ana, carlos, beto].map((person) => person.signIn()));
  const pictures = await drawPhotos(browser, 22);
  const picture = (index: number) => pictures[index % pictures.length] as Uint8Array;
  const own: Record<string, string> = {};
  for (const [index, name] of ["a", "b", "c", "d"].entries()) {
    own[name] = photoName(index, index);
    await carlos.upload(personal, own[name], picture(index), "image/jpeg");
    await ana.upload(personal, photoName(index, 10 + index), picture(index + 4), "image/jpeg");
  }
  let space = "";
  let link = "";

  await scene("empty", async () => {
    await everyVariant(browser, ana, "settings-no-spaces", "/settings/spaces", (screen) =>
      screen.see("spacesSettings.empty"),
    );
    const screen = await open(browser, ana, "/photos");
    await photo(screen, "IMG_").waitFor();
    await screen.openSwitcher();
    await shot(screen, "switcher-only-mine");
  });

  await scene("create", async () => {
    const screen = await open(browser, ana, "/photos");
    await photo(screen, "IMG_").waitFor();
    const create = async () => {
      await screen.openSwitcher();
      await screen.menuItem("spaces.menu.create").click();
      await screen.see("createSpace.title");
    };
    await create();
    await screen.checkDialogFocus("create space", screen.switcher);
    await create();
    await shot(screen, "create-dialog");
    const name = screen.dialog.getByRole("textbox", { name: screen.t("createSpace.name") });
    await name.fill("");
    await screen.dialogButton("createSpace.submit").click();
    await screen.see("createSpace.name.empty");
    await shot(screen, "create-dialog-no-name");
    await name.fill(familia);
    await screen.dialog.getByText(screen.t("createSpace.color.green")).click();
    await screen.dialogButton("createSpace.submit").click();
    await ifCaught("creating the space", async () => {
      await screen.see("createSpace.creating.body", undefined, 3_000);
      await shot(screen, "creating");
    });
    await screen.dialogButton("inviteSpace.copy").waitFor({ timeout: settleMs });
    await shot(screen, "created-invite");
    await screen.dialogButton("inviteSpace.copy").click();
    await screen.see("inviteSpace.copied");
    await shot(screen, "invite-copied");
    link = await screen.page.evaluate(() => navigator.clipboard.readText());
    if (!link.startsWith("https://bento.example/invite#")) throw new Error("the copied link is not an invitation");
    await screen.dialogButton("common.close").click();
    await screen.see("photos.uploadFirst");
    await shot(screen, "new-space-empty");
    space = (await ana.device.get("/spaces")).items.find((item: Json) => item.name === familia).id;
    await screen.goto(inSpace(space, "/drive"));
    await screen.see("spaces.destination", { name: familia });
    await shot(screen, "new-space-empty-drive");
  });

  /** The invitation as it is opened from a chat: the page of the site hands its data to this address. */
  const invitation = () => `/invite${link.slice(link.indexOf("#"))}`;

  await scene("invite-code", async () => {
    await everyVariant(browser, ana, "people-alone-with-invitation", inSpace(space, "/people"), (screen) =>
      screen.see("people.invitations.title"),
    );
    await everyVariant(browser, ana, "invite-dialog", inSpace(space, "/people"), async (screen) => {
      await screen.button("people.invitation.show").click();
      await screen.dialogButton("inviteSpace.copy").waitFor();
    });
    const screen = await open(browser, ana, inSpace(space, "/people"));
    const show = screen.button("people.invitation.show");
    await show.click();
    await screen.checkDialogFocus("invite", show);
    await screen.page.getByRole("button", { name: /Cancelar la invitación/ }).click();
    await screen.see("people.invitation.cancel.title");
    await shot(screen, "cancel-invitation");
  });

  await scene("open-link", async () => {
    await everyVariant(browser, carlos, "join-offer", invitation(), (screen) =>
      screen.button("joinSpace.ask").waitFor(),
    );
    const mine = await open(browser, ana, invitation());
    await mine.see("joinSpace.blocked.own");
    await shot(mine, "join-own-invitation");
    const broken = await open(browser, carlos, "/invite#v=1&d=abc");
    await broken.see("joinSpace.invalid");
    await shot(broken, "join-broken-link");
    const none = await open(browser, carlos, "/invite");
    await none.see("joinSpace.none");
    await shot(none, "join-no-link");
    await everyVariant(browser, dani, "join-without-bento", invitation(), (screen) =>
      screen.button("joinSpace.setUp").waitFor(),
    );
    const newcomer = await open(browser, dani, invitation());
    await newcomer.button("joinSpace.setUp").click();
    await newcomer.see("spaces.invitation.title");
    await shot(newcomer, "first-run-with-invitation");
  });

  let emojis: string[] = [];
  const shownEmojis = (screen: Screen) =>
    screen.page
      .getByRole("list", { name: screen.t("safety.label") })
      .first()
      .locator("li > span:first-child")
      .allInnerTexts();

  await scene("ask-and-wait", async () => {
    const screen = await open(browser, carlos, invitation());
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
    emojis = await shownEmojis(screen);
    await shot(screen, "waiting-after-asking");
    const cancel = screen.button("joinSpace.waiting.cancel");
    await cancel.click();
    await screen.see("joinSpace.cancel.title");
    await shot(screen, "waiting-cancel-dialog");
    await screen.checkDialogFocus("cancel the request", cancel);
    await everyVariant(browser, carlos, "waiting", invitation(), (other) =>
      other.page.getByRole("list", { name: other.t("safety.label") }).waitFor(),
    );
    const library = await open(browser, carlos, "/photos");
    await photo(library, "IMG_").waitFor();
    await library.openSwitcher();
    await shot(library, "switcher-pending");
    const settings = await open(browser, carlos, "/settings/spaces");
    await settings.see("spacesSettings.joins");
    await shot(settings, "settings-pending");
  });

  await scene("request", async () => {
    await ana.waitForRequest(space, carlos.userId);
    const library = await open(browser, ana, "/photos");
    await photo(library, "IMG_").waitFor();
    await shot(library, "mine-while-someone-asks");
    await library.openSwitcher();
    await library.see("spaces.requests.one", { count: 1 });
    await shot(library, "switcher-request");
    await everyVariant(browser, ana, "activity-request", "/activity", (screen) =>
      screen.see("activity.attention.space_join_request", { name: carlos.name, space: familia }),
    );
    await everyVariant(browser, ana, "request-card", inSpace(space, "/people"), (screen) =>
      screen.page.getByRole("list", { name: screen.t("safety.label") }).waitFor(),
    );
  });

  await scene("admit", async () => {
    const screen = await open(browser, ana, inSpace(space, "/people"));
    await screen.button("people.request.admit").waitFor();
    const seen = await shownEmojis(screen);
    if (seen.length !== 10 || seen.join() !== emojis.join()) {
      throw new Error(`the emojis differ: Carlos saw ${emojis.join("")} and Ana sees ${seen.join("")}`);
    }
    await screen.button("people.request.different").click();
    await screen.see("people.mismatch.title");
    await shot(screen, "request-emojis-differ");
    await screen.button("people.request.same").click();
    await shot(screen, "request-emojis-match");
    const guest = await open(browser, carlos, invitation());
    await guest.see("joinSpace.waiting.title", { space: familia });
    await screen.button("people.request.admit").click();
    await ifCaught("Ana while Carlos gets his keys", async () => {
      await screen.see("people.granting", { name: carlos.name }, 5_000);
      await shot(screen, "granting-list");
    });
    await ifCaught("Carlos while he gets his keys", async () => {
      await guest.see("joinSpace.joining.title", { space: familia }, 5_000);
      await shot(guest, "joining");
    });
    // The page of the invitation opens the space by itself.
    await guest.page.waitForURL(`**${inSpace(space, "/photos")}`, { timeout: settleMs });
    await shot(guest, "arrived-in-the-space");
    await screen.page
      .getByRole("button", { name: screen.t("people.menu", { name: carlos.name }) })
      .waitFor({ timeout: settleMs });
    await shot(screen, "admitted");
    await carlos.waitForSpace(space);
  });

  await scene("admit-while-closed", async () => {
    // Beto asks and closes Bento; Ana lets him in from the dialog of the invitation, and closes hers.
    const screen = await open(browser, ana, inSpace(space, "/people"));
    await screen.button("people.invite").click();
    await screen.dialogButton("inviteSpace.copy").waitFor({ timeout: settleMs });
    await screen.dialogButton("inviteSpace.copy").click();
    await screen.see("inviteSpace.copied");
    link = await screen.page.evaluate(() => navigator.clipboard.readText());
    const guest = await open(browser, beto, invitation());
    await guest.button("joinSpace.ask").click();
    await guest.see("joinSpace.waiting.title", { space: familia });
    await screen.dialogButton("people.request.admit").waitFor({ timeout: settleMs });
    await shot(screen, "invite-dialog-request");
    await close(guest);
    await beto.quit();
    await screen.dialogButton("people.request.admit").click();
    await ifCaught("the dialog while Beto has Bento closed", async () => {
      await screen.see("people.granting", { name: beto.name }, 5_000);
      await shot(screen, "invite-dialog-granting");
    });
    await beto.relaunch();
    await ifCaught("the dialog when Beto is in", async () => {
      await screen.see("people.joined", { name: beto.name, space: familia }, settleMs);
      await shot(screen, "invite-dialog-joined");
    });
    await beto.waitForSpace(space);
    await waitUntil(async () => (await carlos.device.get(`/spaces/${space}/members`)).items.length === 3, {
      intervalMs: 500,
      timeoutMs: settleMs,
      what: "three people on the device of carlos",
    });
  });

  await scene("people", async () => {
    await everyVariant(browser, ana, "people-organizer", inSpace(space, "/people"), (screen) =>
      screen.page.getByText(beto.name).first().waitFor(),
    );
    await everyVariant(browser, carlos, "people-member", inSpace(space, "/people"), (screen) =>
      screen.page.getByText(beto.name).first().waitFor(),
    );
    const screen = await open(browser, ana, inSpace(space, "/people"));
    const menu = screen.page.getByRole("button", { name: screen.t("people.menu", { name: carlos.name }) });
    await menu.click();
    await shot(screen, "person-menu");
    await screen.menuItem("people.menu.verify").click();
    await screen.see("people.verify.title", { name: carlos.name });
    await shot(screen, "verify-dialog");
    await screen.checkDialogFocus("verify", menu);
    await menu.click();
    await screen.menuItem("people.menu.verify").click();
    await screen.dialogButton("people.request.different").click();
    await screen.see("people.mismatch.title");
    await shot(screen, "verify-emojis-differ");
    await screen.dialogButton("people.mismatch.back").click();
    await screen.dialogButton("people.request.same").click();
    await screen.see("people.verified");
    await shot(screen, "verified");
    const edit = screen.button("people.edit");
    await edit.click();
    await screen.see("people.edit.body");
    await shot(screen, "edit-dialog");
    await screen.checkDialogFocus("name and color", edit);
    const repair = screen.button("people.repair.confirm");
    await repair.click();
    await screen.see("people.repair.title", { space: familia });
    await shot(screen, "repair-dialog");
    await screen.checkDialogFocus("repair", repair);
    await repair.scrollIntoViewIfNeeded();
    await screen.button("people.delete", { space: familia }).scrollIntoViewIfNeeded();
    await shot(screen, "people-organizer-bottom");
  });

  const shared: Record<"ana" | "carlos", string[]> = { ana: [], carlos: [] };

  await scene("fill", async () => {
    for (let index = 0; index < 8; index += 1) {
      const from = index % 2 ? carlos : ana;
      const id = await from.upload(
        space,
        photoName(Math.floor(index / 3), 20 + index),
        picture(8 + index),
        "image/jpeg",
      );
      shared[from.id as "ana" | "carlos"].push(id);
    }
    await ana.device.post("/drive/folders", { name: "Recibos de la casa", space_id: space });
    const receipt = encoder.encode("Recibo de la luz. Total: 84.300\n".repeat(20));
    const notes = encoder.encode("Lista para el viaje: linterna, botas, mapa\n".repeat(10));
    shared.ana.push(await ana.upload(space, "recibo-luz.txt", receipt, "text/plain"));
    shared.carlos.push(await carlos.upload(space, "lista-del-viaje.txt", notes, "text/plain"));
    await Promise.all([ana, carlos, beto].map((person) => person.waitForAssets([...shared.ana, ...shared.carlos])));
    const album = await ana.device.post("/photos/albums", { space_id: space, title: "Vacaciones" });
    await ana.device.post(`/photos/albums/${album.id}/items`, { asset_id: shared.ana[0] });
  });

  await scene("library", async () => {
    // The strip only shows what this person has not seen: it has to be the first visit of every window.
    await everyVariant(browser, ana, "library-organizer", inSpace(space, "/photos"), async (screen) => {
      await photo(screen, "IMG_").waitFor();
      await screen.page.getByRole("complementary", { name: screen.t("spaceNews.label", { space: familia }) }).waitFor();
    });
    await everyVariant(browser, carlos, "switcher", inSpace(space, "/photos"), async (screen) => {
      await photo(screen, "IMG_").waitFor();
      await screen.openSwitcher();
      await screen.see("spaces.menu.people");
    });
    await everyVariant(browser, ana, "info-panel", inSpace(space, "/photos"), async (screen) => {
      await photo(screen, photoName(0, 21)).click();
      await screen.button("viewer.info.title").click();
      await screen.page
        .getByText(screen.t("spaces.addedBy", { name: carlos.name }))
        .or(screen.page.getByText(carlos.name))
        .first()
        .waitFor();
    });
    await everyVariant(browser, ana, "drive", inSpace(space, "/drive"), (screen) =>
      screen.page.getByText("recibo-luz.txt").filter({ visible: true }).first().waitFor(),
    );
    const news = await open(browser, ana, inSpace(space, "/photos"));
    await news.page.getByRole("button", { name: new RegExp(`^${news.t("spaceNews.open")}: `) }).click();
    await news.page.getByRole("button", { name: news.t("spaceNews.dismiss") }).waitFor();
    await shot(news, "news-open");
    const details = await open(browser, ana, inSpace(space, "/drive"));
    await details.page.getByText("lista-del-viaje.txt").filter({ visible: true }).first().click();
    const pane = details.page.getByRole("complementary", { name: details.t("drive.pane.label") });
    if (!(await pane.isVisible())) await details.button("drive.toolbar.details").click();
    await pane.getByText(carlos.name).waitFor();
    await shot(details, "drive-details");
    const albums = await open(browser, beto, inSpace(space, "/albums"));
    await albums.page.getByText("Vacaciones").first().waitFor({ timeout: settleMs });
    await shot(albums, "albums");
    const search = await open(browser, ana, inSpace(space, "/search?q=recibo"));
    await search.page.getByText("recibo-luz.txt").first().waitFor();
    await shot(search, "search-in-the-space");
    const favorites = await open(browser, ana, inSpace(space, "/favorites"));
    await favorites.see("spaces.favorites.title", { name: familia });
    await shot(favorites, "favorites-empty");
  });

  await scene("upload", async () => {
    const screen = await open(browser, carlos, inSpace(space, "/photos"));
    await photo(screen, "IMG_").waitFor();
    const names = [18, 19].map((index) => photoName(0, index));
    await screen.page
      .locator('input[type="file"]')
      .first()
      .setInputFiles(
        names.map((name, index) => ({ buffer: Buffer.from(picture(18 + index)), mimeType: "image/jpeg", name })),
      );
    await screen.page.getByRole("complementary", { name: screen.t("photos.upload.trayLabel") }).waitFor();
    await photo(screen, names[0] as string).waitFor({ timeout: settleMs });
    await shot(screen, "upload-tray");
  });

  await scene("transfer", async () => {
    const screen = await open(browser, carlos, "/photos");
    const mine = photo(screen, own.a as string);
    const choose = async (key: "spaceTransfers.copy.to" | "spaceTransfers.move.to") => {
      await mine.click({ button: "right" });
      await screen.menuItem(key, { space: familia }).waitFor();
      if (key === "spaceTransfers.copy.to") await shot(screen, "photo-menu");
      await screen.menuItem(key, { space: familia }).click();
      await screen.see("spaceTransfers.dialog.visible", { space: familia });
    };
    await mine.waitFor();
    await choose("spaceTransfers.copy.to");
    await shot(screen, "copy-dialog");
    await screen.dialog.getByText(screen.t("spaceTransfers.dialog.folder")).click();
    await screen.see("spaceTransfers.dialog.folderNeeded");
    await screen.dialog.getByText("Recibos de la casa").waitFor();
    await shot(screen, "copy-dialog-folder");
    await screen.checkDialogFocus("copy to a space", mine);
    await choose("spaceTransfers.move.to");
    await shot(screen, "move-dialog");
    await screen.dialogButton("spaceTransfers.dialog.startMove").click();
    await ifCaught("the move under way", async () => {
      await screen.see("spaceTransfers.title.moving.one", { count: 1, space: familia }, 3_000);
      await shot(screen, "moving");
    });
    await screen.button("spaceTransfers.undo").waitFor({ timeout: settleMs });
    await screen.page
      .getByRole("complementary", { name: screen.t("spaceTransfers.trayLabel") })
      .getByText(screen.t("spaceTransfers.title.moved.one", { count: 1, space: familia }))
      .waitFor({ timeout: settleMs });
    await shot(screen, "moved");
    await photo(screen, own.b as string).click({ button: "right" });
    await screen.menuItem("spaceTransfers.recent.menu").click();
    await screen.see("spaceTransfers.recent.body");
    await shot(screen, "recent-moves");
    const from = await open(browser, carlos, inSpace(space, "/photos"));
    await photo(from, photoName(0, 20)).hover();
    await photo(from, photoName(0, 20)).click({ button: "right" });
    await from.menuItem("spaceTransfers.move.personal").waitFor();
    await shot(from, "photo-menu-in-the-space");
    await from.menuItem("spaceTransfers.move.personal").click();
    await from.dialogButton("spaceTransfers.dialog.startMove").waitFor();
    await shot(from, "move-to-mine-dialog");
  });

  await scene("backup-folder", async () => {
    const path = carlos.folder(root, "Camara");
    writeFileSync(join(path, "vieja.jpg"), picture(20));
    await carlos.device.post("/backup/sources", { label: "Cámara", path });
    const screen = await open(browser, carlos, "/settings/backup");
    const picker = screen.page.getByLabel(screen.t("spaceBackup.labelFor", { folder: "Cámara" }));
    await picker.scrollIntoViewIfNeeded();
    await shot(screen, "backup-destination");
    await picker.selectOption({ label: familia });
    await screen.see("spaceBackup.dialog.visible", { space: familia });
    await shot(screen, "backup-dialog");
    await screen.checkDialogFocus("backup destination", picker);
    await picker.selectOption({ label: familia });
    await screen.dialogButton("spaceBackup.confirm", { space: familia }).click();
    await screen.see("spaceBackup.visible", { space: familia });
    await shot(screen, "backup-in-the-space");
  });

  await scene("activity", async () => {
    await everyVariant(browser, carlos, "activity-member", "/activity", (screen) =>
      screen.see("activity.attention.space_joined", { space: familia }),
    );
  });

  await scene("trash", async () => {
    const [anas] = shared.ana as [string];
    const [his] = shared.carlos as [string];
    await carlos.device.request("DELETE", `/assets/${anas}`);
    await carlos.device.request("DELETE", `/assets/${his}`);
    await waitUntil(async () => (await ana.device.get(`/trash?space=${space}`)).items.length === 2, {
      intervalMs: 300,
      timeoutMs: settleMs,
      what: "the trash of the space on the device of ana",
    });
    await everyVariant(browser, ana, "trash-organizer", inSpace(space, "/trash"), (screen) =>
      screen.button("trash.emptyAction").waitFor(),
    );
    await everyVariant(browser, carlos, "trash-member", inSpace(space, "/trash"), (screen) =>
      screen.button("trash.emptyAction").waitFor(),
    );
    const screen = await open(browser, carlos, inSpace(space, "/trash"));
    const empty = screen.button("trash.emptyAction");
    await empty.click();
    await screen.see("trash.emptyDialog.title");
    await shot(screen, "trash-empty-dialog-member");
    await screen.checkDialogFocus("empty the trash", empty);
  });

  await scene("stranger", async () => {
    await dani.signIn();
    link = (await ana.invite(space)).web_link;
    await dani.device.post("/spaces/joins", { link });
    await ana.waitForRequest(space, dani.userId);
    const screen = await open(browser, ana, inSpace(space, "/people"));
    await screen.see("people.request.stranger");
    await shot(screen, "request-stranger");
    await screen.button("people.request.reject").click();
    await screen.see("people.request.rejected", { name: dani.name });
    await shot(screen, "request-rejected");
    // Another invitation, cancelled before he opens it.
    const cancelled = await ana.invite(space);
    await ana.device.request("DELETE", `/spaces/${space}/invites/${cancelled.id}`);
    link = cancelled.web_link;
    const late = await open(browser, dani, invitation());
    await late.button("joinSpace.ask").click();
    await ifCaught("asking with a cancelled invitation", async () => {
      await late.see("joinSpace.blocked.used", { owner: ana.name });
      await shot(late, "join-cancelled-invitation");
    });
  });

  let trip = "";

  await scene("several-spaces", async () => {
    trip = (await ana.device.post("/spaces", { color: "amber", name: "Viaje a la costa" })).id;
    await ana.device.post("/spaces", { color: "shu", name: "Abuelos, tíos y primos de toda la vida" });
    await ana.device.post("/spaces", { color: "indigo", name: "Casa" });
    await admit(ana, beto, trip);
    await everyVariant(browser, ana, "switcher-full", inSpace(space, "/photos"), async (screen) => {
      await photo(screen, "IMG_").waitFor();
      await screen.openSwitcher();
      await screen.see("spaces.create.limit", { count: 4 });
    });
    await everyVariant(browser, ana, "settings-full", "/settings/spaces", (screen) =>
      screen.page.getByText("Viaje a la costa").filter({ visible: true }).first().waitFor(),
    );
    const screen = await open(browser, ana, inSpace(space, "/photos"));
    await photo(screen, photoName(0, 21)).click({ button: "right" });
    await screen.menuItem("spaceTransfers.copy.elsewhere").hover();
    await screen.page.getByRole("menuitem", { name: "Casa" }).waitFor();
    await shot(screen, "photo-menu-several-spaces");
    const search = await open(browser, ana, inSpace(space, "/search?q=recibo"));
    await search.button("spaces.search.all").click();
    await search.page.getByText("recibo-luz.txt").first().waitFor();
    await shot(search, "search-everywhere");
  });

  await scene("leave", async () => {
    const screen = await open(browser, beto, inSpace(trip, "/people"));
    const leave = screen.button("people.leave", { space: "Viaje a la costa" });
    await leave.click();
    await screen.see("people.leave.body", { space: "Viaje a la costa" });
    await shot(screen, "leave-dialog");
    await screen.checkDialogFocus("leave", leave);
    // Something that was not sent yet: Telegram does not answer for a while.
    await ifCaught("leaving with something unsent", async () => {
      await withFakeCloud(world.cloudDir, (cloud) => cloud.call("inject_fault", ["network"], { seconds: 300 }));
      try {
        await beto.upload(trip, "sin-enviar.jpg", picture(21), "image/jpeg");
        await leave.click();
        await screen.dialogButton("people.leave.confirm").click();
        await screen.see("people.leave.pending.title", { space: "Viaje a la costa" });
        await shot(screen, "leave-unsent-dialog");
        await screen.dialogButton("people.leave.pending.wait").click();
      } finally {
        await withFakeCloud(world.cloudDir, (cloud) => cloud.call("clear_fault"));
      }
    });
    await waitUntil(async () => (await beto.device.get("/sync/status")).pending_uploads !== 1, {
      timeoutMs: 5_000,
    }).catch(() => undefined);
    await screen.goto(inSpace(trip, "/people"));
    await leave.click();
    await screen.dialogButton("people.leave.confirm").click();
    const discard = screen.dialogButton("people.leave.pending.discard");
    await ifCaught("Beto while he leaves", async () => {
      await discard
        .or(screen.page.getByText(screen.t("people.leaving", { space: "Viaje a la costa" })))
        .first()
        .waitFor({ timeout: 5_000 });
      if (await discard.isVisible()) await discard.click();
      await screen.see("people.leaving", { space: "Viaje a la costa" }, 5_000);
      await shot(screen, "leaving");
    });
    await beto.waitForEnd(trip);
    await screen.page.waitForURL("**/photos", { timeout: settleMs });
    await shot(screen, "left");
  });

  await scene("remove", async () => {
    const his = await open(browser, carlos, inSpace(space, "/photos"));
    await photo(his, "IMG_").waitFor();
    const screen = await open(browser, ana, inSpace(space, "/people"));
    const menu = screen.page.getByRole("button", { name: screen.t("people.menu", { name: carlos.name }) });
    const ask = async () => {
      await menu.click();
      await screen.menuItem("people.menu.remove", { space: familia }).click();
      await screen.see("people.remove.title", { name: carlos.name, space: familia });
    };
    await ask();
    await shot(screen, "remove-dialog");
    await screen.checkDialogFocus("remove a person", menu);
    await ask();
    await screen.dialogButton("people.remove.confirm").click();
    await ifCaught("the removal under way", async () => {
      await screen.see("people.removing", undefined, 5_000);
      await shot(screen, "removing");
    });
    await ifCaught("the removal done", async () => {
      await screen.see("people.remove.done", { name: carlos.name, space: familia }, settleMs);
      await shot(screen, "removed-toast");
    });
    await carlos.waitForEnd(space);
    await his.page.waitForURL("**/photos", { timeout: settleMs });
    await his.see("spaces.ended.removed", { name: familia, owner: ana.name });
    await shot(his, "removed-person-sees");
    await everyVariant(browser, carlos, "switcher-removed", "/photos", async (other) => {
      await photo(other, "IMG_").waitFor();
      await other.openSwitcher();
      await other.see("spaces.ended.removed", { name: familia, owner: ana.name });
    });
    await everyVariant(browser, carlos, "activity-removed", "/activity", (other) =>
      other.see("activity.attention.space_removed", { space: familia }),
    );
    const settings = await open(browser, carlos, "/settings/spaces");
    await settings.see("spacesSettings.ended");
    await shot(settings, "settings-ended");
    const backup = await open(browser, carlos, "/settings/backup");
    await backup.page.getByLabel(backup.t("spaceBackup.labelFor", { folder: "Cámara" })).scrollIntoViewIfNeeded();
    await backup.see("spaceBackup.ended.named", { space: familia });
    await shot(backup, "backup-space-ended");
    link = (await ana.invite(space)).web_link;
    const again = await open(browser, carlos, invitation());
    await again.see("joinSpace.blocked.former", { owner: ana.name });
    await shot(again, "join-former-member");
  });

  await scene("telegram-down", async () => {
    await withFakeCloud(world.cloudDir, (cloud) => cloud.call("inject_fault", ["network"], { seconds: 60 }));
    try {
      const screen = await open(browser, ana, inSpace(space, "/people"));
      await screen.button("people.invite").click();
      await screen.dialog.getByRole("alert").waitFor({ timeout: 45_000 });
      await shot(screen, "invite-telegram-down");
    } finally {
      await withFakeCloud(world.cloudDir, (cloud) => cloud.call("clear_fault"));
    }
  });

  await scene("delete", async () => {
    const his = await open(browser, beto, inSpace(space, "/photos"));
    await photo(his, "IMG_").waitFor();
    const screen = await open(browser, ana, inSpace(space, "/people"));
    const remove = screen.button("people.delete", { space: familia });
    await remove.click();
    const typed = screen.dialog.getByRole("textbox");
    await typed.waitFor();
    await shot(screen, "delete-dialog");
    await screen.checkDialogFocus("delete the space", remove);
    await remove.click();
    await typed.fill(familia);
    await shot(screen, "delete-dialog-ready");
    await screen.dialogButton("people.delete.confirm").click();
    await ifCaught("the deletion under way", async () => {
      await screen.see("people.deleting", { space: familia }, 5_000);
      await shot(screen, "deleting");
    });
    await ana.waitForEnd(space);
    await screen.page.waitForURL("**/photos", { timeout: settleMs });
    await shot(screen, "deleted");
    await beto.waitForEnd(space);
    await his.page.waitForURL("**/photos", { timeout: settleMs });
    await shot(his, "deleted-member-sees");
    await his.goto("/activity");
    await his.page.locator("[data-attention-id^='space_']").first().waitFor();
    await shot(his, "deleted-activity");
    await his.goto("/photos");
    await his.openSwitcher();
    await shot(his, "deleted-switcher");
  });
}

const browser = await chromium.launch();
const started = Date.now();
try {
  await story(browser);
} catch (error) {
  console.error(error);
  recorder.failures.push({ error: String(error), file: null, scenario: recorder.scenario });
} finally {
  recorder.save();
  await Promise.race([Promise.all([browser.close(), world.stop()]), sleep(30_000)]);
}
const { failures, focus, notCaptured, shots } = recorder;
const minutes = ((Date.now() - started) / 60_000).toFixed(1);
console.log(
  `${shots.length} screenshots, ${new Set(failures.map((failure) => failure.scenario)).size} failed scenes, ` +
    `${notCaptured.length} states not caught, ${focus.length} dialogs checked, ${minutes} min`,
);
process.exit(failures.length > 0 ? 1 : 0);
