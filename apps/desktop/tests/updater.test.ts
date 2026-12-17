import { access, mkdir, mkdtemp, readdir, readFile, rm, stat, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { LinuxInstallError } from "../src/main/linux-install";
import { compareSemver, isStrictSemver, prepareForUpdateInstall } from "../src/main/updater";
import { artifactBytes, artifactName, cleanupUpdateFixtures, manifestUrl, setup } from "./support/update-fixture";

afterEach(cleanupUpdateFixtures);

describe("controlled desktop updater", () => {
  it("marks application shutdown before stopping services so before-quit cannot abort Squirrel", async () => {
    const order: string[] = [];
    await prepareForUpdateInstall(
      () => order.push("quitting"),
      async () => {
        order.push("stop");
      },
    );
    expect(order).toEqual(["quitting", "stop"]);
  });

  it("accepts only strict stable semver and compares without downgrade ambiguity", () => {
    expect(isStrictSemver("1.2.3")).toBe(true);
    for (const invalid of ["v1.2.3", "1.2", "01.2.3", "1.2.3-beta", "1.2.3+build"])
      expect(isStrictSemver(invalid)).toBe(false);
    expect(compareSemver("10.0.0", "2.99.99")).toBe(1);
    expect(compareSemver("1.2.3", "1.2.3")).toBe(0);
  });

  it("checks metadata explicitly without downloading the package", async () => {
    const fixture = await setup();
    const state = await fixture.controller.check();
    expect(state).toMatchObject({
      status: "available",
      currentVersion: "0.1.0",
      availableVersion: "0.2.0",
      installMode: "automatic",
      installKind: "deb",
    });
    expect(fixture.fetch).toHaveBeenCalledTimes(3);
    expect(fixture.fetch.mock.calls.map((call) => call[0])).toEqual([
      expect.stringContaining("api.github.com/repos/invrnt/bento"),
      manifestUrl,
      fixture.signatureUrl,
    ]);
    expect(fixture.autoUpdater.checkForUpdates).not.toHaveBeenCalled();
  });

  it("downloads only after the command and verifies bytes before exposing the package", async () => {
    const fixture = await setup();
    await fixture.controller.check();
    const states: string[] = [];
    fixture.controller.on("state", (state) => states.push(state.status));
    const state = await fixture.controller.download();
    expect(state.status).toBe("downloaded");
    expect(state.progress).toMatchObject({
      percent: 100,
      transferredBytes: artifactBytes.length,
      totalBytes: artifactBytes.length,
    });
    expect(fixture.fetch).toHaveBeenCalledTimes(4);
    expect(await readFile(path.join(fixture.root, "0.2.0", artifactName))).toEqual(artifactBytes);
    expect(states).toContain("downloading");
    const metadata = await stat(path.join(fixture.root, "0.2.0", "download.json"));
    expect(metadata.isFile()).toBe(true);
    if (process.platform !== "win32") expect(metadata.mode & 0o777).toBe(0o600);
  });

  it("rehydrates a verified download after relaunch without any network request", async () => {
    const fixture = await setup();
    await fixture.controller.check();
    await fixture.controller.download();
    fixture.fetch.mockClear();
    const relaunched = fixture.createController();
    const initializing = relaunched.initialize();
    expect(relaunched.state.status).toBe("idle");
    await expect(initializing).resolves.toMatchObject({ status: "downloaded", availableVersion: "0.2.0" });
    expect(fixture.fetch).not.toHaveBeenCalled();
    await expect(relaunched.install()).resolves.toEqual({ action: "restarting" });
  });

  it("rejects and removes a tampered persisted package on relaunch", async () => {
    const fixture = await setup();
    await fixture.controller.check();
    await fixture.controller.download();
    await writeFile(path.join(fixture.root, "0.2.0", artifactName), "tampered");
    const relaunched = fixture.createController();
    expect(await relaunched.initialize()).toMatchObject({ status: "idle" });
    await expect(access(path.join(fixture.root, "0.2.0"))).rejects.toThrow();
  });

  it("rejects persisted metadata that attempts to escape its version directory", async () => {
    const fixture = await setup();
    await fixture.controller.check();
    await fixture.controller.download();
    const metadataPath = path.join(fixture.root, "0.2.0", "download.json");
    const metadata = JSON.parse(await readFile(metadataPath, "utf8"));
    metadata.artifact.filename = "../outside.deb";
    await writeFile(metadataPath, JSON.stringify(metadata));
    const relaunched = fixture.createController();
    expect((await relaunched.initialize()).status).toBe("idle");
    await expect(access(path.join(fixture.root, "outside.deb"))).rejects.toThrow();
  });

  it("cleans old staging and partial files without deleting the valid download", async () => {
    const fixture = await setup();
    await fixture.controller.check();
    await fixture.controller.download();
    await mkdir(path.join(fixture.root, "0.1.9"));
    await writeFile(path.join(fixture.root, "0.1.9", "old.part"), "old");
    await writeFile(path.join(fixture.root, "root.part"), "partial");
    await writeFile(path.join(fixture.root, "0.2.0", "stale.part"), "partial");
    const relaunched = fixture.createController();
    expect((await relaunched.initialize()).status).toBe("downloaded");
    await expect(access(path.join(fixture.root, "0.1.9"))).rejects.toThrow();
    await expect(access(path.join(fixture.root, "root.part"))).rejects.toThrow();
    await expect(access(path.join(fixture.root, "0.2.0", "stale.part"))).rejects.toThrow();
    expect(await readFile(path.join(fixture.root, "0.2.0", artifactName))).toEqual(artifactBytes);
  });

  it("replaces an existing Windows target safely instead of relying on rename overwrite semantics", async () => {
    const fixture = await setup({ platform: "win32", includeSquirrel: true });
    await fixture.controller.check();
    const destination = path.join(fixture.root, "0.2.0", "bento-0.2.0-full.nupkg");
    await mkdir(path.dirname(destination), { recursive: true });
    await writeFile(destination, "stale package");
    expect((await fixture.controller.download()).status).toBe("downloaded");
    expect(await readFile(destination)).toEqual(artifactBytes);
  });

  it("aborts a check whose response headers never arrive", async () => {
    const fixture = await setup({ networkTimeoutMs: 10 });
    fixture.fetch.mockImplementation(
      (_input, init) =>
        new Promise((_resolve, reject) => {
          init?.signal?.addEventListener("abort", () => reject(new DOMException("aborted", "AbortError")), {
            once: true,
          });
        }),
    );
    expect((await fixture.controller.check()).error?.code).toBe("updates_network_timeout");
  });

  it("aborts an inactive manifest response during check", async () => {
    const fixture = await setup({ inactivityTimeoutMs: 10 });
    const normalFetch = fixture.fetch.getMockImplementation()!;
    fixture.fetch.mockImplementation(async (input, init) => {
      if (String(input) === manifestUrl) {
        const stream = new ReadableStream<Uint8Array>({
          start(controller) {
            controller.enqueue(new Uint8Array([123]));
          },
        });
        return new Response(stream, { status: 200 });
      }
      return normalFetch(input, init);
    });
    expect((await fixture.controller.check()).error?.code).toBe("updates_download_inactivity_timeout");
  });

  it("aborts an inactive package stream and removes its partial file", async () => {
    const fixture = await setup({ inactivityTimeoutMs: 10 });
    const normalFetch = fixture.fetch.getMockImplementation()!;
    fixture.fetch.mockImplementation(async (input, init) => {
      if (String(input).endsWith(artifactName)) {
        const stream = new ReadableStream<Uint8Array>({
          start(controller) {
            controller.enqueue(artifactBytes.subarray(0, 1));
          },
        });
        return new Response(stream, { status: 200, headers: { "content-length": String(artifactBytes.length) } });
      }
      return normalFetch(input, init);
    });
    await fixture.controller.check();
    expect((await fixture.controller.download()).error?.code).toBe("updates_download_inactivity_timeout");
    await expect(access(path.join(fixture.root, "0.2.0", `${artifactName}.part`))).rejects.toThrow();
  });

  it("installs a verified .deb with pkexec after stopping the services, then relaunches", async () => {
    const fixture = await setup();
    await fixture.controller.check();
    await fixture.controller.download();
    const debPath = path.join(fixture.root, "0.2.0", artifactName);
    await expect(fixture.controller.install()).resolves.toEqual({ action: "restarting" });
    expect(fixture.linuxSteps.installDeb).toHaveBeenCalledWith(["/usr/bin/pkexec", "/usr/bin/apt-get"], debPath);
    expect(fixture.beforeInstall.mock.invocationCallOrder[0]).toBeLessThan(
      fixture.linuxSteps.installDeb.mock.invocationCallOrder[0]!,
    );
    expect(fixture.relaunch).toHaveBeenCalledTimes(1);
    expect(fixture.openExternal).not.toHaveBeenCalled();
  });

  it("swaps a portable install from the portable archive and relaunches", async () => {
    const fixture = await setup({
      artifactKind: "portable-archive",
      artifactName: "Bento-linux-x64-0.2.0.zip",
      linuxInstall: {
        kind: "portable",
        installDir: "/home/jc/.local/opt/bento",
        executable: "/home/jc/.local/opt/bento/bento",
      },
    });
    expect(await fixture.controller.check()).toMatchObject({ installMode: "automatic", installKind: "portable" });
    expect((await fixture.controller.download()).status).toBe("downloaded");
    await expect(fixture.controller.install()).resolves.toEqual({ action: "restarting" });
    const archive = path.join(fixture.root, "0.2.0", "Bento-linux-x64-0.2.0.zip");
    expect(fixture.linuxSteps.preparePortable).toHaveBeenCalledWith(
      archive,
      "/home/jc/.local/opt/bento",
      "/home/jc/.local/opt/bento/bento",
    );
    expect(fixture.linuxSteps.swapPortable).toHaveBeenCalledWith(
      "/home/jc/.local/opt/bento.update/x",
      "/home/jc/.local/opt/bento",
    );
    // Unpacking happens while Bento still runs; only the swap waits for the services to stop.
    expect(fixture.linuxSteps.preparePortable.mock.invocationCallOrder[0]).toBeLessThan(
      fixture.beforeInstall.mock.invocationCallOrder[0]!,
    );
    expect(fixture.relaunch).toHaveBeenCalledTimes(1);
  });

  it("restarts the services and reports the code when the person cancels the password prompt", async () => {
    const fixture = await setup();
    fixture.linuxSteps.installDeb.mockRejectedValueOnce(new LinuxInstallError("updates_install_cancelled"));
    await fixture.controller.check();
    await fixture.controller.download();
    await expect(fixture.controller.install()).rejects.toThrow("updates_install_cancelled");
    expect(fixture.recoverAfterInstallFailure).toHaveBeenCalledTimes(1);
    expect(fixture.relaunch).not.toHaveBeenCalled();
    expect(fixture.controller.state.error?.code).toBe("updates_install_cancelled");
  });

  it("points installs owned by another package manager to the release page without downloading", async () => {
    const fixture = await setup({ linuxInstall: { kind: "managed", manager: "pacman", installDir: "/opt/bento" } });
    expect(await fixture.controller.check()).toMatchObject({
      status: "available",
      installMode: "manual",
      installKind: "pacman",
    });
    expect((await fixture.controller.download()).error?.code).toBe("updates_install_manual");
    await expect(fixture.controller.install()).rejects.toThrow("updates_not_downloaded");
    await fixture.controller.check();
    await expect(fixture.controller.install()).resolves.toEqual({ action: "manual", packageManager: "pacman" });
    expect(fixture.openExternal).toHaveBeenCalledWith("https://github.com/invrnt/bento/releases/tag/v0.2.0");
    expect(fixture.linuxSteps.installDeb).not.toHaveBeenCalled();
    expect(fixture.beforeInstall).not.toHaveBeenCalled();
  });

  it("ignores manifest asset kinds it does not know yet", async () => {
    const fixture = await setup({ extraAssets: [{ kind: "flatpak-bundle", filename: "Bento-0.2.0.flatpak" }] });
    expect(await fixture.controller.check()).toMatchObject({ status: "available", availableVersion: "0.2.0" });
  });

  // The AppImage swap uses POSIX renames and modes; AppImages only ship on Linux.
  describe.skipIf(process.platform === "win32")("AppImage in place", () => {
    const appImageName = "Bento-0.2.0-x86_64.AppImage";
    const homes: string[] = [];
    afterEach(async () => {
      await Promise.all(homes.splice(0).map((home) => rm(home, { recursive: true, force: true })));
    });

    async function appImageFixture(options: Parameters<typeof setup>[0] = {}) {
      const home = await mkdtemp(path.join(tmpdir(), "bento-appimage-"));
      homes.push(home);
      const installDir = path.join(home, "Apps");
      await mkdir(installDir);
      const appImage = path.join(installDir, "Bento.AppImage");
      await writeFile(appImage, "old appimage", { mode: 0o755 });
      const fixture = await setup({
        artifactKind: "appimage",
        artifactName: appImageName,
        // The .deb stays in the manifest: the AppImage install must pick its own kind.
        extraAssets: [{ kind: "installer", filename: "bento_0.2.0_amd64.deb" }],
        linuxInstall: { kind: "appimage", appImage, installDir },
        ...options,
      });
      return { ...fixture, appImage, installDir };
    }

    it("downloads the AppImage asset, renames it over the old file and relaunches the new file", async () => {
      const fixture = await appImageFixture();
      expect(await fixture.controller.check()).toMatchObject({
        status: "available",
        installMode: "automatic",
        installKind: "appimage",
      });
      expect((await fixture.controller.download()).status).toBe("downloaded");
      expect(fixture.fetch.mock.calls.at(-1)?.[0]).toBe(
        `https://github.com/invrnt/bento/releases/download/v0.2.0/${appImageName}`,
      );
      await expect(fixture.controller.install()).resolves.toEqual({ action: "restarting" });
      // Same path as before (desktop entries and autostart keep working), new bytes, executable.
      expect(await readFile(fixture.appImage)).toEqual(artifactBytes);
      expect((await stat(fixture.appImage)).mode & 0o777).toBe(0o755);
      expect(await readdir(fixture.installDir)).toEqual(["Bento.AppImage"]);
      expect(fixture.relaunch).toHaveBeenCalledWith({ execPath: fixture.appImage });
      expect(fixture.beforeInstall).toHaveBeenCalledTimes(1);
      expect(fixture.openExternal).not.toHaveBeenCalled();
      await expect(access(path.join(fixture.root, "0.2.0"))).rejects.toThrow();
    });

    it("keeps the old AppImage and removes the staged copy when the swap fails", async () => {
      const fixture = await appImageFixture({
        linuxStepOverrides: { swapAppImage: vi.fn(async () => Promise.reject(new Error("EXDEV"))) },
      });
      await fixture.controller.check();
      await fixture.controller.download();
      await expect(fixture.controller.install()).rejects.toThrow("updates_install_failed");
      expect(await readFile(fixture.appImage, "utf8")).toBe("old appimage");
      expect(await readdir(fixture.installDir)).toEqual(["Bento.AppImage"]);
      expect(fixture.recoverAfterInstallFailure).toHaveBeenCalledTimes(1);
      expect(fixture.relaunch).not.toHaveBeenCalled();
      expect(fixture.controller.state.error?.code).toBe("updates_install_failed");
    });

    it("leaves the running AppImage alone when the copy cannot be staged", async () => {
      const fixture = await appImageFixture({
        linuxStepOverrides: {
          prepareAppImage: vi.fn(async () => Promise.reject(new LinuxInstallError("updates_staging_invalid"))),
        },
      });
      await fixture.controller.check();
      await fixture.controller.download();
      await expect(fixture.controller.install()).rejects.toThrow("updates_staging_invalid");
      expect(await readFile(fixture.appImage, "utf8")).toBe("old appimage");
      expect(fixture.beforeInstall).not.toHaveBeenCalled();
      expect(fixture.relaunch).not.toHaveBeenCalled();
    });

    it("points to the release page when the release ships no AppImage", async () => {
      const fixture = await appImageFixture({ artifactKind: "installer", artifactName: undefined, extraAssets: [] });
      expect(await fixture.controller.check()).toMatchObject({
        status: "available",
        availableVersion: "0.2.0",
        installMode: "manual",
        installKind: "appimage",
      });
      expect((await fixture.controller.download()).error?.code).toBe("updates_install_manual");
      await fixture.controller.check();
      await expect(fixture.controller.install()).resolves.toEqual({ action: "manual", packageManager: "appimage" });
      expect(fixture.openExternal).toHaveBeenCalledWith("https://github.com/invrnt/bento/releases/tag/v0.2.0");
      expect(await readFile(fixture.appImage, "utf8")).toBe("old appimage");
    });

    it("rejects an AppImage asset whose file name does not match its kind", async () => {
      const fixture = await appImageFixture({ artifactName: "Bento-0.2.0-x86_64.zip" });
      expect((await fixture.controller.check()).error?.code).toBe("updates_manifest_invalid");
    });
  });

  it("revalidates persisted bytes immediately before install", async () => {
    const fixture = await setup();
    await fixture.controller.check();
    await fixture.controller.download();
    await writeFile(path.join(fixture.root, "0.2.0", artifactName), "changed after verification");
    await expect(fixture.controller.install()).rejects.toThrow("updates_staging_invalid");
    expect(fixture.linuxSteps.installDeb).not.toHaveBeenCalled();
  });

  it("reports current or older releases as unavailable and never stages them", async () => {
    const fixture = await setup({ version: "0.1.0", currentVersion: "0.2.0" });
    expect(await fixture.controller.check()).toMatchObject({ status: "not-available", currentVersion: "0.2.0" });
    expect(fixture.autoUpdater.checkForUpdates).not.toHaveBeenCalled();
  });

  it.each([
    ["foreign repository URL", { artifactUrl: "https://github.com/attacker/bento/releases/download/v0.2.0/pkg.deb" }],
    ["missing GitHub digest", { omitArtifactDigest: true }],
    ["manifest checksum mismatch", { corruptManifestDigest: true }],
    ["package checksum mismatch", { corruptArtifactDigest: true }],
    ["path traversal filename", { artifactName: "../bento.deb" }],
  ])("fails closed for %s and exposes only a bounded error code", async (_label, options) => {
    const fixture = await setup(options);
    const checked = await fixture.controller.check();
    if (checked.status === "available") await fixture.controller.download();
    expect(fixture.controller.state.status).toBe("error");
    expect(fixture.controller.state.error?.code).toMatch(/^updates_[a-z_]+$/u);
    expect(JSON.stringify(fixture.controller.state)).not.toContain("attacker");
  });

  it("accepts Forge filenames with internal spaces while preserving basename validation", async () => {
    const name = "Bento-0.2.0 Setup.exe";
    const fixture = await setup({ platform: "win32", installerName: name, includeSquirrel: true });
    const state = await fixture.controller.check();
    // The installer name is accepted; the selected update payload remains the verified nupkg.
    expect(state.status).toBe("available");
  });

  it("does not call Electron autoUpdater on unsupported or development builds", async () => {
    const development = await setup({ isPackaged: false });
    expect((await development.controller.check()).error?.code).toBe("updates_development_build");
    expect(development.autoUpdater.checkForUpdates).not.toHaveBeenCalled();
  });

  it("stages a verified Windows package only during install, then preserves the updater quit path", async () => {
    const fixture = await setup({ platform: "win32", includeSquirrel: true });
    await fixture.controller.check();
    expect(fixture.autoUpdater.setFeedURL).not.toHaveBeenCalled();
    await fixture.controller.download();
    fixture.autoUpdater.checkForUpdates.mockImplementation(() =>
      queueMicrotask(() => fixture.autoUpdater.emit("update-downloaded")),
    );
    await expect(fixture.controller.install()).resolves.toEqual({ action: "restarting" });
    expect(fixture.autoUpdater.setFeedURL).toHaveBeenCalledWith(
      expect.objectContaining({ url: expect.stringMatching(/^http:\/\/127\.0\.0\.1:\d+\/[a-f0-9]+$/u) }),
    );
    expect(fixture.beforeInstall).toHaveBeenCalledTimes(1);
    expect(fixture.autoUpdater.quitAndInstall).toHaveBeenCalledTimes(1);
    expect(fixture.beforeInstall.mock.invocationCallOrder[0]).toBeLessThan(
      fixture.autoUpdater.quitAndInstall.mock.invocationCallOrder[0]!,
    );
  });

  it("recovers runtime services if quitAndInstall throws after they were stopped", async () => {
    const fixture = await setup({ platform: "win32", includeSquirrel: true });
    await fixture.controller.check();
    await fixture.controller.download();
    fixture.autoUpdater.checkForUpdates.mockImplementation(() =>
      queueMicrotask(() => fixture.autoUpdater.emit("update-downloaded")),
    );
    fixture.autoUpdater.quitAndInstall.mockImplementation(() => {
      throw new Error("sensitive native failure");
    });
    await expect(fixture.controller.install()).rejects.toThrow("updates_auto_updater_failed");
    expect(fixture.recoverAfterInstallFailure).toHaveBeenCalledTimes(1);
    expect(fixture.controller.state).toMatchObject({ status: "error", error: { code: "updates_auto_updater_failed" } });
    expect(JSON.stringify(fixture.controller.state)).not.toContain("sensitive native failure");
  });

  it("recovers and clears quitting state when stopping services rejects", async () => {
    const fixture = await setup({ platform: "win32", includeSquirrel: true });
    await fixture.controller.check();
    await fixture.controller.download();
    fixture.autoUpdater.checkForUpdates.mockImplementation(() =>
      queueMicrotask(() => fixture.autoUpdater.emit("update-downloaded")),
    );
    fixture.beforeInstall.mockRejectedValueOnce(new Error("stop failed"));
    await expect(fixture.controller.install()).rejects.toThrow("updates_auto_updater_failed");
    expect(fixture.recoverAfterInstallFailure).toHaveBeenCalledTimes(1);
    expect(fixture.autoUpdater.quitAndInstall).not.toHaveBeenCalled();
  });

  it("uses a bounded watchdog to recover when quitAndInstall returns without exiting", async () => {
    const fixture = await setup({ platform: "win32", includeSquirrel: true });
    await fixture.controller.check();
    await fixture.controller.download();
    fixture.autoUpdater.checkForUpdates.mockImplementation(() =>
      queueMicrotask(() => fixture.autoUpdater.emit("update-downloaded")),
    );
    await fixture.controller.install();
    expect(fixture.scheduleInstallWatchdog).toHaveBeenCalledWith(expect.any(Function), 30_000);
    fixture.watchdogs[0]!();
    await vi.waitFor(() =>
      expect(fixture.controller.state).toMatchObject({
        status: "error",
        error: { code: "updates_install_did_not_exit" },
      }),
    );
    expect(fixture.recoverAfterInstallFailure).toHaveBeenCalledTimes(1);
  });

  it("cancels the watchdog path when autoUpdater signals before-quit-for-update", async () => {
    const fixture = await setup({ platform: "win32", includeSquirrel: true });
    await fixture.controller.check();
    await fixture.controller.download();
    fixture.autoUpdater.checkForUpdates.mockImplementation(() =>
      queueMicrotask(() => fixture.autoUpdater.emit("update-downloaded")),
    );
    fixture.autoUpdater.quitAndInstall.mockImplementation(() => {
      fixture.autoUpdater.emit("before-quit-for-update");
    });
    await fixture.controller.install();
    expect(fixture.scheduleInstallWatchdog).not.toHaveBeenCalled();
    expect(fixture.recoverAfterInstallFailure).not.toHaveBeenCalled();
  });
});
