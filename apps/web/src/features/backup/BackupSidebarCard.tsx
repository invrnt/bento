import { StatusDot } from "../../components/Badge";
import { Button } from "../../components/Button";
import { t } from "../../i18n/dictionary";
import { formatPlural } from "../../lib/format";

export type BackupSidebarCardProps = {
  /** Files in the library; they exist only on this device. */
  files: number;
  onActivate: () => void;
};

/**
 * Sits on the lacquer above the status footer while the library has no backup. The frame reads as night, so the
 * card's one action takes the light ink of the lacquer (brand.md §4.0) instead of the dark `primary`.
 */
export function BackupSidebarCard({ files, onActivate }: BackupSidebarCardProps) {
  const body =
    files > 0
      ? formatPlural(files, { one: "backup.sidebar.bodyOne", other: "backup.sidebar.body" })
      : t("backup.sidebar.empty");
  return (
    <section
      aria-labelledby="backup-sidebar-title"
      className="mb-2 grid gap-2.5 rounded-lg bg-raised p-3.5 [--color-on-primary:var(--color-lacquer)] [--color-primary-hover:oklch(0.88_0.011_80)] [--color-primary:var(--color-on-lacquer)]"
      data-testid="backup-sidebar-card"
    >
      <h2 className="flex items-center gap-2 text-sm font-medium text-ink" id="backup-sidebar-title">
        <StatusDot tone="warning" />
        {t("backup.sidebar.title")}
      </h2>
      <p className="text-xs leading-relaxed text-ink-muted">{body}</p>
      <Button className="w-full" onClick={onActivate} size="sm" variant="primary">
        {t("backup.activate")}
      </Button>
    </section>
  );
}
