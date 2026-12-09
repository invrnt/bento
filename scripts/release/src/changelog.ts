/**
 * CHANGELOG.md in the Keep a Changelog 1.1.0 format: section lookup, release notes and cutting a release.
 *
 * A release section is `## [X.Y.Z] - YYYY-MM-DD`; unreleased work lives under `## [Unreleased]`. Link
 * references at the bottom (`[x.y.z]: https://…`) are kept in sync when a release is cut.
 */

import { join } from "node:path";
import { ChangelogError } from "./errors.ts";
import {
  isFile,
  lstripChars,
  matchEnd,
  matchesFrom,
  readText,
  rstripChars,
  searchFrom,
  splitLines,
  stripChars,
} from "./util.ts";

export const REPOSITORY_URL = "https://github.com/invrnt/bento";
const HEADING = /^## \[(?<name>[^\]]+)\](?: - (?<date>\d{4}-\d{2}-\d{2}))?[ \t]*$/gm;
const LINK_REFERENCE = /^\[(?<name>[^\]]+)\]: \S+[ \t]*$/gm;
export const CATEGORIES = ["Added", "Changed", "Deprecated", "Removed", "Fixed", "Security"] as const;

export interface Section {
  name: string;
  date: string | null;
  body: string;
}

function headingName(match: RegExpExecArray): string {
  return match.groups?.name as string;
}

export function sections(text: string): Section[] {
  const headings = matchesFrom(HEADING, text);
  const last = headings.at(-1);
  const references = last ? searchFrom(LINK_REFERENCE, text, matchEnd(last)) : null;
  return headings.map((heading, index) => {
    const next = headings[index + 1];
    const end = next ? next.index : references ? references.index : text.length;
    return {
      name: headingName(heading),
      date: heading.groups?.date ?? null,
      body: stripChars(text.slice(matchEnd(heading), end), "\n"),
    };
  });
}

export function find(text: string, name: string): Section | null {
  return sections(text).find((section) => section.name.toLowerCase() === name.toLowerCase()) ?? null;
}

function hasEntries(body: string): boolean {
  return splitLines(body).some((line) => {
    const trimmed = line.trimStart();
    return trimmed.startsWith("- ") || trimmed.startsWith("* ");
  });
}

export function validate(text: string): string[] {
  const problems: string[] = [];
  const found = sections(text);
  if (!found.length || found[0]?.name !== "Unreleased") problems.push("the first section must be ## [Unreleased]");
  const names = found.map((section) => section.name);
  if (new Set(names).size !== names.length) problems.push("duplicate section headings");
  for (const section of found) {
    if (section.name !== "Unreleased" && section.date === null) {
      problems.push(`## [${section.name}] has no release date (\`## [${section.name}] - YYYY-MM-DD\`)`);
    }
    for (const line of splitLines(section.body)) {
      const category = line.slice(4).trim();
      if (line.startsWith("### ") && !(CATEGORIES as readonly string[]).includes(category)) {
        problems.push(`## [${section.name}]: unknown category '${category}' (use ${CATEGORIES.join(", ")})`);
      }
    }
  }
  return problems;
}

/** [markdown body of the version's section, whether it came from [Unreleased]] */
export function releaseNotes(text: string, version: string, allowUnreleased = false): [string, boolean] {
  let section = find(text, version);
  let fromUnreleased = false;
  if (section === null && allowUnreleased) {
    section = find(text, "Unreleased");
    fromUnreleased = true;
  }
  if (section === null) {
    throw new ChangelogError(
      `CHANGELOG.md has no ## [${version}] section (cut it with \`bento-release changelog cut\`)`,
    );
  }
  if (!hasEntries(section.body)) throw new ChangelogError(`CHANGELOG.md section [${section.name}] has no entries`);
  return [`${section.body.trim()}\n`, fromUnreleased];
}

/** Moves the [Unreleased] entries into a new `## [version] - date` section and updates link references. */
export function cut(text: string, version: string, date: string): string {
  if (find(text, version) !== null) throw new ChangelogError(`CHANGELOG.md already has a [${version}] section`);
  const unreleased = find(text, "Unreleased");
  if (unreleased === null) throw new ChangelogError("CHANGELOG.md has no [Unreleased] section");
  if (!hasEntries(unreleased.body)) throw new ChangelogError("[Unreleased] has no entries to release");
  const headings = matchesFrom(HEADING, text);
  const index = headings.findIndex((match) => headingName(match) === "Unreleased");
  const heading = headings[index] as RegExpExecArray;
  const firstReference = searchFrom(LINK_REFERENCE, text, matchEnd(headings.at(-1) as RegExpExecArray));
  const next = headings[index + 1];
  const boundary = next ? next.index : firstReference ? firstReference.index : text.length;
  const previous = next ? headingName(next) : null;
  const rest = lstripChars(text.slice(boundary), "\n");
  const released = `## [${version}] - ${date}\n\n${stripChars(unreleased.body, "\n")}\n`;
  const updated = `${text.slice(0, matchEnd(heading))}\n\n${released}${rest ? `\n${rest}` : ""}`;

  let kept: string[] = [];
  let body = updated;
  const tail = searchFrom(LINK_REFERENCE, updated, matchEnd(matchesFrom(HEADING, updated).at(-1) as RegExpExecArray));
  if (tail) {
    body = updated.slice(0, tail.index);
    kept = matchesFrom(LINK_REFERENCE, updated, tail.index)
      .filter((match) => !["unreleased", version].includes(headingName(match).toLowerCase()))
      .map((match) => match[0]);
  }
  const compare = previous
    ? `${REPOSITORY_URL}/compare/v${previous}...v${version}`
    : `${REPOSITORY_URL}/releases/tag/v${version}`;
  const links = [`[unreleased]: ${REPOSITORY_URL}/compare/v${version}...HEAD`, `[${version}]: ${compare}`, ...kept];
  return `${rstripChars(body, "\n")}\n\n${links.join("\n")}\n`;
}

export function read(root: string): string {
  const path = join(root, "CHANGELOG.md");
  if (!isFile(path)) throw new ChangelogError("CHANGELOG.md is missing at the repository root");
  return readText(path);
}
