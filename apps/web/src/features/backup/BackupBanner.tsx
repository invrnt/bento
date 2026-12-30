import { CloudUpload } from "lucide-react";
import { useState } from "react";
import { getVault } from "../../api/vault";
import { Button } from "../../components/Button";
import { t } from "../../i18n/dictionary";
import { formatPlural } from "../../lib/format";
import { usePolledResource } from "../../lib/usePolledResource";
import { isBannerSnoozed, needsBackup, openBackupDialog, snoozeBanner, useBackupDialog } from "./backupNudge";

export type BackupBannerProps = {
  files: number;
  onActivate: () => void;
  onSnooze: () => void;
};

/** "Respalda tus 142 archivos gratis en tu Telegram": calm, one action, and "Ahora no" for a week. */
export function BackupBanner({ files, onActivate, onSnooze }: BackupBannerProps) {
  return (
    <section
      aria-labelledby="backup-banner-title"
      className="mb-4 flex flex-col gap-3 rounded-lg border border-line bg-subtle p-4 sm:flex-row sm:items-center"
      data-testid="backup-banner"
    >
      <span
        aria-hidden="true"
        className="hidden size-10 shrink-0 place-items-center rounded-md bg-accent-soft text-accent-ink sm:grid"
      >
        <CloudUpload className="size-5" strokeWidth={1.75} />
      </span>
      <div className="grid min-w-0 flex-1 gap-0.5">
        <h2 className="text-base font-medium text-ink" id="backup-banner-title">
          {formatPlural(files, { one: "backup.banner.titleOne", other: "backup.banner.title" })}
        </h2>
        <p className="text-sm text-ink-muted">{t("backup.banner.body")}</p>
      </div>
      <div className="flex shrink-0 gap-2">
        <Button onClick={onActivate} variant="primary">
          {t("backup.activate")}
        </Button>
        <Button onClick={onSnooze} variant="ghost">
          {t("backup.notNow")}
        </Button>
      </div>
    </section>
  );
}

/** Shows the banner while the library has files and no backup, unless snoozed. */
export function ConnectedBackupBanner({ fetchVault = getVault }: { fetchVault?: typeof getVault }) {
  const { revision } = useBackupDialog();
  const vault = usePolledResource(() => fetchVault(), 60_000, revision);
  const [snoozed, setSnoozed] = useState(() => isBannerSnoozed());
  const files = vault.data?.usage?.files ?? 0;
  if (snoozed || !needsBackup(vault.data) || files === 0) return null;
  return (
    <BackupBanner
      files={files}
      onActivate={openBackupDialog}
      onSnooze={() => {
        snoozeBanner();
        setSnoozed(true);
      }}
    />
  );
}
