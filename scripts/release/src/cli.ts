/** Command line of the local release tool. Runbook: docs/dev/releasing.md. */

import { resolve } from "node:path";
import * as build from "./build.ts";
import * as changelog from "./changelog.ts";
import { ChangelogError, ReleaseError, SigningError, StepError, VersionError } from "./errors.ts";
import * as inventory from "./inventory.ts";
import * as models from "./models.ts";
import * as publish from "./publish.ts";
import * as remote from "./remote.ts";
import { say } from "./runner.ts";
import * as signing from "./signing.ts";
import * as stage from "./stage.ts";
import { localToday, resolvePath, writeText } from "./util.ts";
import * as versioning from "./versioning.ts";

export const ROOT = resolve(import.meta.dir, "..", "..", "..");

// ------------------------------------------------------------------------------------------------ parser

type Value = string | boolean | string[] | undefined;

interface OptionSpec {
  flag: string;
  dest: string;
  kind: "value" | "bool" | "append";
  help: string;
  choices?: string[];
  default?: Value;
}

interface PositionalSpec {
  dest: string;
  nargs: "1" | "?" | "+";
  choices?: string[];
  default?: string;
  help?: string;
}

interface CommandSpec {
  name: string;
  help: string;
  positionals: PositionalSpec[];
  options: OptionSpec[];
}

export interface Args {
  command: string;
  [dest: string]: Value;
}

class UsageError extends Error {}
class HelpRequested extends Error {}

const value = (flag: string, dest: string, help: string, extra: Partial<OptionSpec> = {}): OptionSpec => ({
  flag,
  dest,
  kind: "value",
  help,
  ...extra,
});
const bool = (flag: string, dest: string, help: string): OptionSpec => ({
  flag,
  dest,
  kind: "bool",
  help,
  default: false,
});
const versionOpt = value("--version", "version", "defaults to the VERSION file");
const outOpt = value("--out", "out", "defaults to dist/release/<version>");
const signingKeyHelp = "SSH key that signs SHA256SUMS (or BENTO_RELEASE_SIGNING_KEY); a .pub uses ssh-agent";
const channelOpt = value("--channel", "channel", "product, android or all", {
  choices: ["product", "android", "all"],
  default: "all",
});

export const COMMANDS: CommandSpec[] = [
  {
    name: "version",
    help: "show, check or bump the product version",
    positionals: [
      { dest: "action", nargs: "1", choices: ["show", "check", "bump"] },
      { dest: "kind", nargs: "?", default: "patch", help: "major, minor, patch or X.Y.Z (bump)" },
    ],
    options: [bool("--no-changelog", "noChangelog", "bump without cutting the CHANGELOG section")],
  },
  {
    name: "changelog",
    help: "check CHANGELOG.md, print release notes, or cut [Unreleased]",
    positionals: [{ dest: "action", nargs: "1", choices: ["check", "notes", "cut"] }],
    options: [
      value("--date", "date", "release date for cut (YYYY-MM-DD, default today)"),
      bool("--allow-unreleased", "allowUnreleased", "notes: fall back to [Unreleased]"),
      versionOpt,
    ],
  },
  {
    name: "build",
    help: "build everything this machine can (dry run unless --release)",
    positionals: [],
    options: [
      versionOpt,
      outOpt,
      bool("--release", "release", "strict release build: signed tags at HEAD, clean tree, CI evidence, all keys"),
      value("--only", "only", `comma-separated components (${build.COMPONENTS.join(", ")})`),
      value("--skip", "skip", "comma-separated components to leave out"),
      value("--signing-key", "signingKey", signingKeyHelp),
      bool("--keep-work", "keepWork", "keep the work/ scratch directory"),
      bool(
        "--skip-ci-evidence",
        "skipCiEvidence",
        "release: do not require a recorded local-CI PASS (noted in the report)",
      ),
      bool(
        "--for-import",
        "forImport",
        "release build on a Windows/macOS/arm64 machine, imported on the Linux release machine",
      ),
    ],
  },
  {
    name: "import",
    help: "add the dist/release/<version> folder built on another machine",
    positionals: [{ dest: "sources", nargs: "+" }],
    options: [
      versionOpt,
      outOpt,
      value("--signing-key", "signingKey", signingKeyHelp),
      bool("--replace", "replace", "overwrite files that already exist with different content"),
    ],
  },
  {
    name: "stage-ci",
    help: "verify and merge per-runner CI artifact folders into a draft release staging layout",
    positionals: [{ dest: "sources", nargs: "+" }],
    options: [
      versionOpt,
      outOpt,
      value("--allow-missing", "allowMissing", "comma-separated product target ids knowingly omitted"),
    ],
  },
  {
    name: "sign",
    help: "rewrite and sign SHA256SUMS (and unsigned update manifests)",
    positionals: [],
    options: [versionOpt, outOpt, value("--signing-key", "signingKey", signingKeyHelp)],
  },
  {
    name: "verify",
    help: "verify SHA256SUMS.sig and every checksum in a folder of downloaded assets",
    positionals: [{ dest: "directory", nargs: "1" }],
    options: [value("--allowed-signers", "allowedSigners", `defaults to ${build.ALLOWED_SIGNERS}`)],
  },
  {
    name: "tag",
    help: "create the signed tags vX.Y.Z / android-vX.Y.Z at HEAD (local only)",
    positionals: [],
    options: [versionOpt, channelOpt],
  },
  {
    name: "publish",
    help: "push the signed tags and create the GitHub releases (explicit, never automatic)",
    positionals: [],
    options: [
      versionOpt,
      outOpt,
      channelOpt,
      value("--allow-missing", "allowMissing", "comma-separated target ids knowingly left out of this release"),
      value("--remote", "remote", "git remote (default origin)", { default: "origin" }),
      bool("--yes", "yes", "skip the typed confirmation"),
    ],
  },
  {
    name: "publish-remote",
    help: "thin-signer release: verify cloud-built draft digests, sign locally, and publish",
    positionals: [],
    options: [
      versionOpt,
      outOpt,
      value("--run-id", "runId", "release-build.yml workflow run id (defaults to latest successful run for HEAD)"),
      channelOpt,
      value("--signing-key", "signingKey", signingKeyHelp),
      value("--allow-missing", "allowMissing", "comma-separated target ids knowingly left out of this release"),
      bool("--skip-ci-evidence", "skipCiEvidence", "do not require local or Actions CI PASS for HEAD"),
      value("--remote", "remote", "git remote (default origin)", { default: "origin" }),
      bool("--yes", "yes", "skip the typed confirmation"),
    ],
  },
  {
    name: "models",
    help: "smart search model mirror (D3): plan, stage or publish the GitHub release copies",
    positionals: [{ dest: "action", nargs: "1", choices: ["plan", "stage", "publish"] }],
    options: [
      value("--manifest", "manifest", `defaults to ${models.MANIFEST}`),
      value("--source", "source", "stage: folder with the model files downloaded from the pinned Hugging Face URLs"),
      value("--licenses", "licenses", `stage: license texts (defaults to ${models.LICENSES})`),
      value("--out", "out", `defaults to ${models.STAGE}`),
      value("--signing-key", "signingKey", "stage: SSH key that signs SHA256SUMS (or BENTO_RELEASE_SIGNING_KEY)"),
      { flag: "--tag", dest: "tag", kind: "append", help: "publish: only this mirror tag (repeatable)" },
      bool("--yes", "yes", "publish: skip the typed confirmation"),
    ],
  },
];

function usage(command?: CommandSpec): string {
  if (!command) return `usage: bento-release [-h] {${COMMANDS.map((c) => c.name).join(",")}} ...`;
  const options = command.options.map((o) =>
    o.kind === "bool" ? `[${o.flag}]` : `[${o.flag} ${o.dest.toUpperCase()}]`,
  );
  const positionals = command.positionals.map((p) => {
    const name = p.choices ? `{${p.choices.join(",")}}` : p.dest;
    return p.nargs === "?" ? `[${name}]` : p.nargs === "+" ? `${name} [${name} ...]` : name;
  });
  return `usage: bento-release ${command.name} [-h] ${[...options, ...positionals].join(" ")}`;
}

export function helpText(command?: CommandSpec): string {
  if (!command) {
    const width = Math.max(...COMMANDS.map((c) => c.name.length));
    return [
      usage(),
      "",
      "Local release tool for Bento (docs/dev/releasing.md). Default: a dry-run build.",
      "",
      "commands:",
      ...COMMANDS.map((c) => `  ${c.name.padEnd(width)}  ${c.help}`),
      "",
    ].join("\n");
  }
  const lines = [usage(command), "", command.help, ""];
  if (command.positionals.length) {
    lines.push("positional arguments:");
    for (const p of command.positionals) {
      const name = p.choices ? `{${p.choices.join(",")}}` : p.dest;
      lines.push(`  ${name}${p.help ? `  ${p.help}` : ""}`);
    }
    lines.push("");
  }
  lines.push("options:", "  -h, --help  show this help message and exit");
  for (const o of command.options) {
    const name = o.kind === "bool" ? o.flag : `${o.flag} ${o.dest.toUpperCase()}`;
    const choices = o.choices ? ` (${o.choices.join(", ")}; default ${o.default})` : "";
    lines.push(`  ${name}  ${o.help}${choices}`);
  }
  return `${lines.join("\n")}\n`;
}

/** argparse-compatible parsing of `argv` (after the documented aliases are applied). */
export function parseArgs(argv: string[]): Args {
  const [name, ...rest] = argv;
  if (name === "-h" || name === "--help") throw new HelpRequested(helpText());
  const command = COMMANDS.find((c) => c.name === name);
  if (!command) {
    throw new UsageError(
      `${usage()}\nbento-release: error: argument command: invalid choice: '${name}' (choose from ${COMMANDS.map((c) => `'${c.name}'`).join(", ")})`,
    );
  }
  const fail = (message: string): never => {
    throw new UsageError(`${usage(command)}\nbento-release ${command.name}: error: ${message}`);
  };
  const args: Args = { command: command.name };
  for (const option of command.options)
    args[option.dest] = option.default ?? (option.kind === "append" ? undefined : undefined);
  const positionals: string[] = [];
  for (let index = 0; index < rest.length; index++) {
    const token = rest[index] as string;
    if (token === "-h" || token === "--help") throw new HelpRequested(helpText(command));
    if (token === "--") {
      positionals.push(...rest.slice(index + 1));
      break;
    }
    if (token.startsWith("--")) {
      const [flag, inline] = token.includes("=")
        ? [token.slice(0, token.indexOf("=")), token.slice(token.indexOf("=") + 1)]
        : [token, undefined];
      const option = command.options.find((o) => o.flag === flag);
      if (!option) fail(`unrecognized arguments: ${token}`);
      const spec = option as OptionSpec;
      if (spec.kind === "bool") {
        if (inline !== undefined) fail(`argument ${spec.flag}: ignored explicit argument '${inline}'`);
        args[spec.dest] = true;
        continue;
      }
      let given = inline;
      if (given === undefined) {
        const next = rest[index + 1];
        if (next === undefined || (next.startsWith("-") && next !== "-"))
          fail(`argument ${spec.flag}: expected one argument`);
        given = next as string;
        index++;
      }
      if (spec.choices && !spec.choices.includes(given)) {
        fail(
          `argument ${spec.flag}: invalid choice: '${given}' (choose from ${spec.choices.map((c) => `'${c}'`).join(", ")})`,
        );
      }
      if (spec.kind === "append") args[spec.dest] = [...((args[spec.dest] as string[] | undefined) ?? []), given];
      else args[spec.dest] = given;
      continue;
    }
    if (token.startsWith("-") && token !== "-") fail(`unrecognized arguments: ${token}`);
    positionals.push(token);
  }
  let cursor = 0;
  for (const p of command.positionals) {
    if (p.nargs === "+") {
      if (cursor >= positionals.length) fail(`the following arguments are required: ${p.dest}`);
      args[p.dest] = positionals.slice(cursor);
      cursor = positionals.length;
      continue;
    }
    const given = positionals[cursor];
    if (given === undefined) {
      if (p.nargs === "?") {
        args[p.dest] = p.default;
        continue;
      }
      fail(`the following arguments are required: ${p.dest}`);
    }
    if (p.choices && !p.choices.includes(given as string)) {
      fail(`argument ${p.dest}: invalid choice: '${given}' (choose from ${p.choices.map((c) => `'${c}'`).join(", ")})`);
    }
    args[p.dest] = given;
    cursor++;
  }
  if (cursor < positionals.length) fail(`unrecognized arguments: ${positionals.slice(cursor).join(" ")}`);
  return args;
}

// ------------------------------------------------------------------------------------------------ commands

const str = (args: Args, dest: string): string | undefined => {
  const v = args[dest];
  return typeof v === "string" && v !== "" ? v : undefined;
};

function versionOf(root: string, args: Args): string {
  return str(args, "version") ?? versioning.readVersion(root);
}

function outOf(root: string, args: Args, version: string): string {
  const out = str(args, "out");
  return out ? resolvePath(out) : resolve(root, "dist", "release", version);
}

function commaSet(text: string | undefined): Set<string> {
  return new Set((text ?? "").split(",").filter(Boolean));
}

export function components(args: Args): string[] {
  const only = str(args, "only");
  const chosen = only ? only.split(",") : build.defaultComponents();
  const skipped = commaSet(str(args, "skip"));
  const known = new Set<string>(build.COMPONENTS);
  const unknown = [...new Set([...chosen, ...skipped])].filter((c) => !known.has(c)).sort();
  if (unknown.length) {
    throw new ReleaseError(`unknown component(s): ${unknown.join(", ")} (choose from ${build.COMPONENTS.join(", ")})`);
  }
  return build.COMPONENTS.filter((c) => chosen.includes(c) && !skipped.has(c));
}

function channels(value: string): string[] {
  return value === "product"
    ? [inventory.PRODUCT]
    : value === "android"
      ? [inventory.ANDROID]
      : [inventory.PRODUCT, inventory.ANDROID];
}

function allowMissingTargets(args: Args): Set<string> {
  const allow = commaSet(str(args, "allowMissing"));
  const ids = new Set(inventory.TARGETS.map((t) => t.id));
  const unknown = [...allow].filter((id) => !ids.has(id)).sort();
  if (unknown.length) throw new ReleaseError(`unknown target(s) for --allow-missing: ${unknown.join(", ")}`);
  return allow;
}

function cmdVersion(root: string, args: Args): number {
  const action = args.action as string;
  if (action === "show") {
    console.log(versioning.readVersion(root));
    return 0;
  }
  if (action === "check") {
    const problems = versioning.check(root);
    for (const problem of problems) console.error(`version mismatch: ${problem}`);
    if (!problems.length) console.log(`every manifest is at ${versioning.readVersion(root)}`);
    return problems.length ? 1 : 0;
  }
  const current = versioning.readVersion(root);
  const target = versioning.bumped(current, args.kind as string);
  const today = localToday();
  // The changelog is cut in memory first, so an empty [Unreleased] stops the bump before any file changes.
  const cut = args.noChangelog ? null : changelog.cut(changelog.read(root), target, today);
  const written = versioning.setVersion(root, target);
  console.log(`${current} -> ${target}: ${written.join(", ")}`);
  if (cut !== null) {
    writeText(resolve(root, "CHANGELOG.md"), cut);
    console.log(`CHANGELOG.md: [Unreleased] -> [${target}] - ${today}`);
  }
  return 0;
}

function cmdChangelog(root: string, args: Args): number {
  const text = changelog.read(root);
  if (args.action === "check") {
    const problems = changelog.validate(text);
    for (const problem of problems) console.error(`CHANGELOG.md: ${problem}`);
    return problems.length ? 1 : 0;
  }
  const version = versionOf(root, args);
  if (args.action === "notes") {
    const [body, fromUnreleased] = changelog.releaseNotes(text, version, Boolean(args.allowUnreleased));
    if (fromUnreleased) say(`no [${version}] section yet; printing [Unreleased]`);
    process.stdout.write(body);
    return 0;
  }
  const date = str(args, "date") ?? localToday();
  if (!/^\d{4}-\d{2}-\d{2}$/.test(date) || Number.isNaN(Date.parse(date))) {
    throw new ChangelogError(`Invalid isoformat string: '${date}'`);
  }
  writeText(resolve(root, "CHANGELOG.md"), changelog.cut(text, version, date));
  console.log(`CHANGELOG.md: [Unreleased] -> [${version}] - ${date}`);
  return 0;
}

function cmdBuild(root: string, args: Args): number {
  const version = versionOf(root, args);
  const options: build.Options = {
    root,
    version,
    out: outOf(root, args, version),
    release: Boolean(args.release),
    components: components(args),
    signingKey: publish.defaultSigningKey(str(args, "signingKey")),
    keepWork: Boolean(args.keepWork),
    skipCiEvidence: Boolean(args.skipCiEvidence),
    forImport: Boolean(args.forImport),
  };
  say(`${options.release ? "RELEASE" : "dry run"} ${version}: ${options.components?.join(", ")} -> ${options.out}`);
  return new build.Build(options).run();
}

function cmdImport(root: string, args: Args): number {
  const version = versionOf(root, args);
  publish.importArtifacts(
    root,
    outOf(root, args, version),
    version,
    (args.sources as string[]).map(resolvePath),
    publish.defaultSigningKey(str(args, "signingKey")),
    Boolean(args.replace),
  );
  return 0;
}

function cmdStageCi(root: string, args: Args): number {
  const version = versionOf(root, args);
  const out = str(args, "out");
  stage.stageCi(
    root,
    out ? resolvePath(out) : resolve(root, "dist", "release", version, "staged"),
    version,
    (args.sources as string[]).map(resolvePath),
    commaSet(str(args, "allowMissing")),
  );
  return 0;
}

function cmdSign(root: string, args: Args): number {
  const version = versionOf(root, args);
  const out = outOf(root, args, version);
  const report = build.loadReport(resolve(out, "report.json"));
  const key = publish.defaultSigningKey(str(args, "signingKey"));
  if (key === null) throw new ReleaseError("pass --signing-key or set BENTO_RELEASE_SIGNING_KEY");
  build.finalize(root, out, version, report, key, report.mode === "release");
  return 0;
}

function cmdVerify(root: string, args: Args): number {
  const directory = resolvePath(args.directory as string);
  const given = str(args, "allowedSigners");
  const allowed = given ? resolvePath(given) : resolve(root, build.ALLOWED_SIGNERS);
  console.log(signing.verify(directory, allowed));
  const problems = signing.checkSums(directory);
  for (const problem of problems) console.error(`checksum: ${problem}`);
  if (!problems.length) console.log(`every file in ${directory} matches SHA256SUMS`);
  return problems.length ? 1 : 0;
}

function cmdTag(root: string, args: Args): number {
  for (const tag of publish.createTags(root, versionOf(root, args), channels(args.channel as string))) {
    console.log(`created signed tag ${tag} (not pushed)`);
  }
  return 0;
}

function cmdPublish(root: string, args: Args): number {
  const version = versionOf(root, args);
  publish.publish(root, outOf(root, args, version), version, channels(args.channel as string), {
    allowMissing: allowMissingTargets(args),
    assumeYes: Boolean(args.yes),
    remote: args.remote as string,
  });
  return 0;
}

function cmdPublishRemote(root: string, args: Args): number {
  const version = versionOf(root, args);
  const allowMissing = allowMissingTargets(args);
  remote.publishRemote(root, outOf(root, args, version), version, channels(args.channel as string), {
    runId: str(args, "runId") ?? null,
    signingKey: publish.defaultSigningKey(str(args, "signingKey")),
    allowMissing,
    skipCiEvidence: Boolean(args.skipCiEvidence),
    assumeYes: Boolean(args.yes),
    remote: args.remote as string,
  });
  return 0;
}

function cmdModels(root: string, args: Args): number {
  const manifestArg = str(args, "manifest");
  const manifest = manifestArg ? resolvePath(manifestArg) : null;
  const outArg = str(args, "out");
  const out = outArg ? resolvePath(outArg) : resolve(root, models.STAGE);
  if (args.action === "plan") {
    const [grouped, problems] = models.plan(root, manifest);
    for (const [tag, items] of grouped) {
      console.log(
        `${tag}: ${items.map((item) => `${item.name} (${item.sizeBytes} bytes, sha256 ${item.sha256.slice(0, 12)}…)`).join(", ")}`,
      );
    }
    if (!grouped.size) console.log("the manifest lists no GitHub Releases mirror URL");
    for (const problem of problems) console.error(`mirror: ${problem}`);
    return problems.length ? 1 : 0;
  }
  if (args.action === "stage") {
    const source = str(args, "source");
    if (!source) throw new ReleaseError("models stage needs --source (the folder with the downloaded model files)");
    const licenses = str(args, "licenses");
    models.stage(root, resolvePath(source), out, {
      manifestPath: manifest,
      licenses: licenses ? resolvePath(licenses) : null,
      key: publish.defaultSigningKey(str(args, "signingKey")),
    });
    return 0;
  }
  models.publish(root, out, (args.tag as string[] | undefined) ?? null, {
    manifestPath: manifest,
    assumeYes: Boolean(args.yes),
  });
  return 0;
}

const HANDLERS: Record<string, (root: string, args: Args) => number> = {
  version: cmdVersion,
  changelog: cmdChangelog,
  build: cmdBuild,
  import: cmdImport,
  "stage-ci": cmdStageCi,
  sign: cmdSign,
  verify: cmdVerify,
  tag: cmdTag,
  publish: cmdPublish,
  "publish-remote": cmdPublishRemote,
  models: cmdModels,
};

/** Normalizes argv: `--publish` is the documented alias of `publish`; no command (or only options) means `build`. */
export function normalize(argv: string[]): string[] {
  const args = [...argv];
  if (args[0] === "--publish") args[0] = "publish";
  if (!args.length || (args[0]?.startsWith("-") && args[0] !== "-h" && args[0] !== "--help")) args.unshift("build");
  return args;
}

export function main(argv: string[] = process.argv.slice(2), root = ROOT): number {
  let args: Args;
  try {
    args = parseArgs(normalize(argv));
  } catch (error) {
    if (error instanceof HelpRequested) {
      process.stdout.write(error.message);
      return 0;
    }
    if (error instanceof UsageError) {
      console.error(error.message);
      return 2;
    }
    throw error;
  }
  try {
    return (HANDLERS[args.command] as (root: string, args: Args) => number)(root, args);
  } catch (error) {
    if (
      error instanceof ReleaseError ||
      error instanceof VersionError ||
      error instanceof ChangelogError ||
      error instanceof SigningError
    ) {
      console.error(`bento-release: ${error.message}`);
      return 2;
    }
    if (error instanceof StepError) {
      console.error(`bento-release: ${error.step}: ${error.message}${error.log ? ` (log ${error.log})` : ""}`);
      return 1;
    }
    throw error;
  }
}
