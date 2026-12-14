import { randomBytes } from "node:crypto";
import { chmod, lstat, mkdir, readFile, rename, rm, unlink, writeFile } from "node:fs/promises";
import path from "node:path";
import { BACKUP_FOLDER_ARGUMENT } from "./deep-links";
import { desktopExecArgument } from "./login-items";

/**
 * "Back up with Bento" in the file manager's right-click menu. Every entry starts Bento with
 * `--backup-folder <folders…>`; a running Bento gets them through `second-instance` and asks before adding.
 *
 * - Windows: HKCU verbs on folders and folder backgrounds, written by the Squirrel install/update hooks.
 * - macOS: a Finder Quick Action in ~/Library/Services.
 * - Linux: Folio (Omarchy) plugin, Nautilus script and Dolphin service menu, each only when that file
 *   manager has a data folder for this user.
 */

/** Both languages' names, so switching language replaces the old entry instead of adding a second one. */
export const MENU_LABELS = { es: "Respaldar con Bento", en: "Back up with Bento" } as const;

export interface IntegrationFile {
  path: string;
  contents: string;
  mode: number;
}

export interface IntegrationPlan {
  files: IntegrationFile[];
  /** Earlier entries to delete (other language, older layouts). */
  remove: string[];
  /** Folders whose permissions must be exactly this (Folio skips plugins others can write to). */
  directories?: { path: string; mode: number }[];
}

// biome-ignore lint/suspicious/noControlCharactersInRegex: rejects control characters on purpose
const CONTROL_CHARACTERS = /[\u0000-\u001f\u007f]/u;

function checkExecutable(executable: string): void {
  if (!path.isAbsolute(executable) || CONTROL_CHARACTERS.test(executable))
    throw new TypeError("File manager executable is invalid");
}

/** POSIX shell single quoting. */
export function shellQuote(value: string): string {
  return `'${value.replace(/'/gu, `'\\''`)}'`;
}

function xmlEscape(value: string): string {
  const entities: Record<string, string> = { "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&apos;" };
  return value.replace(/[&<>"']/gu, (character) => entities[character]!);
}

// Windows ---------------------------------------------------------------------------------------

const WINDOWS_VERB = "BentoBackup";
const WINDOWS_KEYS = [
  // Right-click on a folder.
  ["HKCU", "Software", "Classes", "Directory", "shell", WINDOWS_VERB].join("\\"),
  // Right-click on the empty space inside an open folder.
  ["HKCU", "Software", "Classes", "Directory", "Background", "shell", WINDOWS_VERB].join("\\"),
];

/** `reg.exe` argument lists that add the verbs (Windows 11 shows them under "Show more options"). */
export function windowsContextMenuCommands(executable: string, label: string): string[][] {
  if (!path.win32.isAbsolute(executable) || CONTROL_CHARACTERS.test(executable) || executable.includes('"'))
    throw new TypeError("File manager executable is invalid");
  const command = `"${executable}" ${BACKUP_FOLDER_ARGUMENT} "%V"`;
  return WINDOWS_KEYS.flatMap((key) => [
    ["add", key, "/ve", "/d", label, "/f"],
    ["add", key, "/v", "Icon", "/d", `"${executable}",0`, "/f"],
    ["add", `${key}\\command`, "/ve", "/d", command, "/f"],
  ]);
}

export function windowsContextMenuRemoval(): string[][] {
  return WINDOWS_KEYS.map((key) => ["delete", key, "/f"]);
}

// macOS -----------------------------------------------------------------------------------------

/** Runs the app binary directly: `open --args` would drop the folders when Bento is already running. */
export function posixLauncherScript(executable: string): string {
  checkExecutable(executable);
  return [
    "#!/bin/sh",
    "# Written by the Bento app: hands the selected folders to Bento, which asks before backing them up.",
    `exe=${shellQuote(executable)}`,
    '[ -x "$exe" ] || exit 0',
    '[ "$#" -gt 0 ] || exit 0',
    `nohup "$exe" ${BACKUP_FOLDER_ARGUMENT} "$@" >/dev/null 2>&1 &`,
    "",
  ].join("\n");
}

export function macQuickActionPlan(home: string, executable: string, label: string): IntegrationPlan {
  checkExecutable(executable);
  const services = path.posix.join(home, "Library", "Services");
  const bundle = path.posix.join(services, `${label}.workflow`, "Contents");
  return {
    files: [
      { path: path.posix.join(bundle, "Info.plist"), contents: macInfoPlist(label), mode: 0o644 },
      { path: path.posix.join(bundle, "document.wflow"), contents: macWorkflow(executable), mode: 0o644 },
    ],
    remove: Object.values(MENU_LABELS)
      .filter((other) => other !== label)
      .map((other) => path.posix.join(services, `${other}.workflow`)),
  };
}

function macInfoPlist(label: string): string {
  return `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>NSServices</key>
	<array>
		<dict>
			<key>NSBackgroundColorName</key>
			<string>background</string>
			<key>NSIconName</key>
			<string>NSActionTemplate</string>
			<key>NSMenuItem</key>
			<dict>
				<key>default</key>
				<string>${xmlEscape(label)}</string>
			</dict>
			<key>NSMessage</key>
			<string>runWorkflowAsService</string>
			<key>NSRequiredContext</key>
			<dict>
				<key>NSApplicationIdentifier</key>
				<string>com.apple.finder</string>
			</dict>
			<key>NSSendFileTypes</key>
			<array>
				<string>public.folder</string>
			</array>
		</dict>
	</array>
</dict>
</plist>
`;
}

function macWorkflow(executable: string): string {
  // The Quick Action passes the selected folders as arguments ("inputMethod" 1) to the same launcher.
  const script = posixLauncherScript(executable).split("\n").slice(2).join("\n");
  return `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>AMApplicationBuild</key>
	<string>523</string>
	<key>AMApplicationVersion</key>
	<string>2.10</string>
	<key>AMDocumentVersion</key>
	<string>2</string>
	<key>actions</key>
	<array>
		<dict>
			<key>action</key>
			<dict>
				<key>AMAccepts</key>
				<dict>
					<key>Container</key>
					<string>List</string>
					<key>Optional</key>
					<true/>
					<key>Types</key>
					<array>
						<string>com.apple.cocoa.string</string>
					</array>
				</dict>
				<key>AMActionVersion</key>
				<string>2.0.3</string>
				<key>AMApplication</key>
				<array>
					<string>Automator</string>
				</array>
				<key>AMParameterProperties</key>
				<dict>
					<key>COMMAND_STRING</key>
					<dict/>
					<key>CheckedForUserDefaultShell</key>
					<dict/>
					<key>inputMethod</key>
					<dict/>
					<key>shell</key>
					<dict/>
					<key>source</key>
					<dict/>
				</dict>
				<key>AMProvides</key>
				<dict>
					<key>Container</key>
					<string>List</string>
					<key>Types</key>
					<array>
						<string>com.apple.cocoa.string</string>
					</array>
				</dict>
				<key>ActionBundlePath</key>
				<string>/System/Library/Automator/Run Shell Script.action</string>
				<key>ActionName</key>
				<string>Run Shell Script</string>
				<key>ActionParameters</key>
				<dict>
					<key>COMMAND_STRING</key>
					<string>${xmlEscape(script)}</string>
					<key>CheckedForUserDefaultShell</key>
					<true/>
					<key>inputMethod</key>
					<integer>1</integer>
					<key>shell</key>
					<string>/bin/sh</string>
					<key>source</key>
					<string></string>
				</dict>
				<key>BundleIdentifier</key>
				<string>com.apple.RunShellScript</string>
				<key>CFBundleVersion</key>
				<string>2.0.3</string>
				<key>CanShowSelectedItemsWhenRun</key>
				<false/>
				<key>CanShowWhenRun</key>
				<true/>
				<key>Category</key>
				<array>
					<string>AMCategoryUtilities</string>
				</array>
				<key>Class Name</key>
				<string>RunShellScriptAction</string>
				<key>InputUUID</key>
				<string>6F1E4D1A-2B67-4C8E-9C1D-3A5B7E9F0B11</string>
				<key>Keywords</key>
				<array>
					<string>Shell</string>
					<string>Script</string>
				</array>
				<key>OutputUUID</key>
				<string>8A2C6E3B-4D79-4E0F-A2B3-5C7D9E1F2A22</string>
				<key>UUID</key>
				<string>1C3E5A7B-9D2F-4B6A-8E0C-2D4F6A8B0C33</string>
				<key>UnlocalizedApplications</key>
				<array>
					<string>Automator</string>
				</array>
				<key>isViewVisible</key>
				<integer>1</integer>
			</dict>
			<key>isViewVisible</key>
			<integer>1</integer>
		</dict>
	</array>
	<key>connectors</key>
	<dict/>
	<key>workflowMetaData</key>
	<dict>
		<key>applicationBundleIDsByPath</key>
		<dict/>
		<key>applicationPaths</key>
		<array/>
		<key>inputTypeIdentifier</key>
		<string>com.apple.Automator.fileSystemObject.folder</string>
		<key>outputTypeIdentifier</key>
		<string>com.apple.Automator.nothing</string>
		<key>presentationMode</key>
		<integer>15</integer>
		<key>processesInput</key>
		<integer>0</integer>
		<key>serviceApplicationBundleID</key>
		<string>com.apple.finder</string>
		<key>serviceApplicationPath</key>
		<string>/System/Library/CoreServices/Finder.app</string>
		<key>serviceInputTypeIdentifier</key>
		<string>com.apple.Automator.fileSystemObject.folder</string>
		<key>serviceOutputTypeIdentifier</key>
		<string>com.apple.Automator.nothing</string>
		<key>serviceProcessesInput</key>
		<integer>0</integer>
		<key>systemImageName</key>
		<string>NSActionTemplate</string>
		<key>useAutomaticInputType</key>
		<integer>0</integer>
		<key>workflowTypeIdentifier</key>
		<string>com.apple.Automator.servicesMenu</string>
	</dict>
</dict>
</plist>
`;
}

// Linux -----------------------------------------------------------------------------------------

export const FOLIO_PLUGIN_ID = "bento";

/** Folio plugin (Omarchy's file manager): English label, translated by Folio from `i18n/`. */
export function folioPluginFiles(pluginDirectory: string, executable: string): IntegrationFile[] {
  checkExecutable(executable);
  const manifest = {
    folio: 1,
    actions: [
      {
        id: "backup",
        label: "Back Up with Bento",
        types: ["inode/directory"],
        command: ["./backup"],
        // The command may become Bento itself when it is not running yet.
        detach: true,
      },
    ],
  };
  return [
    {
      path: path.join(pluginDirectory, "manifest.json"),
      contents: `${JSON.stringify(manifest, null, 2)}\n`,
      mode: 0o644,
    },
    { path: path.join(pluginDirectory, "backup"), contents: posixLauncherScript(executable), mode: 0o755 },
    {
      path: path.join(pluginDirectory, "i18n", "en.json"),
      contents: `${JSON.stringify({ "Back Up with Bento": "Back Up with Bento" }, null, 2)}\n`,
      mode: 0o644,
    },
    {
      path: path.join(pluginDirectory, "i18n", "es.json"),
      contents: `${JSON.stringify({ "Back Up with Bento": "Respaldar con Bento" }, null, 2)}\n`,
      mode: 0o644,
    },
  ];
}

/** Nautilus passes the selection in `NAUTILUS_SCRIPT_SELECTED_FILE_PATHS`, one absolute path per line. */
export function nautilusScript(executable: string): string {
  checkExecutable(executable);
  return [
    "#!/bin/sh",
    "# Written by the Bento app: hands the selected folders to Bento, which asks before backing them up.",
    `exe=${shellQuote(executable)}`,
    '[ -x "$exe" ] || exit 0',
    "set -f",
    "IFS='",
    "'",
    "# shellcheck disable=SC2086",
    "set -- $NAUTILUS_SCRIPT_SELECTED_FILE_PATHS",
    '[ "$#" -gt 0 ] || set -- "$PWD"',
    `exec "$exe" ${BACKUP_FOLDER_ARGUMENT} "$@"`,
    "",
  ].join("\n");
}

export function dolphinServiceMenu(executable: string, label: string): string {
  checkExecutable(executable);
  return [
    "[Desktop Entry]",
    "Type=Service",
    "MimeType=inode/directory;",
    "Actions=bentoBackup;",
    "X-KDE-Priority=TopLevel",
    "",
    "[Desktop Action bentoBackup]",
    `Name=${label}`,
    "Icon=bento-desktop",
    `Exec=${desktopExecArgument(executable)} ${BACKUP_FOLDER_ARGUMENT} %F`,
    "",
  ].join("\n");
}

export interface LinuxPlanOptions {
  dataHome: string;
  executable: string;
  label: string;
  /** Whether that file manager has been set up for this user (its data folder exists). */
  has: { folio: boolean; nautilus: boolean; dolphin: boolean };
}

export function linuxPlan(options: LinuxPlanOptions): IntegrationPlan {
  const { dataHome, executable, label, has } = options;
  const plan: IntegrationPlan = { files: [], remove: [] };
  if (has.folio) {
    const plugin = path.join(dataHome, "folio", "plugins", FOLIO_PLUGIN_ID);
    plan.files.push(...folioPluginFiles(plugin, executable));
    plan.directories = [
      { path: plugin, mode: 0o755 },
      { path: path.join(plugin, "i18n"), mode: 0o755 },
    ];
  }
  if (has.nautilus) {
    const scripts = path.join(dataHome, "nautilus", "scripts");
    plan.files.push({ path: path.join(scripts, label), contents: nautilusScript(executable), mode: 0o755 });
    for (const other of Object.values(MENU_LABELS)) if (other !== label) plan.remove.push(path.join(scripts, other));
  }
  if (has.dolphin) {
    plan.files.push({
      path: path.join(dataHome, "kio", "servicemenus", "bento-backup.desktop"),
      contents: dolphinServiceMenu(executable, label),
      // Plasma 6 only runs service menus marked executable.
      mode: 0o755,
    });
  }
  return plan;
}

export function xdgDataHome(environment: NodeJS.ProcessEnv, home: string): string {
  const configured = environment.XDG_DATA_HOME;
  return configured && path.isAbsolute(configured) ? configured : path.join(home, ".local", "share");
}

// Writing ---------------------------------------------------------------------------------------

export interface IntegrationFileSystem {
  read(filePath: string): Promise<string | null>;
  writeAtomic(filePath: string, contents: string, mode: number): Promise<void>;
  chmod(filePath: string, mode: number): Promise<void>;
  mkdir(directory: string): Promise<void>;
  remove(target: string): Promise<void>;
  isDirectory(directory: string): Promise<boolean>;
}

/** Writes only what changed; returns how many files were written. */
export async function applyPlan(plan: IntegrationPlan, fs: IntegrationFileSystem = defaultFileSystem): Promise<number> {
  for (const target of plan.remove) await fs.remove(target);
  let written = 0;
  for (const file of plan.files) {
    await fs.mkdir(path.dirname(file.path));
    if ((await fs.read(file.path)) === file.contents) {
      // Folio skips plugin files writable by group or others, whatever made them so.
      await fs.chmod(file.path, file.mode);
      continue;
    }
    await fs.writeAtomic(file.path, file.contents, file.mode);
    written += 1;
  }
  for (const directory of plan.directories ?? []) await fs.chmod(directory.path, directory.mode);
  return written;
}

export const defaultFileSystem: IntegrationFileSystem = {
  read: async (filePath) => {
    try {
      return await readFile(filePath, "utf8");
    } catch {
      return null;
    }
  },
  writeAtomic: async (filePath, contents, mode) => {
    const temporary = `${filePath}.${randomBytes(6).toString("hex")}.tmp`;
    try {
      await writeFile(temporary, contents, { encoding: "utf8", mode, flag: "wx" });
      await chmod(temporary, mode);
      await rename(temporary, filePath);
    } catch (error) {
      await unlink(temporary).catch(() => undefined);
      throw error;
    }
  },
  chmod: (filePath, mode) => chmod(filePath, mode),
  mkdir: async (directory) => {
    await mkdir(directory, { recursive: true, mode: 0o755 });
  },
  remove: (target) => rm(target, { recursive: true, force: true }),
  isDirectory: async (directory) => {
    try {
      return (await lstat(directory)).isDirectory();
    } catch {
      return false;
    }
  },
};

export interface InstallOptions {
  platform: NodeJS.Platform;
  home: string;
  environment: NodeJS.ProcessEnv;
  /** The program the entries start (the AppImage file when Bento runs from one). */
  executable: string;
  label: string;
  fs?: IntegrationFileSystem;
  /** macOS: asks the services menu to pick up a new Quick Action. */
  refreshServices?: () => Promise<void>;
}

/** macOS and Linux (Windows registers its verbs from the Squirrel hooks). Returns how many files changed. */
export async function installFileManagerIntegration(options: InstallOptions): Promise<number> {
  const fs = options.fs ?? defaultFileSystem;
  if (options.platform === "darwin") {
    const written = await applyPlan(macQuickActionPlan(options.home, options.executable, options.label), fs);
    if (written) await options.refreshServices?.().catch(() => undefined);
    return written;
  }
  if (options.platform !== "linux") return 0;
  const dataHome = xdgDataHome(options.environment, options.home);
  const configured = options.environment.XDG_CONFIG_HOME;
  const configHome = configured && path.isAbsolute(configured) ? configured : path.join(options.home, ".config");
  const plan = linuxPlan({
    dataHome,
    executable: options.executable,
    label: options.label,
    has: {
      folio:
        (await fs.isDirectory(path.join(configHome, "folio"))) || (await fs.isDirectory(path.join(dataHome, "folio"))),
      nautilus: await fs.isDirectory(path.join(dataHome, "nautilus")),
      dolphin:
        (await fs.isDirectory(path.join(dataHome, "dolphin"))) || (await fs.isDirectory(path.join(dataHome, "kio"))),
    },
  });
  return applyPlan(plan, fs);
}
