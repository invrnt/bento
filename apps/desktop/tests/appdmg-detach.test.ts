import { readFile } from "node:fs/promises";
import { createRequire } from "node:module";
import path from "node:path";
import { describe, expect, it } from "vitest";

type Callback = (error: (Error & { code?: number }) | null, value?: string) => void;
type Hdiutil = { attach(path: string, cb: Callback): void; detach(path: string, cb: Callback): void };
type Run = (command: string, args: string[], cb: Callback) => void;

const desktopRoot = path.resolve(import.meta.dirname, "..");
const { createHdiutil, wholeDisk } = createRequire(import.meta.url)("../scripts/appdmg-detach.cjs") as {
  createHdiutil(options: {
    attach: Hdiutil["attach"];
    detach: Hdiutil["detach"];
    run: Run;
    exists(path: string): boolean;
    wait(fn: () => void, ms: number): void;
  }): Hdiutil;
  wholeDisk(plist: string | undefined): string | null;
};

const plist = "<dict>\n\t<key>ParentWholeDisk</key>\n\t<string>disk4</string>\n</dict>";

function failure(code: number, message: string): Error & { code: number } {
  return Object.assign(new Error(message), { code });
}

function harness(results: Array<(Error & { code?: number }) | null>, attached: () => boolean = () => true) {
  const calls: string[] = [];
  const waits: number[] = [];
  const legacy: string[] = [];
  const hdiutil = createHdiutil({
    attach: (_image, cb) => cb(null, "/Volumes/Bento"),
    detach: (mountPath, cb) => {
      legacy.push(mountPath);
      cb(null);
    },
    run: (command, args, cb) => {
      calls.push([command, ...args].join(" "));
      if (command === "diskutil") return cb(null, plist);
      cb(results.shift() ?? null);
    },
    exists: attached,
    wait: (fn, ms) => {
      waits.push(ms);
      fn();
    },
  });
  return { hdiutil, calls, waits, legacy };
}

function settle(hdiutil: Hdiutil): Promise<Error | null> {
  return new Promise((resolve) =>
    hdiutil.attach("/tmp/image.dmg", (error, mountPath) => {
      if (error || !mountPath) return resolve(error);
      hdiutil.detach(mountPath, (detachError) => resolve(detachError));
    }),
  );
}

describe("appdmg detach (#146)", () => {
  it("reads the whole disk of a mounted volume", () => {
    expect(wholeDisk(plist)).toBe("/dev/disk4");
    expect(wholeDisk("<dict></dict>")).toBeNull();
    expect(wholeDisk(undefined)).toBeNull();
  });

  it("detaches the image by device node, not by mount point", async () => {
    const { hdiutil, calls, legacy } = harness([null]);
    await expect(settle(hdiutil)).resolves.toBeNull();
    expect(calls).toEqual(["diskutil info -plist /Volumes/Bento", "hdiutil detach /dev/disk4"]);
    expect(legacy).toEqual([]);
  });

  it("keeps retrying a busy eject after the volume is unmounted", async () => {
    const busy = failure(16, 'hdiutil: couldn\'t eject "disk4" - Resource busy');
    const { hdiutil, calls, waits } = harness([busy, busy, null]);
    await expect(settle(hdiutil)).resolves.toBeNull();
    expect(calls.filter((call) => call === "hdiutil detach /dev/disk4")).toHaveLength(3);
    expect(waits).toEqual([1000, 2000]);
  });

  it("treats a failure as success once the device is gone", async () => {
    let attached = true;
    const { hdiutil } = harness([failure(16, "Resource busy"), failure(1, "No such file or directory")], () => {
      const now = attached;
      attached = false;
      return now;
    });
    await expect(settle(hdiutil)).resolves.toBeNull();
  });

  it("reports other failures and gives up after appdmg's retry budget", async () => {
    const other = failure(1, "hdiutil: detach failed - something else");
    await expect(settle(harness([other]).hdiutil)).resolves.toBe(other);
    const busy = failure(16, "Resource busy");
    const { hdiutil, waits } = harness(Array(9).fill(busy));
    await expect(settle(hdiutil)).resolves.toBe(busy);
    expect(waits).toEqual([1000, 2000, 4000, 8000, 16000, 32000, 64000, 128000]);
  });

  it("falls back to appdmg's detach when the device is unknown", async () => {
    const legacy: string[] = [];
    const hdiutil = createHdiutil({
      attach: (_image, cb) => cb(null, "/Volumes/Bento"),
      detach: (mountPath, cb) => {
        legacy.push(mountPath);
        cb(null);
      },
      run: (_command, _args, cb) => cb(failure(1, "diskutil failed")),
      exists: () => true,
      wait: (fn) => fn(),
    });
    await expect(settle(hdiutil)).resolves.toBeNull();
    expect(legacy).toEqual(["/Volumes/Bento"]);
  });

  it("is installed by the Forge config on macOS only", async () => {
    const forgeSource = await readFile(path.join(desktopRoot, "forge.config.cjs"), "utf8");
    expect(forgeSource).toContain(
      'if (process.platform === "darwin") require("./scripts/appdmg-detach.cjs").patchAppdmgHdiutil();',
    );
  });
});
