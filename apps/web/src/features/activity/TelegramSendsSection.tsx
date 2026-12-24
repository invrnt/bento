import { Send } from "lucide-react";

import type { TelegramSend } from "../../api/activity";
import { Card } from "../../components/Card";
import { ProgressBar } from "../../components/ProgressBar";
import { t } from "../../i18n/dictionary";
import { formatBytes, formatMessage, formatNumber } from "../../lib/format";
import { SectionTitle } from "./WorkSections";

/**
 * Files going out to a Telegram chat for the first time. Later sends reuse Telegram's own copy and are instant, so
 * only first sends ever show here; a failed one stays a few minutes so it is not lost after closing the dialog.
 */
export function TelegramSendsSection({ sends }: { sends: TelegramSend[] }) {
  if (sends.length === 0) {
    return null;
  }

  return (
    <Card aria-labelledby="telegram-sends-title" as="section" className="overflow-hidden" padding="none">
      <div className="px-5 pt-4">
        <SectionTitle id="telegram-sends-title">
          {formatMessage("activity.telegramSends.title", { count: formatNumber(sends.length) })}
        </SectionTitle>
      </div>
      <ul className="divide-y divide-line">
        {sends.map((send) => (
          <TelegramSendRow key={send.id} send={send} />
        ))}
      </ul>
    </Card>
  );
}

function TelegramSendRow({ send }: { send: TelegramSend }) {
  const failed = send.state === "failed";
  const percent = send.bytes_total > 0 ? (send.bytes_done / send.bytes_total) * 100 : 0;
  const detail = failed
    ? t("activity.telegramSends.failed")
    : send.state === "preparing" || send.bytes_total === 0
      ? t("activity.telegramSends.preparing")
      : formatMessage("activity.telegramSends.progress", {
          done: formatBytes(send.bytes_done),
          total: formatBytes(send.bytes_total),
        });

  return (
    <li className="grid gap-2 px-5 py-3">
      <div className="flex min-w-0 items-center gap-3">
        <Send
          aria-hidden="true"
          className={failed ? "size-4 shrink-0 text-danger" : "size-4 shrink-0 text-ink-muted"}
        />
        <div className="min-w-0 flex-1">
          <p className="truncate text-sm font-medium text-ink">{send.filename}</p>
          <p className={failed ? "text-sm text-danger" : "text-sm text-ink-muted"}>{detail}</p>
        </div>
      </div>
      {failed ? null : (
        <ProgressBar
          label={formatMessage("activity.telegramSends.progressLabel", { name: send.filename })}
          value={percent}
        />
      )}
    </li>
  );
}
