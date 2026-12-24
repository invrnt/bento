/**
 * Screenshots of every shared-spaces screen of the web UI, against the real engine and the fake Telegram cloud.
 *
 *     bun scripts/web-spaces-screens/run.ts --story join|library|endings --out <dir> [--root <dir>] [--web apps/web/dist]
 *
 * What a person does goes through the UI; the API only prepares the rest. The stories do not need each other and can run
 * at the same time. A scene that fails leaves a screenshot and the next ones still run; the exit code is 1 then.
 * `<out>/index-<story>.json` lists every image with the console errors and failed requests of its page, and what the
 * keyboard found in each dialog. It runs in GitHub Actions (`web-spaces-screens.yml`), which has the engine and a browser.
 */

import { mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { parseArgs } from "node:util";
import { chromium } from "playwright";
import { World } from "../lib/devices";
import { REPO_ROOT, sleep } from "../lib/engine";
import { drawPhotos } from "./cast";
import { Recorder } from "./screen";
import { Stage } from "./stage";
import { endingsPeople, endingsStory } from "./story-endings";
import { joinPeople, joinStory } from "./story-join";
import { libraryPeople, libraryStory } from "./story-library";

const stories = {
  endings: { people: endingsPeople, tell: endingsStory },
  join: { people: joinPeople, tell: joinStory },
  library: { people: libraryPeople, tell: libraryStory },
};

const { values } = parseArgs({
  options: {
    out: { type: "string" },
    root: { type: "string" },
    story: { type: "string" },
    web: { default: join(REPO_ROOT, "apps/web/dist"), type: "string" },
  },
});
const name = values.story as keyof typeof stories;
if (!values.out || !(name in stories)) {
  console.error(`usage: run.ts --story ${Object.keys(stories).join("|")} --out <dir> [--root <dir>] [--web <dir>]`);
  process.exit(2);
}

const started = Date.now();
const recorder = new Recorder(resolve(values.out), name);
const world = new World(resolve(values.root ?? mkdtempSync(join(tmpdir(), "bento-screens-"))));
const browser = await chromium.launch();
try {
  const stage = new Stage(browser, recorder, world, resolve(values.web), await drawPhotos(browser, 22));
  const { people, tell } = stories[name];
  await stage.tell(people, (cast) => tell(stage, cast));
} catch (error) {
  console.error(error);
  recorder.failures.push({ error: String(error), file: null, scenario: recorder.scenario });
} finally {
  recorder.save();
  await Promise.race([Promise.all([browser.close(), world.stop()]), sleep(30_000)]);
}
const { failures, focus, notCaptured, shots } = recorder;
console.log(
  `${shots.length} screenshots, ${new Set(failures.map((failure) => failure.scenario)).size} failed scenes, ` +
    `${notCaptured.length} states not caught, ${focus.length} dialogs checked, ` +
    `${((Date.now() - started) / 60_000).toFixed(1)} min`,
);
process.exit(failures.length > 0 ? 1 : 0);
