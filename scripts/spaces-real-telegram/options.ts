/** The command line, and what is refused before anything starts. */

import { existsSync, lstatSync, readdirSync, readFileSync, realpathSync, statSync } from "node:fs";
import { homedir } from "node:os";
import { basename, dirname, join, resolve, sep } from "node:path";
import { parseArgs } from "node:util";
import type { PersonId } from "./state";

export class Refused extends Error {}

export const commands = ["signin", "run", "status", "cleanup"] as const;
export type Command = (typeof commands)[number];

export interface Options {
  command: Command;
  root: string;
  fake: boolean;
  confirmed: boolean;
  beto: boolean;
  passwordFiles: Partial<Record<PersonId, string>>;
  telegramEnv: string | null;
  reportDir: string | null;
}

export const usage = `usage: bun scripts/spaces-real-telegram/run.ts <signin|run|status|cleanup> --root <dir> [options]

  --yes-these-are-test-accounts   needed by signin and run, unless --fake
  --beto                          signin: a third account takes part
  --password-file <person>=<file> signin: two-step verification password of ana, carlos or beto
  --telegram-env <file>           BENTO_TELEGRAM_API_ID and BENTO_TELEGRAM_API_HASH (or export both)
  --report-dir <dir>              run: where the report goes (default: <root>/report)
  --fake                          the same steps on the fake Telegram cloud`;

export function parseOptions(argv: string[]): Options {
  let parsed: ReturnType<typeof parse>;
  try {
    parsed = parse(argv);
  } catch {
    // The message of the parser repeats what was typed.
    throw new Refused(usage);
  }
  const { positionals, values } = parsed;
  const command = commands.find((known) => known === positionals[0]);
  if (!command || positionals.length !== 1 || !values.root) throw new Refused(usage);
  const passwordFiles: Options["passwordFiles"] = {};
  for (const entry of values["password-file"] ?? []) {
    const match = /^(ana|carlos|beto)=(.+)$/.exec(entry);
    if (!match)
      throw new Refused("--password-file takes <ana|carlos|beto>=<path of a file>, never the password itself");
    passwordFiles[match[1] as PersonId] = resolve(match[2] as string);
  }
  return {
    beto: values.beto ?? false,
    command,
    confirmed: values["yes-these-are-test-accounts"] ?? false,
    fake: values.fake ?? false,
    passwordFiles,
    reportDir: values["report-dir"] ? resolve(values["report-dir"]) : null,
    root: resolve(values.root),
    telegramEnv: values["telegram-env"] ? resolve(values["telegram-env"]) : null,
  };
}

function parse(argv: string[]) {
  return parseArgs({
    allowPositionals: true,
    args: argv,
    options: {
      beto: { type: "boolean" },
      fake: { type: "boolean" },
      "password-file": { multiple: true, type: "string" },
      "report-dir": { type: "string" },
      root: { type: "string" },
      "telegram-env": { type: "string" },
      "yes-these-are-test-accounts": { type: "boolean" },
    },
  });
}

type Environ = Record<string, string | undefined>;

/** Where Bento keeps a person's data: the desktop app and the CLI (`bento-cli/src/profiles.rs`). */
export function usualBentoDirs(environ: Environ = process.env, home = homedir()): string[] {
  const dirs = [
    join(environ.XDG_CONFIG_HOME || join(home, ".config"), "Bento"),
    join(environ.XDG_DATA_HOME || join(home, ".local", "share"), "bento-cli"),
    join(home, ".config", "Bento"),
    join(home, ".local", "share", "bento-cli"),
    join(home, "Library", "Application Support", "Bento"),
    join(home, "Library", "Application Support", "Bento CLI"),
    join(environ.APPDATA || join(home, "AppData", "Roaming"), "Bento"),
    join(environ.LOCALAPPDATA || join(home, "AppData", "Local"), "Bento CLI"),
  ];
  for (const name of ["BENTO_HOME", "BENTO_DESKTOP_USER_DATA", "DATA_DIR"]) {
    const value = environ[name]?.trim();
    if (value) dirs.push(resolve(value.replace(/^~(?=\/|$)/, home)));
  }
  return [...new Set(dirs)];
}

/** `path` without symbolic links, also when its end does not exist yet. */
export function realPath(path: string): string {
  const missing: string[] = [];
  let existing = resolve(path);
  while (!existsSync(existing) && dirname(existing) !== existing) {
    missing.unshift(basename(existing));
    existing = dirname(existing);
  }
  return join(realpathSync(existing), ...missing);
}

const within = (path: string, dir: string) => path === dir || path.startsWith(dir.endsWith(sep) ? dir : dir + sep);

export const stateFile = "spaces-real-telegram.json";

/** Refuses a root that is, holds or is inside somebody's Bento, or that has files of somebody else. */
export function checkRoot(root: string, environ: Environ = process.env, home = homedir()): void {
  const real = realPath(root);
  if (dirname(real) === real || real === realPath(home)) {
    throw new Refused("--root has to be a directory only for this test");
  }
  for (const usual of usualBentoDirs(environ, home).map(realPath)) {
    if (within(real, usual) || within(usual, real)) {
      throw new Refused(
        "--root is in the place where Bento keeps your own data (or holds it): choose another directory",
      );
    }
  }
  for (let dir = real; dirname(dir) !== dir; dir = dirname(dir)) {
    const holdsBento = ["bootstrap.json", join("db", "bento.sqlite3"), "bento-data"].some((name) =>
      existsSync(join(dir, name)),
    );
    if (holdsBento) throw new Refused("--root is inside the data of an existing Bento: choose another directory");
  }
  if (!existsSync(real)) return;
  if (!statSync(real).isDirectory()) throw new Refused("--root is not a directory");
  if (!existsSync(join(real, stateFile)) && readdirSync(real).length > 0) {
    throw new Refused("--root has other files in it: choose a new or empty directory");
  }
}

/** A file only its owner can read. */
export function readPrivateFile(path: string, what: string): string {
  if (!existsSync(path) || !lstatSync(path).isFile()) throw new Refused(`The file of ${what} is not there`);
  if (process.platform !== "win32" && (statSync(path).mode & 0o077) !== 0) {
    throw new Refused(`Other people of this computer can read the file of ${what}: run chmod 600 on it`);
  }
  return readFileSync(path, "utf8");
}

export function readPassword(path: string): string {
  const password = readPrivateFile(path, "the password").replace(/\r?\n$/, "");
  if (!password.trim()) throw new Refused("The file of the password is empty");
  return password;
}

/** The Telegram application Bento signs in as, from `file` or the environment. */
export function telegramApplication(file: string | null, environ: Environ = process.env): Record<string, string> {
  const values: Environ = file ? {} : environ;
  if (file) {
    for (const line of readPrivateFile(file, "the Telegram application").split("\n")) {
      const match = /^\s*(?:export\s+)?(BENTO_TELEGRAM_API_(?:ID|HASH))\s*=\s*["']?([^"'\s]*)["']?\s*$/.exec(line);
      if (match) values[match[1] as string] = match[2];
    }
  }
  const id = values.BENTO_TELEGRAM_API_ID?.trim() ?? "";
  const hash = values.BENTO_TELEGRAM_API_HASH?.trim() ?? "";
  if (!/^[1-9]\d{0,9}$/.test(id) || !/^[0-9a-f]{32}$/i.test(hash)) {
    throw new Refused(
      "This engine needs the Telegram application of Bento to talk to Telegram, and a build of GitHub Actions has " +
        "none. Export BENTO_TELEGRAM_API_ID and BENTO_TELEGRAM_API_HASH, or give a file (chmod 600) with both as " +
        "--telegram-env. See docs/dev/telegram-credentials.md.",
    );
  }
  return { BENTO_TELEGRAM_API_HASH: hash, BENTO_TELEGRAM_API_ID: id };
}
