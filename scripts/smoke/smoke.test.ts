import { expect, test } from "bun:test";
import { join } from "node:path";
import { REPO_ROOT } from "../lib/engine";
import { parse as parseDevices } from "./two_devices";
import { parse as parsePeople } from "./two_people";

test("two_devices keeps the Python defaults, flags and subcommands", () => {
  expect(parseDevices([])).toEqual({
    command: "up",
    options: {
      root: join(REPO_ROOT, "data/dev/smoke"),
      reset: false,
      devices: 2,
      apiPort: 8000,
      webPort: 5173,
      relayUrl: null,
      noRelay: false,
      manualLogin: false,
      setup: "none",
      web: false,
    },
  });
  const up = parseDevices(["--setup", "paired", "--devices", "3", "--web", "--no-relay", "--root", "/tmp/s"]);
  expect(up).toMatchObject({ options: { setup: "paired", devices: 3, web: true, noRelay: true, root: "/tmp/s" } });
  expect(parseDevices(["fault", "flood_wait", "90"])).toMatchObject({
    command: "fault",
    kind: "flood_wait",
    seconds: 90,
  });
  expect(parseDevices(["fault", "clear"])).toMatchObject({ seconds: 60 });
  expect(parseDevices(["inbox", "x.jpg"])).toMatchObject({ command: "inbox", file: "x.jpg" });
  expect(() => parseDevices(["--devices", "6"])).toThrow("invalid choice");
  expect(() => parseDevices(["--setup", "nope"])).toThrow("invalid choice");
  expect(() => parseDevices(["fault", "storm"])).toThrow("invalid choice");
});

test("two_people keeps its defaults and the people subcommand", () => {
  expect(parsePeople([])).toMatchObject({
    command: "up",
    options: { root: join(REPO_ROOT, "data/dev/smoke-people"), people: 2, setup: "none" },
  });
  expect(parsePeople(["--people", "4", "--setup", "vaults"])).toMatchObject({
    options: { people: 4, setup: "vaults" },
  });
  expect(parsePeople(["people"])).toMatchObject({ command: "people" });
  expect(() => parsePeople(["--people", "5"])).toThrow("invalid choice");
});
