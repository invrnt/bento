import { describe, expect, it } from "vitest";

import type { SettingDefinition } from "../../api/settings";
import {
  changedSettingKeys,
  groupSettingsFields,
  isCustomModelField,
  isEditableHere,
  isTypedPath,
  orderCustomModelFields,
  picksModelFile,
  predictedApplyMode,
  visibleChoices,
} from "../../features/settings/advanced/settingsFields";
import { sectionCloudNeeds } from "../../features/settings/useSettingsCloud";

const field = (overrides: Partial<SettingDefinition>): SettingDefinition => ({
  apply_mode: "live",
  availability: "both",
  constraints: { choices: [], maximum: null, minimum: null },
  default: null,
  editable: true,
  env_aliases: [],
  group: "general",
  help_key: "",
  key: "some_key",
  label_key: "",
  locked: false,
  probe: null,
  secret: false,
  source: "default",
  type: "string",
  ...overrides,
});

describe("settingsFields", () => {
  it("hides secrets and legacy Bot API fields", () => {
    expect(isEditableHere(field({ key: "data_dir" }))).toBe(true);
    expect(isEditableHere(field({ key: "api_hash", secret: true }))).toBe(false);
    expect(isEditableHere(field({ key: "telegram_bot_api_url" }))).toBe(false);
  });

  it("groups matching fields in the fixed group order", () => {
    const fields = [
      field({ group: "advanced", key: "log_level" }),
      field({ group: "storage", key: "data_dir" }),
      field({ env_aliases: ["BENTO_WORKERS"], group: "performance", key: "worker_concurrency" }),
      field({ group: "custom", key: "other" }),
    ];
    const describeField = (item: SettingDefinition) => `label of ${item.key}`;
    expect(groupSettingsFields(fields, "", describeField).map((group) => group.name)).toEqual([
      "storage",
      "performance",
      "advanced",
      "custom",
    ]);
    const matched = groupSettingsFields(fields, "  bento_workers ", describeField);
    expect(matched).toEqual([{ fields: [fields[2]], name: "performance" }]);
    expect(groupSettingsFields(fields, "label of data", describeField).map((group) => group.name)).toEqual(["storage"]);
  });

  it("orders the custom model fields and knows how their paths are picked", () => {
    const fields = [field({ key: "custom_pooling" }), field({ key: "custom_model_path" })];
    expect(fields.every(isCustomModelField)).toBe(true);
    expect(isCustomModelField(field({ key: "data_dir" }))).toBe(false);
    expect(orderCustomModelFields(fields).map((item) => item.key)).toEqual(["custom_model_path", "custom_pooling"]);
    expect(picksModelFile("custom_mmproj_path")).toBe(true);
    expect(picksModelFile("data_dir")).toBe(false);
    expect(isTypedPath("llama_server_path")).toBe(true);
  });

  it("offers the managed provider only while it is the saved value", () => {
    const provider = field({
      constraints: { choices: ["disabled", "managed", "custom"], maximum: null, minimum: null },
      key: "embeddings_provider",
    });
    expect(visibleChoices(provider, "custom")).toEqual(["disabled", "custom"]);
    expect(visibleChoices(provider, "managed")).toEqual(["disabled", "managed", "custom"]);
  });

  it("predicts the heaviest apply mode among changed fields", () => {
    const fields = [
      field({ apply_mode: "restart_worker", key: "a" }),
      field({ apply_mode: "restart_app", key: "b" }),
      field({ apply_mode: "live", key: "c" }),
    ];
    const draft = { a: 2, b: { x: 1 }, c: "same" };
    const saved = { a: { value: 1 }, b: { value: { x: 1 } }, c: { value: "same" } };
    const changed = changedSettingKeys(draft, saved);
    expect([...changed]).toEqual(["a"]);
    expect(predictedApplyMode(fields, changed)).toBe("restart_worker");
    expect(predictedApplyMode(fields, new Set(["a", "b"]))).toBe("restart_app");
    expect(predictedApplyMode(fields, new Set())).toBe("live");
  });

  it("loads cloud data only for the sections that show it", () => {
    expect(sectionCloudNeeds("devices")).toEqual({ account: true, vault: true });
    expect(sectionCloudNeeds("backup")).toEqual({ account: false, vault: true });
    expect(sectionCloudNeeds("advanced")).toEqual({ account: false, vault: false });
  });
});
