import type { BackupSource, BackupSuggestion } from "../../../api/backup";
import type { MessageKey } from "../../../i18n/dictionary";
import { t } from "../../../i18n/dictionary";
import { formatCount, tf } from "../../onboarding/format";

/** Friendly upload speed presets, in kilobits per second (0 = no limit). */
export const speedPresets: Array<{ kbps: number; label: MessageKey }> = [
  { kbps: 0, label: "backup.speed.unlimited" },
  { kbps: 20_000, label: "backup.speed.fast" },
  { kbps: 5_000, label: "backup.speed.balanced" },
  { kbps: 1_000, label: "backup.speed.gentle" },
];

/** Suggested folders not backed up yet, recommended ones first; nothing is added until the person chooses it. */
export function quickAddSuggestions(suggestions: BackupSuggestion[], sources: BackupSource[]): BackupSuggestion[] {
  const known = new Set(sources.map((item) => item.path));
  return suggestions
    .filter((item) => !known.has(item.path))
    .sort((a, b) => Number(Boolean(b.recommended)) - Number(Boolean(a.recommended)));
}

export function formatSpeed(kbps: number): string {
  return kbps >= 1000 ? `${formatCount(Math.round(kbps / 100) / 10)} Mbit/s` : `${formatCount(kbps)} kbit/s`;
}

/** The presets, plus the saved limit when it is not one of them (set elsewhere, e.g. the CLI). */
export function speedOptions(limit: number, hasPolicy: boolean): Array<{ label: string; value: string }> {
  const options = speedPresets.map((preset) => ({ label: t(preset.label), value: String(preset.kbps) }));
  if (hasPolicy && !speedPresets.some((preset) => preset.kbps === limit)) {
    options.push({ label: tf("backup.speed.custom", { speed: formatSpeed(limit) }), value: String(limit) });
  }
  return options;
}

/** Share of files done while a folder scans or uploads, 0–100. */
export function sourceProgress(source: Pick<BackupSource, "files_done" | "files_total">): number {
  return source.files_total > 0 ? (source.files_done / source.files_total) * 100 : 0;
}
