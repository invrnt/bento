import { CircleAlert, CircleCheck } from "lucide-react";
import { Callout } from "../../components/Callout";
import { Card } from "../../components/Card";
import { Spinner } from "../../components/Spinner";
import { t } from "../../i18n/dictionary";
import { Notice } from "./advanced/Notice";
import { issueMessage, progressLabel, restartDescription } from "./advanced/settingsLabels";
import type { SettingsController } from "./useSettingsController";

/** Validation, apply progress and outcome, shown under any section that edits settings. */
export function SettingsApplyStatus({ controller }: { controller: SettingsController }) {
  return (
    <div className="grid gap-4 empty:hidden">
      {controller.validation ? <ValidationSummary controller={controller} /> : null}
      {controller.applyProgress.length ? <ApplyProgressList controller={controller} /> : null}
      {controller.applyOutcome?.rolledBack ? (
        <Notice tone="danger" title={t("settings.rollback.title")} body={t("settings.rollback.body")} />
      ) : null}
      {controller.applyOutcome && !controller.applyOutcome.rolledBack ? (
        <Notice tone="success" title={t("settings.saved.title")} body={t("settings.saved.body")} />
      ) : null}
    </div>
  );
}

function ValidationSummary({ controller }: { controller: SettingsController }) {
  const result = controller.validation;
  if (!result) return null;
  return (
    <div aria-live="assertive">
      <Callout
        title={result.valid ? t("settings.validation.ok") : t("settings.validation.failed")}
        tone={result.valid ? "success" : "danger"}
      >
        <p>{result.valid ? restartDescription(result.restart_plan.mode) : t("settings.validation.fix")}</p>
        {result.warnings.length ? (
          <ul className="mt-2 grid list-disc gap-1 pl-5 text-sm">
            {result.warnings.map((warning) => (
              <li key={`${warning.key}-${warning.code}`}>{issueMessage(warning)}</li>
            ))}
          </ul>
        ) : null}
      </Callout>
    </div>
  );
}

function ApplyProgressList({ controller }: { controller: SettingsController }) {
  return (
    <Card aria-live="polite" as="section" padding="sm" role="status">
      <h2 className="font-semibold text-ink">{t("settings.progress.title")}</h2>
      <ol className="mt-3 grid gap-2.5">
        {controller.applyProgress.map((event, index) => (
          // biome-ignore lint/suspicious/noArrayIndexKey: static list without a stable id; items are never reordered
          <li className="flex items-center gap-2.5 text-base text-ink" key={`${event.phase}-${index}`}>
            {event.status === "ok" ? (
              <CircleCheck aria-hidden="true" className="size-4 shrink-0 text-success-ink" />
            ) : event.status === "failed" ? (
              <CircleAlert aria-hidden="true" className="size-4 shrink-0 text-danger-ink" />
            ) : (
              <Spinner className="text-accent-ink" />
            )}
            <span>{progressLabel(event.phase)}</span>
          </li>
        ))}
      </ol>
    </Card>
  );
}
