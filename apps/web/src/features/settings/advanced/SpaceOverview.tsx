import { AppWindow, Globe, HardDriveDownload } from "lucide-react";
import { useState } from "react";
import { Button } from "../../../components/Button";
import { Callout } from "../../../components/Callout";
import { Card } from "../../../components/Card";
import { Dialog } from "../../../components/Dialog";
import { t } from "../../../i18n/dictionary";
import { cx } from "../../../lib/cx";
import { formatBytes } from "../../onboarding/format";
import type { SettingsController } from "../useSettingsController";

/** Reclaimable space (with a confirmation) and whether this is the desktop app or a browser. */
export function SpaceOverview({ controller }: { controller: SettingsController }) {
  const [confirmReclaim, setConfirmReclaim] = useState(false);
  const maintenance = controller.publicSettings?.storage_maintenance;
  return (
    <section aria-label={t("advanced.space.label")} className="grid gap-3">
      <div className="grid gap-3 lg:grid-cols-2">
        {maintenance ? (
          <Card className="flex flex-col gap-4" padding="md">
            <div className="flex items-start gap-3">
              <span
                aria-hidden="true"
                className="grid size-9 shrink-0 place-items-center rounded-md bg-accent-soft text-accent-ink"
              >
                <HardDriveDownload className="size-[1.125rem]" strokeWidth={1.75} />
              </span>
              <div className="min-w-0">
                <h3 className="font-semibold text-ink">{t("settings.space.title")}</h3>
                <p className="mt-0.5 text-sm text-ink-muted">
                  {t("settings.space.reclaimable")}:{" "}
                  <span className="font-medium tabular-nums text-ink">
                    {formatBytes(maintenance.reclaimable_bytes)}
                  </span>
                </p>
              </div>
            </div>
            <Button
              className="self-start"
              disabled={!maintenance.can_reclaim}
              leadingIcon={<HardDriveDownload />}
              loading={controller.isReclaiming}
              onClick={() => setConfirmReclaim(true)}
              size="sm"
            >
              {controller.isReclaiming ? t("settings.space.reclaiming") : t("settings.space.action")}
            </Button>
          </Card>
        ) : null}
        <Card className={cx("flex items-start gap-3", !maintenance && "lg:col-span-2")} padding="md" tone="muted">
          <span
            aria-hidden="true"
            className="grid size-9 shrink-0 place-items-center rounded-md bg-raised text-ink-muted shadow-xs"
          >
            {controller.desktop ? (
              <AppWindow className="size-[1.125rem]" strokeWidth={1.75} />
            ) : (
              <Globe className="size-[1.125rem]" strokeWidth={1.75} />
            )}
          </span>
          <div className="min-w-0">
            <h3 className="font-semibold text-ink">{t("settings.desktopStatus.title")}</h3>
            <p className="mt-0.5 text-sm text-ink-muted">
              {controller.desktop ? t("settings.desktopStatus.desktop") : t("settings.desktopStatus.browser")}
            </p>
          </div>
        </Card>
      </div>
      {controller.reclaimResult ? (
        <Callout role="status" tone="success">
          {t("settings.space.success")} {formatBytes(controller.reclaimResult.freed_bytes)}
        </Callout>
      ) : null}
      {controller.reclaimError ? (
        <Callout role="alert" tone="danger">
          {t("settings.space.error")}
        </Callout>
      ) : null}
      <Dialog
        actions={
          <>
            <Button onClick={() => setConfirmReclaim(false)} variant="ghost">
              {t("common.close")}
            </Button>
            <Button
              leadingIcon={<HardDriveDownload />}
              onClick={() => {
                setConfirmReclaim(false);
                void controller.reclaim();
              }}
              variant="primary"
            >
              {t("settings.space.confirm")}
            </Button>
          </>
        }
        icon={<HardDriveDownload />}
        onOpenChange={setConfirmReclaim}
        open={confirmReclaim}
        title={t("settings.space.dialogTitle")}
      >
        <p>{t("settings.space.dialogBody")}</p>
      </Dialog>
    </section>
  );
}
