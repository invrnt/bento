import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { access, chmod, mkdir, mkdtemp, readdir, readFile, rm, stat, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  appImageStaging,
  cleanupAppImage,
  cleanupPortable,
  detectLinuxInstall,
  findInPath,
  installDeb,
  type LinuxInstallProbe,
  prepareAppImage,
  preparePortable,
  swapAppImage,
  swapPortable,
  treeRemover,
} from "../src/main/linux-install";

const roots: string[] = [];
afterEach(async () => {
  await Promise.all(roots.splice(0).map((root) => rm(root, { recursive: true, force: true })));
});

function probe(
  overrides: Partial<LinuxInstallProbe> & { files?: Record<string, string>; dirs?: Record<string, string[]> },
) {
  const files = overrides.files ?? {};
  const dirs = overrides.dirs ?? {};
  return {
    execPath: "/home/jc/.local/opt/bento/bento",
    env: {},
    readText: async (file: string) => files[file] ?? null,
    listDirectory: async (directory: string) => dirs[directory] ?? [],
    writable: async (directory: string) => directory.startsWith("/home/"),
    findExecutable: async (name: string) => (["pkexec", "apt-get", "dpkg"].includes(name) ? `/usr/bin/${name}` : null),
    ...overrides,
  } satisfies LinuxInstallProbe;
}

describe("Linux install detection", () => {
  it("treats the install.sh folder as a portable install it can swap", async () => {
    await expect(detectLinuxInstall(probe({}))).resolves.toEqual({
      kind: "portable",
      installDir: "/home/jc/.local/opt/bento",
      executable: "/home/jc/.local/opt/bento/bento",
    });
  });

  it("recognizes the .deb from the dpkg file list and installs it with pkexec apt-get", async () => {
    const detected = await detectLinuxInstall(
      probe({
        execPath: "/usr/lib/bento-desktop/bento",
        files: {
          "/var/lib/dpkg/info/bento-desktop.list": "/.\n/usr/lib/bento-desktop\n/usr/lib/bento-desktop/bento\n",
        },
      }),
    );
    expect(detected).toEqual({
      kind: "deb",
      installDir: "/usr/lib/bento-desktop",
      installer: ["/usr/bin/pkexec", "/usr/bin/apt-get", "install", "-y", "--allow-downgrades", "--reinstall"],
    });
  });

  it("leaves a .deb to the person when pkexec is missing", async () => {
    const detected = await detectLinuxInstall(
      probe({
        execPath: "/usr/lib/bento-desktop/bento",
        files: { "/var/lib/dpkg/info/bento-desktop.list": "/usr/lib/bento-desktop/bento\n" },
        findExecutable: async (name) => (name === "apt-get" ? "/usr/bin/apt-get" : null),
      }),
    );
    expect(detected).toMatchObject({ kind: "managed", manager: "deb" });
  });

  it("never opens a .deb on Arch: an AUR package belongs to pacman", async () => {
    const detected = await detectLinuxInstall(
      probe({
        execPath: "/opt/bento/bento",
        dirs: { "/var/lib/pacman/local": ["bento-desktop-bin-0.4.6-1", "glibc-2.42-1"] },
        files: { "/var/lib/pacman/local/bento-desktop-bin-0.4.6-1/files": "%FILES%\nopt/bento/\nopt/bento/bento\n" },
      }),
    );
    expect(detected).toMatchObject({ kind: "managed", manager: "pacman" });
  });

  it.each([
    // Inherited from another AppImage (this executable is not inside its mount): only pointed to the release.
    [{ APPIMAGE: "/home/jc/Apps/Bento.AppImage" }, "appimage"],
    [{ FLATPAK_ID: "app.bento.Desktop" }, "flatpak"],
    [{ SNAP: "/snap/bento/1" }, "snap"],
  ])("defers to the %s runtime", async (env, manager) => {
    await expect(detectLinuxInstall(probe({ env }))).resolves.toMatchObject({ kind: "managed", manager });
  });

  describe("AppImage", () => {
    const mounted = {
      execPath: "/tmp/.mount_BentoA1b2C3/bento",
      env: { APPIMAGE: "/home/jc/Apps/Bento.AppImage", APPDIR: "/tmp/.mount_BentoA1b2C3" },
      uid: 1000,
      fileInfo: async () => ({ isFile: () => true, uid: 1000, mode: 0o100755 }),
    };

    it("replaces its own AppImage when the folder is writable", async () => {
      await expect(detectLinuxInstall(probe(mounted))).resolves.toEqual({
        kind: "appimage",
        appImage: "/home/jc/Apps/Bento.AppImage",
        installDir: "/home/jc/Apps",
      });
    });

    it.each([
      ["the folder is not writable", { env: { ...mounted.env, APPIMAGE: "/opt/Apps/Bento.AppImage" } }],
      ["this executable is not inside APPDIR", { execPath: "/tmp/.mount_Other/bento" }],
      ["APPDIR is missing", { env: { APPIMAGE: mounted.env.APPIMAGE } }],
      ["the path is relative", { env: { ...mounted.env, APPIMAGE: "Apps/Bento.AppImage" } }],
      ["the file belongs to someone else", { fileInfo: async () => ({ isFile: () => true, uid: 0, mode: 0o100755 }) }],
      [
        "the file is writable by everyone",
        { fileInfo: async () => ({ isFile: () => true, uid: 1000, mode: 0o100777 }) },
      ],
      ["it is not a regular file", { fileInfo: async () => ({ isFile: () => false, uid: 1000, mode: 0o120777 }) }],
    ])("only points to the release when %s", async (_label, overrides) => {
      await expect(detectLinuxInstall(probe({ ...mounted, ...overrides }))).resolves.toMatchObject({
        kind: "managed",
        manager: "appimage",
      });
    });

    it.skipIf(process.platform === "win32")("checks the real file and folder", async () => {
      const root = await mkdtemp(path.join(tmpdir(), "bento-appimage-"));
      roots.push(root);
      const appImage = path.join(root, "Bento.AppImage");
      await writeFile(appImage, "old", { mode: 0o755 });
      const real = { execPath: mounted.execPath, env: { ...mounted.env, APPIMAGE: appImage } };
      await expect(detectLinuxInstall(real)).resolves.toEqual({ kind: "appimage", appImage, installDir: root });
      // A link to the AppImage would be replaced by a plain file: refused.
      const link = path.join(root, "Linked.AppImage");
      await symlink(appImage, link);
      await expect(detectLinuxInstall({ ...real, env: { ...real.env, APPIMAGE: link } })).resolves.toMatchObject({
        kind: "managed",
        manager: "appimage",
      });
    });
  });

  it("does not try to replace a folder it cannot write", async () => {
    await expect(detectLinuxInstall(probe({ execPath: "/opt/bento/bento" }))).resolves.toMatchObject({
      kind: "managed",
      manager: "system",
    });
  });

  // A POSIX PATH lookup (`:`-separated, executable bits); the Linux updater is its only caller.
  it.skipIf(process.platform === "win32")("finds executables only in absolute PATH entries", async () => {
    expect(await findInPath("sh", "relative:/bin:/usr/bin")).toMatch(/\/sh$/u);
    expect(await findInPath("definitely-not-a-bento-command", "/bin")).toBeNull();
  });
});

describe.skipIf(process.platform === "win32")("portable swap", () => {
  async function portableFixture() {
    const root = await mkdtemp(path.join(tmpdir(), "bento-portable-"));
    roots.push(root);
    const installDir = path.join(root, "opt", "bento");
    await mkdir(installDir, { recursive: true });
    await writeFile(path.join(installDir, "bento"), "old", { mode: 0o755 });
    const archive = path.join(root, "Bento-linux-x64-0.2.0.zip");
    // Electron Forge's zip keeps the app in one top folder with an executable `bento`.
    execFileSync("python3", [
      "-I",
      "-c",
      [
        "import sys, zipfile",
        "z = zipfile.ZipFile(sys.argv[1], 'w')",
        "i = zipfile.ZipInfo('Bento-linux-x64/bento'); i.external_attr = 0o100755 << 16",
        "z.writestr(i, 'new')",
        "z.writestr('Bento-linux-x64/resources/app.asar', 'asar')",
        "z.close()",
      ].join("\n"),
      archive,
    ]);
    return { root, installDir, archive };
  }

  it("unpacks beside the install and swaps the folders", async () => {
    const { installDir, archive } = await portableFixture();
    const prepared = await preparePortable(archive, installDir, path.join(installDir, "bento"));
    expect(prepared).toBe(path.join(`${installDir}.update`, "Bento-linux-x64"));
    expect(await readFile(path.join(installDir, "bento"), "utf8")).toBe("old");
    await swapPortable(prepared, installDir);
    expect(await readFile(path.join(installDir, "bento"), "utf8")).toBe("new");
    expect(await readFile(path.join(installDir, "resources", "app.asar"), "utf8")).toBe("asar");
    await expect(access(`${installDir}.update`)).rejects.toThrow();
    // The old folder stays until the next launch cleans it.
    expect(await readFile(path.join(`${installDir}.old`, "bento"), "utf8")).toBe("old");
    await cleanupPortable(installDir);
    await expect(access(`${installDir}.old`)).rejects.toThrow();
  });

  it("deletes folders through original-fs inside Electron, where node:fs cannot delete app.asar", async () => {
    const rmOriginal = vi.fn(async () => undefined);
    const load = vi.fn(() => ({ promises: { rm: rmOriginal } }));
    const remove = treeRemover({ ...process.versions, electron: "43.8.13" }, load);
    await remove("/opt/bento.old");
    expect(load).toHaveBeenCalledWith("original-fs");
    expect(rmOriginal).toHaveBeenCalledWith("/opt/bento.old", { recursive: true, force: true });
  });

  it("deletes folders with node:fs outside Electron", async () => {
    const { root } = await portableFixture();
    const load = vi.fn();
    const versions = { ...process.versions };
    delete (versions as { electron?: string }).electron;
    const target = path.join(root, "opt", "bento.old", "resources");
    await mkdir(target, { recursive: true });
    await writeFile(path.join(target, "app.asar"), "asar");
    await treeRemover(versions, load)(path.join(root, "opt", "bento.old"));
    expect(load).not.toHaveBeenCalled();
    await expect(access(path.join(root, "opt", "bento.old"))).rejects.toThrow();
  });

  it("refuses an archive without an executable bento and leaves the install alone", async () => {
    const { installDir, archive } = await portableFixture();
    const run = vi.fn(async () => ({ code: 0, stderr: "" }));
    await expect(
      preparePortable(archive, installDir, path.join(installDir, "bento"), {
        run,
        findExecutable: async () => "/usr/bin/unzip",
      }),
    ).rejects.toThrow("updates_archive_layout_invalid");
    await expect(access(`${installDir}.update`)).rejects.toThrow();
    expect(await readFile(path.join(installDir, "bento"), "utf8")).toBe("old");
  });

  it("asks for unzip or bsdtar when neither is installed", async () => {
    const { installDir, archive } = await portableFixture();
    await expect(
      preparePortable(archive, installDir, path.join(installDir, "bento"), { findExecutable: async () => null }),
    ).rejects.toThrow("updates_extractor_missing");
  });
});

describe.skipIf(process.platform === "win32")("AppImage swap", () => {
  async function appImageFixture() {
    const root = await mkdtemp(path.join(tmpdir(), "bento-appimage-"));
    roots.push(root);
    const appImage = path.join(root, "Apps", "Bento.AppImage");
    await mkdir(path.dirname(appImage));
    await writeFile(appImage, "old", { mode: 0o755 });
    const download = path.join(root, "Bento-0.2.0-x86_64.AppImage");
    await writeFile(download, "new appimage", { mode: 0o600 });
    const expected = { sha256: createHash("sha256").update("new appimage").digest("hex"), size: 12 };
    return { root, appImage, download, expected };
  }

  it("stages an executable copy next to the AppImage and renames it over the old one", async () => {
    const { appImage, download, expected } = await appImageFixture();
    const prepared = await prepareAppImage(download, appImage, expected);
    expect(prepared).toBe(path.join(path.dirname(appImage), ".Bento.AppImage.update"));
    expect((await stat(prepared)).mode & 0o777).toBe(0o755);
    expect(await readFile(appImage, "utf8")).toBe("old");
    await swapAppImage(prepared, appImage);
    expect(await readFile(appImage, "utf8")).toBe("new appimage");
    expect((await stat(appImage)).mode & 0o777).toBe(0o755);
    expect(await readdir(path.dirname(appImage))).toEqual(["Bento.AppImage"]);
  });

  it("removes the copy and keeps the AppImage when the copy does not match the manifest", async () => {
    const { appImage, download, expected } = await appImageFixture();
    await expect(prepareAppImage(download, appImage, { ...expected, sha256: "0".repeat(64) })).rejects.toThrow(
      "updates_staging_invalid",
    );
    await expect(prepareAppImage(download, appImage, { ...expected, size: 13 })).rejects.toThrow(
      "updates_staging_invalid",
    );
    expect(await readdir(path.dirname(appImage))).toEqual(["Bento.AppImage"]);
    expect(await readFile(appImage, "utf8")).toBe("old");
  });

  it("replaces a stale staged copy and cleans one an interrupted update left", async () => {
    const { appImage, download, expected } = await appImageFixture();
    await writeFile(appImageStaging(appImage), "stale");
    await chmod(appImageStaging(appImage), 0o600);
    const prepared = await prepareAppImage(download, appImage, expected);
    expect(await readFile(prepared, "utf8")).toBe("new appimage");
    await cleanupAppImage(appImage);
    expect(await readdir(path.dirname(appImage))).toEqual(["Bento.AppImage"]);
    expect(await readFile(appImage, "utf8")).toBe("old");
  });
});

describe("deb install", () => {
  it("passes the verified package to the installer and maps a dismissed prompt", async () => {
    const run = vi.fn(async () => ({ code: 0, stderr: "" }));
    await installDeb(["/usr/bin/pkexec", "/usr/bin/apt-get", "install", "-y"], "/tmp/x/bento.deb", run);
    expect(run).toHaveBeenCalledWith("/usr/bin/pkexec", ["/usr/bin/apt-get", "install", "-y", "/tmp/x/bento.deb"]);
    run.mockResolvedValueOnce({ code: 126, stderr: "" });
    await expect(installDeb(["/usr/bin/pkexec", "/usr/bin/dpkg", "-i"], "/tmp/x/bento.deb", run)).rejects.toThrow(
      "updates_install_cancelled",
    );
    run.mockResolvedValueOnce({ code: 100, stderr: "E: broken" });
    await expect(installDeb(["/usr/bin/pkexec", "/usr/bin/dpkg", "-i"], "/tmp/x/bento.deb", run)).rejects.toThrow(
      "updates_package_manager_failed",
    );
  });
});
