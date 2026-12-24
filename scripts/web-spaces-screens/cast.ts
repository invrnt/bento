/** The people of the story: each with their own Telegram account in the fake cloud, engine, web UI and files. */

import { Database } from "bun:sqlite";
import { mkdirSync } from "node:fs";
import { join } from "node:path";
import type { Browser } from "playwright";
import type { Device, World } from "../lib/devices";
import { sleep, waitUntil } from "../lib/engine";
import { serveWeb, type WebServer } from "./web-server";

/** What the devices do on their own: a worker tick or two and a sync cycle. */
export const settleMs = 90_000;

// biome-ignore lint/suspicious/noExplicitAny: the API's JSON
export type Json = any;

/** The seeded accounts, `apps/engine/crates/bento-adapters/src/fake_telegram/people.rs`. */
export const accounts = {
  ana: { id: 777000001, name: "Ana Demo" },
  beto: { id: 777000003, name: "Beto Gómez" },
  carlos: { id: 777000002, name: "Carlos Ruiz" },
  dani: { id: 777000004, name: "Dani Torres" },
} as const;

export type PersonId = keyof typeof accounts;

export class Person {
  open = true;

  private constructor(
    readonly id: PersonId,
    readonly device: Device,
    readonly web: WebServer,
  ) {}

  static async start(world: World, id: PersonId, dist: string, name = "laptop"): Promise<Person> {
    const device = await world.personDevice(id, name, {
      extraEnv: { BENTO_PUBLIC_SITE_URL: "https://bento.example", BENTO_SPACES_ENABLED: "true" },
    });
    return new Person(id, device, serveWeb(dist, device.port));
  }

  get name(): string {
    return accounts[this.id].name;
  }

  get userId(): number {
    return accounts[this.id].id;
  }

  async signIn(): Promise<void> {
    await this.device.signInWithQr();
    await this.device.post("/vault");
    await waitUntil(async () => (await this.device.get("/spaces")).can_create, {
      timeoutMs: settleMs,
      what: `the cloud of ${this.id}`,
    });
  }

  /** Makes the engine look at its spaces now and not at its next tick, up to a minute away; it changes nothing. */
  async nudge(): Promise<void> {
    if (!this.open) return;
    await this.device.request("PATCH", "/spaces/none", { notify: true }, [404]).catch(() => undefined);
  }

  async upload(spaceId: string, filename: string, content: Uint8Array, mime: string): Promise<string> {
    const form = new FormData();
    form.set("file", new Blob([content], { type: mime }), filename);
    form.set("mode", mime.startsWith("image/") ? "photos" : "drive");
    form.set("space_id", spaceId);
    return (await (await this.device.request("POST", "/assets/upload", form)).json()).id;
  }

  async waitForAssets(ids: string[]): Promise<void> {
    for (const id of ids) {
      await waitUntil(async () => (await fetch(`${this.device.baseUrl}/assets/${id}`)).ok, {
        intervalMs: 300,
        timeoutMs: settleMs,
        what: `${id} on the device of ${this.id}`,
      });
    }
  }

  async space(spaceId: string): Promise<Json | undefined> {
    return (await this.device.get("/spaces")).items.find((space: Json) => space.id === spaceId);
  }

  async waitForSpace(spaceId: string): Promise<void> {
    await waitUntil(
      async () => {
        const space = await this.space(spaceId);
        return space?.state === "active" && !space.bootstrap && !space.error;
      },
      { intervalMs: 500, timeoutMs: settleMs, what: `the space on the device of ${this.id}` },
    );
  }

  /** A new invitation, once the first batch of the space is out. */
  async invite(spaceId: string): Promise<Json> {
    return waitUntil(
      async () => {
        const answer = await this.device.request("POST", `/spaces/${spaceId}/invites`, undefined, [200, 409]);
        return answer.status === 200 ? answer.json() : null;
      },
      { intervalMs: 500, timeoutMs: settleMs, what: "an invitation" },
    );
  }

  waitForRequest(spaceId: string, userId: number): Promise<Json> {
    return waitUntil(
      async () => {
        const { items } = await this.device.get(`/spaces/${spaceId}/invites`);
        return items.find((invite: Json) =>
          invite.requests.some((request: Json) => request.user_id === userId && request.state === "pending"),
        );
      },
      { intervalMs: 500, timeoutMs: settleMs, what: `the request of ${userId}` },
    );
  }

  /**
   * Waits until the space ended on this device. A device that both channels refuse believes it only after ten
   * minutes, so the refusals it wrote down are made older here and the next one decides (as `wait_for_end` of
   * `bento-cli/tests/e2e_support/spaces.rs`).
   */
  async waitForEnd(spaceId: string): Promise<string> {
    return waitUntil(
      async () => {
        this.ageRefusals(spaceId);
        const { state } = (await this.space(spaceId)) ?? {};
        return ["left", "removed", "closed"].includes(state) ? (state as string) : null;
      },
      { intervalMs: 1_000, timeoutMs: settleMs, what: `the end of the space on the device of ${this.id}` },
    );
  }

  private ageRefusals(spaceId: string): void {
    const database = new Database(join(this.device.dataDir, "db", "bento.sqlite3"));
    try {
      database.exec("PRAGMA busy_timeout = 5000");
      const ago = (minutes: number) => new Date(Date.now() - minutes * 60_000).toISOString().replace("Z", "000Z");
      database
        .query("UPDATE space_sync_state SET value = ? WHERE space_id = ? AND key = 'space.access_failures'")
        .run(JSON.stringify({ count: 3, first_at: ago(20), last_at: ago(2) }), spaceId);
    } finally {
      database.close();
    }
  }

  /** Closes Bento on this device, and opens it again. */
  async quit(): Promise<void> {
    this.open = false;
    await this.device.stop();
  }

  async relaunch(): Promise<void> {
    await this.device.start();
    this.open = true;
  }

  folder(root: string, name: string): string {
    const path = join(root, `${this.id}-files`, name);
    mkdirSync(path, { recursive: true });
    return path;
  }
}

/** `guest` enters the space of `owner` without any screen. */
export async function admit(owner: Person, guest: Person, spaceId: string): Promise<void> {
  const { link } = await owner.invite(spaceId);
  await guest.device.post("/spaces/joins", { link });
  const invite = await owner.waitForRequest(spaceId, guest.userId);
  const keys = invite.introduced.find((shown: Json) => shown.user_id === guest.userId);
  await owner.device.post(`/spaces/${spaceId}/invites/${invite.id}/approve`, {
    emojis_match: false,
    sign_pub: keys?.sign_pub ?? null,
    user_id: guest.userId,
  });
  await guest.waitForSpace(spaceId);
}

/** Keeps every worker awake until it is stopped. */
export function keepAwake(people: Person[]): () => void {
  let running = true;
  void (async () => {
    while (running) {
      await Promise.all(people.map((person) => person.nudge()));
      await sleep(1_500);
    }
  })();
  return () => {
    running = false;
  };
}

/** Little landscapes drawn by the browser, in the shapes of a phone's photos: `count` JPEG files. */
export async function drawPhotos(browser: Browser, count: number): Promise<Uint8Array[]> {
  const page = await browser.newPage();
  const photos: Uint8Array[] = [];
  for (let index = 0; index < count; index += 1) {
    const hue = (index * 47) % 360;
    const [width, height] = index % 3 === 1 ? [720, 960] : [960, 720];
    await page.setViewportSize({ height, width });
    await page.setContent(`<style>
      body { margin: 0; height: 100vh; overflow: hidden; position: relative;
        background: linear-gradient(hsl(${hue} 70% 62%), hsl(${(hue + 50) % 360} 80% 85%) 62%); }
      div { position: absolute; }
      .sun { width: 14vw; height: 14vw; border-radius: 50%; background: hsl(45 95% 82%); top: 14%;
        left: ${15 + ((index * 23) % 60)}%; }
      .far { inset: 48% -20% 0 -20%; background: hsl(${hue} 30% 42%); border-radius: 60% 40% 0 0; }
      .near { inset: 66% -30% 0 -10%; background: hsl(${(hue + 90) % 360} 32% 28%); border-radius: 30% 70% 0 0; }
    </style><div class="sun"></div><div class="far"></div><div class="near"></div>`);
    photos.push(new Uint8Array(await page.screenshot({ quality: 82, type: "jpeg" })));
  }
  await page.close();
  return photos;
}

/** `IMG_20261224_1030…jpg`, `days` before today: Bento reads the date from the name. */
export function photoName(days: number, index: number): string {
  const day = new Date(Date.now() - days * 86_400_000).toISOString().slice(0, 10).replaceAll("-", "");
  return `IMG_${day}_10${String(index % 60).padStart(2, "0")}00.jpg`;
}

/** Eight photos, a folder, two documents and an album, from Ana and Carlos; returns what each one added. */
export async function fillSpace(
  space: string,
  ana: Person,
  carlos: Person,
  picture: (index: number) => Uint8Array,
): Promise<{ ana: string[]; carlos: string[] }> {
  const shared: { ana: string[]; carlos: string[] } = { ana: [], carlos: [] };
  for (let index = 0; index < 8; index += 1) {
    const [from, added] = index % 2 ? [carlos, shared.carlos] : [ana, shared.ana];
    added.push(await from.upload(space, photoName(Math.floor(index / 3), 20 + index), picture(index), "image/jpeg"));
  }
  await ana.device.post("/drive/folders", { name: "Recibos de la casa", space_id: space });
  const text = (line: string) => new TextEncoder().encode(line.repeat(20));
  shared.ana.push(await ana.upload(space, "recibo-luz.txt", text("Recibo de la luz. Total: 84.300\n"), "text/plain"));
  const list = text("Lista para el viaje: linterna, botas, mapa\n");
  shared.carlos.push(await carlos.upload(space, "lista-del-viaje.txt", list, "text/plain"));
  await Promise.all([ana.waitForAssets(shared.carlos), carlos.waitForAssets(shared.ana)]);
  const album = await ana.device.post("/photos/albums", { space_id: space, title: "Vacaciones" });
  await ana.device.post(`/photos/albums/${album.id}/items`, { asset_id: shared.ana[0] });
  return shared;
}
