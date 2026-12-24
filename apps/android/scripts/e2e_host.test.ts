import { expect, test } from "bun:test";
import { createServer } from "node:net";
import { hostPort, parseHostArgs } from "./e2e_host";

test("host arguments keep the Python flags and defaults", () => {
  expect(parseHostArgs(["--root", "/tmp/x", "--fake-port", "9000"], { fake: 8790, desktop: 8791 })).toEqual({
    root: "/tmp/x",
    ports: { fake: 9000, desktop: 8791 },
  });
  expect(parseHostArgs(["--root=/r", "--desktop2-port=1"], { desktop2: 8792 }).ports.desktop2).toBe(1);
  expect(() => parseHostArgs([], { fake: 1 })).toThrow("--root is required");
  expect(() => parseHostArgs(["--root", "r", "--nope-port", "1"], { fake: 1 })).toThrow("unknown");
});

test("host ports are bindable, below the ephemeral range, and never a taken one", async () => {
  const port = await hostPort();
  expect(port).toBeGreaterThanOrEqual(20_000);
  expect(port).toBeLessThan(32_000);
  const server = createServer();
  await new Promise<void>((done) => server.listen(port, "127.0.0.1", done));
  server.close();

  const tried: number[] = [];
  const chosen = await hostPort(async (candidate) => tried.push(candidate) === 3);
  expect(tried).toHaveLength(3);
  expect(chosen).toBe(tried[2] as number);
  await expect(hostPort(async () => false)).rejects.toThrow("no free port");
});
