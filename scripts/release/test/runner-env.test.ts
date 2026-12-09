import { describe, expect, test } from "bun:test";
import { envWithPathFirst, host, spawnTarget } from "../src/runner.ts";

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

describe("spawnTarget", () => {
  test("runs other files directly", () => {
    expect(spawnTarget("/usr/bin/bash", ["x.sh"])).toEqual(["/usr/bin/bash", ["x.sh"], false]);
  });

  test("routes a Windows .cmd through cmd.exe with quoted arguments", () => {
    const saved = host.platform;
    host.platform = "win32";
    try {
      const [file, args, verbatim] = spawnTarget(
        "C:\\Program Files\\nodejs\\npm.cmd",
        ["ci", "--prefer-offline", "a b"],
        { ComSpec: "C:\\Windows\\system32\\cmd.exe" },
      );
      expect(file).toBe("C:\\Windows\\system32\\cmd.exe");
      expect(args).toEqual(["/d", "/s", "/c", '""C:\\Program Files\\nodejs\\npm.cmd" ci --prefer-offline "a b""']);
      expect(verbatim).toBe(true);
    } finally {
      host.platform = saved;
    }
  });
});
