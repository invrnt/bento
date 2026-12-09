import { describe, expect, test } from "bun:test";
import { envWithPathFirst } from "../src/runner.ts";

describe("envWithPathFirst", () => {
  test("folds the Windows Path spelling into one PATH with the directory first", () => {
    const env = envWithPathFirst("C:\\node", { Path: "C:\\Git\\usr\\bin;C:\\Windows\\System32", HOME: "h" });
    expect(env.Path).toBeUndefined();
    expect(env.PATH?.startsWith("C:\\node")).toBe(true);
    expect(env.PATH).toContain("C:\\Git\\usr\\bin");
    expect(env.HOME).toBe("h");
  });

  test("keeps PATH unchanged without a directory", () => {
    expect(envWithPathFirst(null, { PATH: "/usr/bin" }).PATH).toBe("/usr/bin");
  });
});
