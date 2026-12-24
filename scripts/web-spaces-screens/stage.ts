/** What the stories are told with: scenes, windows, screenshots and the people on stage. */

import { writeFileSync } from "node:fs";
import { join } from "node:path";
import type { Browser, Locator } from "playwright";
import type { World } from "../lib/devices";
import { keepAwake, Person, type PersonId, photoName } from "./cast";
import { base, type Recorder, Screen, type Variant, variants } from "./screen";

export const familia = "Familia";
export const personal = "personal";

export class Stage {
  private readonly screens = new Set<Screen>();
  private readonly people: Person[] = [];

  constructor(
    readonly browser: Browser,
    readonly recorder: Recorder,
    readonly world: World,
    readonly dist: string,
    readonly pictures: Uint8Array[],
  ) {}

  /** A part of the story. What fails in it is recorded with what was on screen. */
  async scene(name: string, body: () => Promise<void>): Promise<void> {
    this.recorder.scenario = name;
    const started = Date.now();
    try {
      await body();
      console.log(`ok    ${name} (${((Date.now() - started) / 1000).toFixed(1)} s)`);
    } catch (error) {
      const message = (error as Error).message.split("\n").slice(0, 12).join("\n");
      console.error(`FAIL  ${name}\n${message}`);
      let number = 0;
      for (const screen of this.screens) {
        number += 1;
        const file = `FAIL-${name}-${number}-${screen.person}.png`;
        const taken = await screen.page.screenshot({ path: join(this.recorder.out, file), timeout: 5_000 }).then(
          () => file,
          () => null,
        );
        this.recorder.failures.push({ error: message, file: taken, scenario: name });
      }
      if (this.screens.size === 0) this.recorder.failures.push({ error: message, file: null, scenario: name });
    }
    await Promise.all([...this.screens].map((screen) => this.close(screen)));
    this.recorder.save();
  }

  /** A state that passes too fast to be sure of it: written down when it was not caught, without failing. */
  async ifCaught(what: string, body: () => Promise<void>): Promise<void> {
    try {
      await body();
    } catch (error) {
      const reason = (error as Error).message.split("\n")[0] ?? "";
      console.log(`miss  ${what}: ${reason}`);
      this.recorder.notCaptured.push({ reason, scenario: what });
    }
  }

  async open(person: Person, path: string, variant: Variant = base): Promise<Screen> {
    const screen = await Screen.open(this.browser, this.recorder, person.id, person.web.url, variant);
    this.screens.add(screen);
    await screen.goto(path);
    return screen;
  }

  async close(screen: Screen): Promise<void> {
    this.screens.delete(screen);
    await screen.close().catch(() => undefined);
  }

  /** The same screen in light, dark, a phone and English, each in a window of its own. */
  async everyVariant(
    person: Person,
    name: string,
    path: string,
    show: (screen: Screen) => Promise<unknown>,
  ): Promise<void> {
    const numbered = this.recorder.number(name);
    await Promise.all(
      variants.map(async (variant) => {
        const screen = await this.open(person, path, variant);
        await show(screen);
        await screen.shot(numbered);
        await this.close(screen);
      }),
    );
  }

  shot(screen: Screen, name: string, passing = false): Promise<void> {
    return screen.shot(this.recorder.number(name), passing);
  }

  /** Starts Bento for `ids`, tells the story and closes it. */
  async tell(ids: PersonId[], story: (people: Record<PersonId, Person>) => Promise<void>): Promise<void> {
    const people = await Promise.all(ids.map((id) => this.join(id)));
    const stopNudging = keepAwake(this.people);
    try {
      await story(Object.fromEntries(people.map((person) => [person.id, person])) as Record<PersonId, Person>);
    } finally {
      stopNudging();
      for (const person of this.people) {
        writeFileSync(join(this.world.root, `${person.device.name}.log`), `${person.device.logTail("api", 400)}\n`);
        await person.web.stop();
      }
    }
  }

  /** Another device of `id`, kept awake like the rest. */
  async join(id: PersonId, device?: string): Promise<Person> {
    const person = await Person.start(this.world, id, this.dist, device);
    this.people.push(person);
    return person;
  }

  picture(index: number): Uint8Array {
    return this.pictures[index % this.pictures.length] as Uint8Array;
  }

  /** Four photos of the last days in Mi espacio; returns their names. */
  async ownPhotos(person: Person, first: number): Promise<string[]> {
    const names = [0, 1, 2, 3].map((index) => photoName(index, first + index));
    for (const [index, name] of names.entries()) {
      await person.upload(personal, name, this.picture(first + index), "image/jpeg");
    }
    return names;
  }
}

export const photo = (screen: Screen, name: string): Locator => screen.page.getByRole("gridcell", { name }).first();

export const inSpace = (id: string, path: string) => `/spaces/${encodeURIComponent(id)}${path}`;
