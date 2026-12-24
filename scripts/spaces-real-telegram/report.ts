/** The Markdown draft for `docs/research/measurements/`. */

import { existsSync, mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { answer, assumptions, journeys, openQuestions, type Question } from "./questions";
import { sanitize } from "./sanitize";
import type { State } from "./state";

const cell = (text: string) => text.replace(/[\\|]/g, "\\$&").replace(/\s*\n\s*/g, " ");

function table(questions: Question[], state: State): string[] {
  return [
    "| # | Question | Result | What was seen |",
    "|---|---|---|---|",
    ...questions.map((question) => {
      const { note, result } = answer(question, state.measures);
      return `| ${question.id} | ${cell(question.asks)} | **${result}** | ${cell(note)} |`;
    }),
  ];
}

export function renderReport(state: State, day: string): string {
  const accounts = Object.keys(state.people).length;
  const counted = new Map<string, { count: number; most: number }>();
  for (const { device, kind, name, seconds, step } of state.observations) {
    const key = [step, device, kind, name].join(" | ");
    const before = counted.get(key) ?? { count: 0, most: 0 };
    counted.set(key, { count: before.count + 1, most: Math.max(before.most, seconds ?? 0) });
  }
  const lines = [
    state.fake
      ? `# DRY RUN on the fake Telegram cloud: shared spaces pass (${day})`
      : `# Shared spaces on real Telegram: S1, S2, S4 and S10 (${day})`,
    "",
    state.fake
      ? "**This says nothing about Telegram.** It proves that the script runs. Do not add it to the repository."
      : "Draft written by `scripts/spaces-real-telegram`. Read it before committing: it must not name anybody.",
    "",
    "## Setup",
    "",
    `- ${accounts} test accounts and ${Object.keys(state.devices).length} devices on one computer, one network.`,
    `- Engine: \`bento-sidecar\` ${state.engine ?? "of an unknown version"}, driven only through its HTTP API. Its log and, for`,
    "  whether an approved account reached both channels, its own database were read too.",
    "- Volumes: a dozen small pictures and one file of 20 MB. Waits were honoured and never provoked.",
    "- Times include what Bento waits by itself between looks. They are single samples.",
    "",
    "## Journeys",
    "",
    ...table(journeys, state),
    "",
    "## Assumptions of Stage 31",
    "",
    ...table(assumptions, state),
    "",
    "## Open questions",
    "",
    ...table(openQuestions, state),
    "",
    "## Steps",
    "",
    "| Step | Result | Took | Note |",
    "|---|---|---|---|",
    ...Object.entries(state.steps).map(
      ([id, step]) => `| ${id} | ${step.result} | ${step.seconds} s | ${cell(step.note)} |`,
    ),
    "",
    "## Times",
    "",
    "| Step | What | Seconds |",
    "|---|---|---|",
    ...state.timings.map(({ seconds, step, what }) => `| ${step} | ${cell(what)} | ${seconds} |`),
    "",
    "## Waits, refusals and retries",
    "",
    ...(counted.size === 0
      ? ["None."]
      : [
          "| Step | Device | Kind | Name | Times | Longest wait |",
          "|---|---|---|---|---|---|",
          ...[...counted].map(([key, { count, most }]) => `| ${key} | ${count} | ${most ? `${most} s` : "–"} |`),
        ]),
    "",
  ];
  return sanitize(lines.join("\n"));
}

export function writeReport(state: State, dir: string): string {
  mkdirSync(dir, { recursive: true });
  const day = new Date().toISOString().slice(0, 10);
  const name = `shared-spaces-${state.fake ? "dry-run" : "real-telegram"}-${day}`;
  // A report somebody may have edited already is left alone; this test's own is written again.
  let path = join(dir, `${name}.md`);
  if (existsSync(path)) path = join(dir, `${name}-${state.runId}.md`);
  writeFileSync(path, renderReport(state, day));
  return path;
}
