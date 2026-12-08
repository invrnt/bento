import { StatusDot } from "../../components/Badge";
import { Button } from "../../components/Button";
import { t } from "../../i18n/dictionary";
import { changedSettingKeys, predictedApplyMode } from "./advanced/settingsFields";
import type { SettingsController } from "./useSettingsController";

/** The floating "unsaved changes" bar: discard, validate, save (or save and restart). */
export function SettingsDirtyBar({ controller }: { controller: SettingsController }) {
  const restart = controller.validation?.restart_plan;
  const changedKeys = changedSettingKeys(controller.draft, controller.values?.values);
  const predictedMode = predictedApplyMode(controller.schema?.fields ?? [], changedKeys);
  const needsRestart = (restart?.mode ?? predictedMode) !== "live";
  const needsMigrationChoice = changedKeys.has("data_dir") && !controller.dataMigration;
  return (
    // biome-ignore lint/a11y/useSemanticElements: ARIA role on a styled/virtualized div; the native element would change layout, default styles or virtualization
    <div
      aria-label={t("settings.unsaved.label")}
      className="fixed inset-x-3 bottom-4 z-30 mx-auto flex max-w-3xl animate-slide-up flex-col gap-3 rounded-xl border border-line bg-raised/95 p-3 pl-4 shadow-lg backdrop-blur-md sm:flex-row sm:items-center sm:justify-between md:left-[calc(15rem+0.75rem)]"
      role="region"
    >
      <div className="flex min-w-0 items-center gap-3">
        <StatusDot className="size-2" pulse tone="accent" />
        <div className="min-w-0">
          <p className="font-semibold text-ink">{t("settings.unsaved.title")}</p>
          <p className="truncate text-sm text-ink-muted">
            {needsMigrationChoice
              ? t("settings.dataMigration.required")
              : needsRestart
                ? t("settings.unsaved.restart")
                : t("settings.unsaved.body")}
          </p>
        </div>
      </div>
      <div className="flex shrink-0 flex-wrap gap-2">
        <Button disabled={controller.isApplying} onClick={controller.discard} size="sm" variant="ghost">
          {t("settings.discard")}
        </Button>
        <Button
          disabled={controller.isApplying || controller.isValidating}
          onClick={() => void controller.validate(true)}
          size="sm"
        >
          {controller.isValidating ? t("settings.validating") : t("settings.validate")}
        </Button>
        <Button
          disabled={controller.isApplying || needsMigrationChoice}
          onClick={() => void controller.save()}
          size="sm"
          variant="primary"
        >
          {controller.isApplying
            ? t("settings.applying")
            : needsRestart
              ? t("settings.saveRestart")
              : t("settings.save")}
        </Button>
      </div>
    </div>
  );
}
