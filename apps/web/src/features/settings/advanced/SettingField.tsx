import { CircleAlert, FolderOpen, LockKeyhole } from "lucide-react";
import type { SettingDefinition } from "../../../api/settings";
import { Badge } from "../../../components/Badge";
import { Button } from "../../../components/Button";
import { Checkbox } from "../../../components/Checkbox";
import { Select } from "../../../components/Select";
import { t } from "../../../i18n/dictionary";
import { cx } from "../../../lib/cx";
import type { SettingsController } from "../useSettingsController";
import { desktopProbeKinds } from "../useSettingsController";
import { isTypedPath, orderCustomModelFields, picksModelFile, sameValue, visibleChoices } from "./settingsFields";
import { applyLabel, choiceLabel, fieldHelp, fieldLabel, issueMessage, sourceLabel } from "./settingsLabels";

export function CustomModelGroup({
  controller,
  fields,
}: {
  controller: SettingsController;
  fields: SettingDefinition[];
}) {
  if (!fields.length) return null;
  const ordered = orderCustomModelFields(fields);
  return (
    // biome-ignore lint/a11y/useSemanticElements: ARIA role on a styled/virtualized div; the native element would change layout, default styles or virtualization
    <div aria-labelledby="settings-custom-model" className="bg-subtle" role="group">
      <div className="px-5 pb-1 pt-5">
        <h3 className="text-base font-semibold text-ink" id="settings-custom-model">
          {t("smartSearch.custom.title")}
        </h3>
        <p className="mt-0.5 text-sm text-ink-muted">{t("smartSearch.custom.body")}</p>
      </div>
      <div className="divide-y divide-line">
        {ordered.map((field) => (
          <SettingField controller={controller} field={field} key={field.key} />
        ))}
      </div>
    </div>
  );
}

export function SettingField({ controller, field }: { controller: SettingsController; field: SettingDefinition }) {
  const current = controller.values?.values[field.key];
  const disabled = !field.editable || field.locked;
  const error = controller.fieldErrors[field.key]?.[0];
  const probe = controller.validation?.probes.find((item) => item.key === field.key);
  return (
    <div className="grid gap-4 px-5 py-5 xl:grid-cols-[minmax(0,1fr)_minmax(0,1.1fr)] xl:gap-8">
      <div className="min-w-0">
        <div className="flex flex-wrap items-center gap-2">
          <h3 className="text-base font-semibold text-ink">{fieldLabel(field)}</h3>
          {field.locked ? (
            <Badge icon={<LockKeyhole />} tone="warning">
              {sourceLabel(current?.source ?? field.source)}
            </Badge>
          ) : null}
        </div>
        <p className="mt-1 text-sm text-ink-muted">{fieldHelp(field)}</p>
        <div className="mt-2.5 flex flex-wrap gap-1.5">
          <Badge>{sourceLabel(current?.source ?? field.source)}</Badge>
          <Badge>{applyLabel(field.apply_mode)}</Badge>
        </div>
        {field.locked && field.env_aliases[0] ? (
          <p className="mt-2 text-xs text-ink-muted">
            {t("settings.locked.byEnvironment")}{" "}
            <code className="rounded-xs bg-sunken px-1 py-0.5 text-2xs text-ink">{field.env_aliases[0]}</code>
          </p>
        ) : null}
      </div>
      <div className="min-w-0 self-center">
        <ValueControl controller={controller} disabled={disabled} field={field} />
        {field.key === "data_dir" &&
        !sameValue(controller.draft.data_dir, controller.values?.values.data_dir?.value) ? (
          <DataMigrationChoice controller={controller} />
        ) : null}
        {field.probe && desktopProbeKinds.has(field.probe.replaceAll("_", "-")) && controller.desktop ? (
          <div className="mt-2.5 flex flex-wrap items-center gap-2">
            <Button onClick={() => void controller.probe(field.key, field.probe!)} size="sm">
              {t("settings.probe.action")}
            </Button>
            {probe ? (
              <span role="status">
                <Badge dot tone={probe.status === "ok" ? "success" : "danger"}>
                  {probe.status === "ok" ? t("settings.probe.ok") : t("settings.probe.failed")}
                </Badge>
              </span>
            ) : null}
          </div>
        ) : null}
        {error ? (
          <p
            className="mt-2 flex items-start gap-1.5 text-sm font-medium text-danger-ink"
            id={`${field.key}-error`}
            role="alert"
          >
            <CircleAlert aria-hidden="true" className="mt-0.5 size-4 shrink-0" />
            {issueMessage(error)}
          </p>
        ) : null}
      </div>
    </div>
  );
}

function ValueControl({
  controller,
  disabled,
  field,
}: {
  controller: SettingsController;
  disabled: boolean;
  field: SettingDefinition;
}) {
  const value = controller.draft[field.key];
  const invalid = Boolean(controller.fieldErrors[field.key]);
  const common = {
    "aria-describedby": invalid ? `${field.key}-error` : undefined,
    "aria-invalid": invalid || undefined,
    "aria-label": fieldLabel(field),
    disabled,
    id: `setting-${field.key}`,
  };
  if (field.type === "boolean")
    return (
      <Checkbox
        checked={Boolean(value)}
        label={fieldLabel(field)}
        onChange={(event) => controller.setValue(field.key, event.target.checked)}
        {...common}
      />
    );
  if (field.type === "choice") {
    return (
      <Select
        hideLabel
        label={fieldLabel(field)}
        onChange={(event) => controller.setValue(field.key, event.target.value)}
        options={visibleChoices(field, controller.values?.values[field.key]?.value).map((choice) => ({
          label: choiceLabel(field.key, choice),
          value: choice,
        }))}
        value={String(value ?? "")}
        {...common}
      />
    );
  }
  const numeric = field.type === "integer" || field.type === "number";
  const input = (
    <input
      className={cx("field px-3", (field.type === "path" || numeric) && "font-mono text-sm")}
      max={field.constraints.maximum ?? undefined}
      min={field.constraints.minimum ?? undefined}
      onChange={(event) => controller.setValue(field.key, numeric ? event.target.valueAsNumber : event.target.value)}
      step={field.type === "integer" ? 1 : field.type === "number" ? "any" : undefined}
      type={numeric ? "number" : "text"}
      value={String(value ?? "")}
      {...common}
    />
  );
  if (field.type !== "path") return input;
  return (
    <div className="flex gap-2">
      {input}
      {controller.desktop && !isTypedPath(field.key) ? (
        <Button
          aria-label={t("settings.path.pick")}
          disabled={disabled}
          leadingIcon={<FolderOpen />}
          onClick={() => void controller.pickPath(field.key, picksModelFile(field.key))}
        >
          <span className="hidden sm:inline">{t("settings.path.pick")}</span>
        </Button>
      ) : null}
    </div>
  );
}

function DataMigrationChoice({ controller }: { controller: SettingsController }) {
  const options = [
    { body: t("settings.dataMigration.copyHelp"), label: t("settings.dataMigration.copy"), value: "copy" as const },
    {
      body: t("settings.dataMigration.emptyHelp"),
      label: t("settings.dataMigration.empty"),
      value: "use-empty" as const,
    },
  ];
  return (
    <fieldset className="mt-3 grid gap-2 rounded-lg border border-warning/35 bg-warning-soft p-3.5">
      <legend className="sr-only">{t("settings.dataMigration.title")}</legend>
      <p aria-hidden="true" className="font-semibold text-ink">
        {t("settings.dataMigration.title")}
      </p>
      <p className="text-sm text-ink-muted">{t("settings.dataMigration.body")}</p>
      <div className="mt-1 grid gap-2 sm:grid-cols-2">
        {options.map((option) => (
          <label
            className="focus-ring-within flex cursor-pointer items-start gap-2.5 rounded-md border border-line bg-raised p-3 text-sm transition-colors duration-150 hover:border-line-strong has-[:checked]:border-accent has-[:checked]:bg-accent-soft"
            key={option.value}
          >
            <input
              checked={controller.dataMigration === option.value}
              className="peer sr-only"
              name="data-migration"
              onChange={() => controller.setDataMigration(option.value)}
              type="radio"
            />
            <span
              aria-hidden="true"
              className="mt-0.5 size-4 shrink-0 rounded-full border border-line-strong bg-raised transition-[border-width,border-color] duration-150 peer-checked:border-[5px] peer-checked:border-accent"
            />
            <span className="grid gap-0.5">
              <strong className="font-semibold text-ink">{option.label}</strong>
              <span className="text-xs text-ink-muted">{option.body}</span>
            </span>
          </label>
        ))}
      </div>
    </fieldset>
  );
}
