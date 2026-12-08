import type { ApplyMode, SettingDefinition } from "../../../api/settings";

const groupOrder = ["storage", "backup", "performance", "ai", "telegram", "general", "advanced"];

// Secrets cannot be set from settings any more (sessions and keys live in the backend key store);
// the Bot API fields are leftovers until the backend registry drops them.
const legacyKeys = new Set([
  "telegram_bot_api_url",
  "telegram_min_interval_seconds",
  "telegram_max_attempts",
  "telegram_retry_base_delay_seconds",
  "encryption_mode",
  "bento_encryption_key_id",
]);

// Smart search › "Modelo propio": the settings for a person's own GGUF model, shown together
// inside the `ai` group (`jina_model_path` is the pre-migration name of `custom_model_path`).
const customModelKeys = [
  "custom_model_path",
  "jina_model_path",
  "custom_mmproj_path",
  "custom_query_prefix",
  "custom_document_prefix",
  "custom_pooling",
];
// GGUF files picked with the file dialog instead of a folder.
const modelFileKeys = new Set(["custom_model_path", "jina_model_path", "custom_mmproj_path"]);
// Executables: typed, never picked with the GGUF dialog or the folder dialog.
const typedPathKeys = new Set(["llama_server_path"]);

export function isEditableHere(field: SettingDefinition): boolean {
  return !field.secret && !legacyKeys.has(field.key);
}

export function isCustomModelField(field: SettingDefinition): boolean {
  return customModelKeys.includes(field.key);
}

export function orderCustomModelFields(fields: SettingDefinition[]): SettingDefinition[] {
  return [...fields].sort((left, right) => customModelKeys.indexOf(left.key) - customModelKeys.indexOf(right.key));
}

/** Path fields picked with the GGUF file dialog rather than a folder dialog. */
export function picksModelFile(key: string): boolean {
  return modelFileKeys.has(key);
}

/** Path fields that only accept a typed value (no picker). */
export function isTypedPath(key: string): boolean {
  return typedPathKeys.has(key);
}

export function groupRank(group: string): number {
  const index = groupOrder.indexOf(group);
  return index < 0 ? groupOrder.length : index;
}

export type SettingsGroup = { fields: SettingDefinition[]; name: string };

/**
 * Fields matching `query` (label, help, key or env alias, case-insensitive), grouped and in group order.
 * `describe` returns the searchable label and help of a field.
 */
export function groupSettingsFields(
  fields: SettingDefinition[],
  query: string,
  describe: (field: SettingDefinition) => string,
): SettingsGroup[] {
  const normalized = query.trim().toLocaleLowerCase();
  const matching = fields.filter((field) => {
    if (!normalized) return true;
    return `${describe(field)} ${field.key} ${field.env_aliases.join(" ")}`.toLocaleLowerCase().includes(normalized);
  });
  const names = [...new Set(matching.map((field) => field.group))].sort(
    (left, right) => groupRank(left) - groupRank(right),
  );
  return names.map((name) => ({ fields: matching.filter((field) => field.group === name), name }));
}

// Only the activation flow in Búsqueda inteligente turns `managed` on;
// the form shows it only while it is the saved value.
export function visibleChoices(field: SettingDefinition, saved: unknown): string[] {
  return field.key === "embeddings_provider"
    ? field.constraints.choices.filter((choice) => choice !== "managed" || saved === "managed")
    : field.constraints.choices;
}

export function applyModeRank(mode: ApplyMode): number {
  return { live: 0, restart_worker: 1, restart_services: 2, restart_app: 3 }[mode];
}

/** Draft values compared by their JSON form, the same way the controller decides it is dirty. */
export function sameValue(left: unknown, right: unknown): boolean {
  return JSON.stringify(left) === JSON.stringify(right);
}

/** Keys whose draft differs from the saved value. */
export function changedSettingKeys(
  draft: Record<string, unknown>,
  saved: Record<string, { value?: unknown } | undefined> | undefined,
): Set<string> {
  return new Set(
    Object.entries(draft)
      .filter(([key, value]) => !sameValue(value, saved?.[key]?.value))
      .map(([key]) => key),
  );
}

/** The heaviest apply mode among the changed fields (`live` when none needs more). */
export function predictedApplyMode(fields: SettingDefinition[], changed: ReadonlySet<string>): ApplyMode {
  return (
    fields
      .filter((field) => changed.has(field.key))
      .map((field) => field.apply_mode)
      .sort((left, right) => applyModeRank(right) - applyModeRank(left))[0] ?? "live"
  );
}
