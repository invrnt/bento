import type { DriveUploadSkipped } from "../../api/drive";
import type { MessageKey } from "../../i18n/dictionary";
import { t } from "../../i18n/dictionary";
import { formatMessage, formatNumber, formatPlural } from "../../lib/format";

const SHOWN = 8;

/** "N developer files left out", with the folders and files behind it one click away. */
export function UploadSkippedNotice({ skipped }: { skipped: DriveUploadSkipped[] | undefined }) {
  if (!skipped?.length) {
    return null;
  }
  const files = skipped.reduce((total, entry) => total + entry.files, 0);

  return (
    <details className="mt-1.5 text-sm text-ink-muted" data-testid="upload-skipped">
      <summary className="cursor-pointer rounded-sm focus-visible:outline-2 focus-visible:outline-accent">
        {formatPlural(files, { one: "drive.upload.skipped.one", other: "drive.upload.skipped.other" })}
        <span className="sr-only"> · {t("drive.upload.skipped.show")}</span>
      </summary>
      <ul className="mt-1 max-h-32 space-y-0.5 overflow-y-auto">
        {skipped.slice(0, SHOWN).map((entry) => (
          <li className="truncate font-mono text-xs text-ink-subtle" key={entry.path} title={entry.path}>
            {entry.path} · {t(`drive.upload.skipped.reason.${entry.reason}` as MessageKey)}
            {entry.files > 1 ? ` · ${formatNumber(entry.files)}` : ""}
          </li>
        ))}
        {skipped.length > SHOWN ? (
          <li className="text-xs text-ink-subtle">
            {formatMessage("drive.upload.skipped.more", { count: formatNumber(skipped.length - SHOWN) })}
          </li>
        ) : null}
      </ul>
    </details>
  );
}
