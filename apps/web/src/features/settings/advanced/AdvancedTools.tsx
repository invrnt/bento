import { Download, Upload } from "lucide-react";
import { Button } from "../../../components/Button";
import { Callout } from "../../../components/Callout";
import { t } from "../../../i18n/dictionary";
import type { SettingsController } from "../useSettingsController";

/** Import a `.env` file (previewed first) and export the settings without secrets. */
export function AdvancedTools({ controller }: { controller: SettingsController }) {
  const unknown = controller.importPreview?.unknown_keys ?? controller.importPreview?.unknown;
  return (
    <div className="px-5 py-5">
      <h3 className="font-semibold text-ink">{t("settings.portability.title")}</h3>
      <p className="mt-0.5 text-sm text-ink-muted">{t("settings.portability.body")}</p>
      <div className="mt-3 flex flex-wrap gap-2">
        <label className="focus-ring-within inline-flex h-8 cursor-pointer items-center gap-1.5 rounded-sm border border-line bg-raised px-2.5 text-sm font-medium text-ink shadow-xs transition-colors duration-150 hover:border-line-strong hover:bg-subtle">
          <Upload aria-hidden="true" className="size-3.5" />
          {t("settings.import.action")}
          <input
            accept=".env,text/plain"
            className="sr-only"
            onChange={(event) => {
              const file = event.target.files?.[0];
              if (file) void controller.importPreviewFromFile(file);
              event.target.value = "";
            }}
            type="file"
          />
        </label>
        <Button leadingIcon={<Download />} onClick={() => void controller.exportSafe()} size="sm">
          {t("settings.export.action")}
        </Button>
      </div>
      {controller.importPreview ? (
        <Callout
          action={
            <>
              <Button onClick={() => controller.importValues()} size="sm" variant="primary">
                {t("settings.import.use")}
              </Button>
              <Button onClick={() => controller.dismissImport()} size="sm" variant="ghost">
                {t("common.close")}
              </Button>
            </>
          }
          className="mt-4"
          role="status"
          title={t("settings.import.previewTitle")}
          tone="info"
        >
          <p>{t("settings.import.previewBody")}</p>
          {unknown?.length ? (
            <p className="mt-1.5 text-sm text-warning-ink">
              {t("settings.import.unknown")}: <span className="font-mono">{unknown.join(", ")}</span>
            </p>
          ) : null}
        </Callout>
      ) : null}
    </div>
  );
}
