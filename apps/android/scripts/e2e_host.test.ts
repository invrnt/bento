import { expect, test } from "bun:test";
import { parseHostArgs } from "./e2e_host";

test("host arguments keep the Python flags and defaults", () => {
  expect(parseHostArgs(["--root", "/tmp/x", "--fake-port", "9000"], { fake: 8790, desktop: 8791 })).toEqual({
    root: "/tmp/x",
    ports: { fake: 9000, desktop: 8791 },
  });
  expect(parseHostArgs(["--root=/r", "--desktop2-port=1"], { desktop2: 8792 }).ports.desktop2).toBe(1);
  expect(() => parseHostArgs([], { fake: 1 })).toThrow("--root is required");
  expect(() => parseHostArgs(["--root", "r", "--nope-port", "1"], { fake: 1 })).toThrow("unknown");
});
