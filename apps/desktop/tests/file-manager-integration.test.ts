import { execFileSync } from "node:child_process";
import { mkdir, mkdtemp, readFile, rm, stat, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  applyPlan,
  dolphinServiceMenu,
  folioPluginFiles,
  installFileManagerIntegration,
  macQuickActionPlan,
  nautilusScript,
  posixLauncherScript,
  shellQuote,
  windowsContextMenuCommands,
} from "../src/main/file-manager-integration";

const roots: string[] = [];

async function temporary(): Promise<string> {
  const root = await mkdtemp(path.join(os.tmpdir(), "bento-file-manager-"));
  roots.push(root);
  return root;
}

afterEach(async () => {
  await Promise.all(roots.splice(0).map((root) => rm(root, { recursive: true, force: true })));
});

const posix = process.platform !== "win32";

/** A fake Bento that records the arguments it was started with. */
async function recordingExecutable(root: string): Promise<{ executable: string; output: string }> {
  const executable = path.join(root, "bin dir", "ben'to");
  const output = path.join(root, "args.txt");
  await mkdir(path.dirname(executable), { recursive: true });
  await writeFile(executable, `#!/bin/sh\nprintf '%s\\n' "$@" > ${shellQuote(output)}\n`, { mode: 0o755 });
  return { executable, output };
}

describe("launcher scripts", () => {
  it.runIf(posix)("hands every selected folder to Bento after --backup-folder, spaces and quotes intact", async () => {
    const root = await temporary();
    const { executable, output } = await recordingExecutable(root);
    const script = path.join(root, "launch");
    await writeFile(script, posixLauncherScript(executable), { mode: 0o755 });
    execFileSync(script, ["/home/ana/Mis fotos", "/home/ana/it's"]);
    await vi.waitFor(async () =>
      expect(await readFile(output, "utf8")).toBe("--backup-folder\n/home/ana/Mis fotos\n/home/ana/it's\n"),
    );
  });

  it.runIf(posix)("reads Nautilus's newline-separated selection", async () => {
    const root = await temporary();
    const { executable, output } = await recordingExecutable(root);
    const script = path.join(root, "Respaldar con Bento");
    await writeFile(script, nautilusScript(executable), { mode: 0o755 });
    execFileSync(script, [], {
      env: { ...process.env, NAUTILUS_SCRIPT_SELECTED_FILE_PATHS: "/home/ana/Mis fotos\n/home/ana/*\n" },
    });
    expect(await readFile(output, "utf8")).toBe("--backup-folder\n/home/ana/Mis fotos\n/home/ana/*\n");
  });

  it.runIf(posix)("does nothing once Bento is gone", async () => {
    const root = await temporary();
    const script = path.join(root, "launch");
    await writeFile(script, posixLauncherScript(path.join(root, "missing")), { mode: 0o755 });
    expect(() => execFileSync(script, ["/home/ana"])).not.toThrow();
  });

  it("refuses relative or control-character executables", () => {
    expect(() => posixLauncherScript("bento")).toThrow();
    expect(() => nautilusScript("/opt/bento\nrm -rf ~")).toThrow();
    expect(() => windowsContextMenuCommands('C:\\Bento\\"x.exe', "Respaldar con Bento")).toThrow();
  });
});

describe("file manager entries", () => {
  it("describes a Folio action for folders, translated by Folio", () => {
    const files = folioPluginFiles("/home/ana/.local/share/folio/plugins/bento", "/usr/bin/bento");
    const manifest = JSON.parse(files.find((file) => file.path.endsWith("manifest.json"))!.contents);
    expect(manifest).toEqual({
      folio: 1,
      actions: [
        {
          id: "backup",
          label: "Back Up with Bento",
          types: ["inode/directory"],
          command: ["./backup"],
          detach: true,
        },
      ],
    });
    const spanish = JSON.parse(files.find((file) => file.path.endsWith(path.join("i18n", "es.json")))!.contents);
    expect(spanish).toEqual({ "Back Up with Bento": "Respaldar con Bento" });
    expect(files.find((file) => file.path.endsWith("backup"))!.mode).toBe(0o755);
  });

  it("quotes the Dolphin Exec line and passes every selected folder", () => {
    expect(dolphinServiceMenu("/opt/My Bento/bento", "Back up with Bento")).toContain(
      'Exec="/opt/My Bento/bento" --backup-folder %F',
    );
  });

  it("writes a Finder Quick Action and removes the other language's", () => {
    const plan = macQuickActionPlan("/Users/ana", "/Applications/Bento.app/Contents/MacOS/bento", "Back up with Bento");
    expect(plan.files.map((file) => file.path)).toEqual([
      "/Users/ana/Library/Services/Back up with Bento.workflow/Contents/Info.plist",
      "/Users/ana/Library/Services/Back up with Bento.workflow/Contents/document.wflow",
    ]);
    expect(plan.files[0]!.contents).toContain("<string>public.folder</string>");
    expect(plan.files[1]!.contents).toContain(
      "nohup &quot;$exe&quot; --backup-folder &quot;$@&quot; &gt;/dev/null 2&gt;&amp;1 &amp;",
    );
    expect(plan.remove).toEqual(["/Users/ana/Library/Services/Respaldar con Bento.workflow"]);
  });
});

describe("installing on Linux", () => {
  it.runIf(posix)("adds entries only for file managers this person uses, owner-writable only", async () => {
    const home = await temporary();
    const dataHome = path.join(home, ".local", "share");
    await mkdir(path.join(home, ".config", "folio"), { recursive: true });
    await mkdir(path.join(dataHome, "nautilus", "scripts"), { recursive: true });
    await writeFile(path.join(dataHome, "nautilus", "scripts", "Back up with Bento"), "old");
    const options = {
      platform: "linux" as const,
      home,
      environment: {},
      executable: "/usr/lib/bento/bento",
      label: "Respaldar con Bento",
    };
    await expect(installFileManagerIntegration(options)).resolves.toBe(5);
    const plugin = path.join(dataHome, "folio", "plugins", "bento");
    expect((await stat(plugin)).mode & 0o777).toBe(0o755);
    expect((await stat(path.join(plugin, "backup"))).mode & 0o777).toBe(0o755);
    expect((await stat(path.join(plugin, "manifest.json"))).mode & 0o777).toBe(0o644);
    expect(await readFile(path.join(dataHome, "nautilus", "scripts", "Respaldar con Bento"), "utf8")).toContain(
      "--backup-folder",
    );
    await expect(stat(path.join(dataHome, "nautilus", "scripts", "Back up with Bento"))).rejects.toThrow();
    await expect(stat(path.join(dataHome, "kio"))).rejects.toThrow();
    // Unchanged files are not rewritten.
    await expect(installFileManagerIntegration(options)).resolves.toBe(0);
  });

  it("applies nothing on Windows (Squirrel registers Explorer's verbs)", async () => {
    const fs = {
      read: vi.fn(),
      writeAtomic: vi.fn(),
      chmod: vi.fn(),
      mkdir: vi.fn(),
      remove: vi.fn(),
      isDirectory: vi.fn(),
    };
    await expect(
      installFileManagerIntegration({
        platform: "win32",
        home: "C:\\Users\\Ana",
        environment: {},
        executable: "C:\\bento.exe",
        label: "x",
        fs,
      }),
    ).resolves.toBe(0);
    await applyPlan({ files: [], remove: [] }, fs);
    expect(fs.writeAtomic).not.toHaveBeenCalled();
  });
});
