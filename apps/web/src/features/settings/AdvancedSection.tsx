import { RefreshCw, RotateCcw, Search } from "lucide-react";
import { useMemo, useState } from "react";
import { Button } from "../../components/Button";
import { Callout } from "../../components/Callout";
import { Card } from "../../components/Card";
import { Input } from "../../components/Input";
import { ErrorState, LoadingState } from "../../components/States";
import { t } from "../../i18n/dictionary";
import { secureStorageMode } from "../onboarding/desktopHost";
import { AdvancedTools } from "./advanced/AdvancedTools";
import { Notice } from "./advanced/Notice";
import { CustomModelGroup, SettingField } from "./advanced/SettingField";
import { SpaceOverview } from "./advanced/SpaceOverview";
import { groupSettingsFields, isCustomModelField, isEditableHere } from "./advanced/settingsFields";
import { fieldHelp, fieldLabel, groupHelp, groupLabel } from "./advanced/settingsLabels";
import type { SettingsController } from "./useSettingsController";

/** Ajustes › Avanzado: every registry setting with validation, restart scope and portability tools. */
export function AdvancedSection({ controller }: { controller: SettingsController }) {
  const [query, setQuery] = useState("");
  const fields = useMemo(() => (controller.schema?.fields ?? []).filter(isEditableHere), [controller.schema]);
  const groups = useMemo(
    () => groupSettingsFields(fields, query, (field) => `${fieldLabel(field)} ${fieldHelp(field)}`),
    [fields, query],
  );

  if (controller.isLoading && !controller.schema) return <LoadingState />;
  if (controller.error && !controller.schema)
    return <ErrorState body={t("settings.settingsError.body")} onRetry={() => void controller.refresh()} />;

  return (
    <div className="grid gap-4">
      <div className="flex flex-col gap-3 sm:flex-row sm:items-end sm:justify-between">
        <p className="max-w-xl text-base text-ink-muted">{t("advanced.body")}</p>
        <Input
          hideLabel
          label={t("settings.search.label")}
          leadingIcon={<Search />}
          onChange={(event) => setQuery(event.target.value)}
          placeholder={t("settings.search.placeholder")}
          type="search"
          value={query}
          wrapperClassName="w-full sm:w-72"
        />
      </div>

      <div className="grid gap-3 empty:hidden">
        {controller.desktop?.recoveryMode ? (
          <Notice tone="danger" title={t("settings.recovery.title")} body={t("settings.recovery.body")} />
        ) : null}
        {!controller.desktop ? (
          <Notice tone="info" title={t("settings.headless.title")} body={t("settings.headless.body")} />
        ) : null}
        {secureStorageMode(controller.desktop) === "file" ? (
          <Notice tone="warning" title={t("advanced.keyFile.title")} body={t("advanced.keyFile.body")} />
        ) : null}
        {controller.conflict ? (
          <Callout
            action={
              <Button leadingIcon={<RefreshCw />} onClick={() => void controller.refresh()} size="sm">
                {t("settings.conflict.reload")}
              </Button>
            }
            role="alert"
            title={t("settings.conflict.title")}
            tone="warning"
          >
            {t("settings.conflict.body")}
          </Callout>
        ) : null}
      </div>

      {!query ? <SpaceOverview controller={controller} /> : null}

      <div aria-live="polite" className="grid min-w-0 content-start gap-4">
        {groups.length ? (
          groups.map((group) => (
            <Card
              aria-labelledby={`settings-group-${group.name}`}
              as="section"
              className="overflow-hidden"
              key={group.name}
              padding="none"
            >
              <div className="flex flex-wrap items-start justify-between gap-4 border-b border-line px-5 py-4">
                <div className="min-w-0">
                  <h2 className="text-lg font-semibold text-ink" id={`settings-group-${group.name}`}>
                    {groupLabel(group.name)}
                  </h2>
                  <p className="mt-0.5 text-sm text-ink-muted">{groupHelp(group.name)}</p>
                </div>
                <Button
                  leadingIcon={<RotateCcw />}
                  onClick={() => controller.resetGroup(group.name)}
                  size="sm"
                  variant="ghost"
                >
                  {t("settings.reset.section")}
                </Button>
              </div>
              <div className="divide-y divide-line">
                {group.fields
                  .filter((field) => !isCustomModelField(field))
                  .map((field) => (
                    <SettingField controller={controller} field={field} key={field.key} />
                  ))}
                <CustomModelGroup controller={controller} fields={group.fields.filter(isCustomModelField)} />
              </div>
            </Card>
          ))
        ) : (
          <p className="rounded-lg border border-dashed border-line-strong px-5 py-10 text-center text-base text-ink-muted">
            {t("settings.search.empty")}
          </p>
        )}
        {!query ? (
          <Card padding="none">
            <AdvancedTools controller={controller} />
          </Card>
        ) : null}
      </div>
    </div>
  );
}
