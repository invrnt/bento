import { afterAll, beforeAll, expect, test } from "bun:test";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { serveWeb, type WebServer } from "./web-server";

let dist: string;
let web: WebServer;
const engine = Bun.serve({
  hostname: "127.0.0.1",
  port: 0,
  fetch: async (request) =>
    Response.json(
      {
        body: await request.text(),
        method: request.method,
        origin: request.headers.get("origin"),
        path: new URL(request.url).pathname + new URL(request.url).search,
      },
      { status: 201 },
    ),
});

beforeAll(() => {
  dist = mkdtempSync(join(tmpdir(), "bento-web-server-"));
  writeFileSync(join(dist, "index.html"), "the app");
  writeFileSync(join(dist, "app.js"), "the code");
  web = serveWeb(dist, engine.port as number);
});

afterAll(async () => {
  await web.stop();
  await engine.stop(true);
  rmSync(dist, { recursive: true });
});

test("serves the built files and the app for every other address", async () => {
  expect(await (await fetch(`${web.url}/app.js`)).text()).toBe("the code");
  expect(await (await fetch(`${web.url}/settings/spaces`)).text()).toBe("the app");
});

test("passes the api on to the engine as a request of its own origin", async () => {
  const answer = await fetch(`${web.url}/api/spaces?x=1`, {
    body: "hello",
    headers: { origin: web.url },
    method: "POST",
  });
  expect(answer.status).toBe(201);
  expect(await answer.json()).toEqual({ body: "hello", method: "POST", origin: null, path: "/api/spaces?x=1" });
});

test("says so when the engine is not running", async () => {
  const alone = serveWeb(dist, 1);
  expect((await fetch(`${alone.url}/api/health`)).status).toBe(502);
  await alone.stop();
});
