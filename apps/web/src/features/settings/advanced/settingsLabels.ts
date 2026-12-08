import type { ApplyMode, FieldIssue, SettingDefinition } from "../../../api/settings";
import type { MessageKey } from "../../../i18n/dictionary";
import { hasMessage, t } from "../../../i18n/dictionary";

// Smart search settings carry their copy in the feature's `smartSearch.custom.*` keys.
function smartSearchKey(field: SettingDefinition, part: "label" | "help") {
  const key = `smartSearch.custom.${field.key === "jina_model_path" ? "custom_model_path" : field.key}.${part}`;
  return hasMessage(key) ? key : null;
}
export function fieldLabel(field: SettingDefinition) {
  const own = smartSearchKey(field, "label");
  if (own) return t(own);
  return hasMessage(field.label_key) ? t(field.label_key) : field.key.replaceAll("_", " ");
}
export function fieldHelp(field: SettingDefinition) {
  const own = smartSearchKey(field, "help");
  if (own) return t(own);
  return hasMessage(field.help_key) ? t(field.help_key) : t("settings.field.defaultHelp");
}
export function sourceLabel(source: string) {
  const key = `settings.source.${source}`;
  return hasMessage(key) ? t(key) : t("common.unknown");
}
export function applyLabel(mode: ApplyMode) {
  return t(`settings.applyMode.${mode}` as MessageKey);
}
export function restartDescription(mode: ApplyMode) {
  return mode === "live" ? t("settings.validation.live") : t("settings.validation.restart");
}
export function issueMessage(issue: FieldIssue) {
  const key = `settings.error.${issue.code}`;
  return hasMessage(key) ? t(key) : t("settings.error.generic");
}
export function progressLabel(phase: string) {
  const key = `settings.progress.${phase}`;
  return hasMessage(key) ? t(key) : t("settings.progress.working");
}
export function choiceLabel(field: string, choice: string) {
  const own = field === "embeddings_provider" ? `smartSearch.provider.${choice}` : null;
  if (own && hasMessage(own)) return t(own);
  const key = `settings.choice.${field}.${choice}`;
  return hasMessage(key) ? t(key) : choice;
}
export function groupLabel(group: string) {
  const key = `advanced.group.${group}`;
  return hasMessage(key) ? t(key) : group;
}
export function groupHelp(group: string) {
  const key = `advanced.group.${group}.help`;
  return hasMessage(key) ? t(key) : t("settings.field.defaultHelp");
}
