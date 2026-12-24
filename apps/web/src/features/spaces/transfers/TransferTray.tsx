import { CircleAlert, CircleCheck, X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import type { SpaceTransfer } from "../../../api/spaces";
import { Button } from "../../../components/Button";
import { IconButton } from "../../../components/IconButton";
import { ProgressBar } from "../../../components/ProgressBar";
import { Spinner } from "../../../components/Spinner";
import { t } from "../../../i18n/dictionary";
import { cx } from "../../../lib/cx";
import { formatCount, formatMessage, formatPercent } from "../../../lib/format";
import { navigateTo } from "../../../lib/navigation";
import { cancelTransfer, canOpen, canUndo, openTransfer, undoTransfer } from "./transferActions";
import type { NameOf } from "./transferModel";
import { transferHint, transferPercent, transferPhase, transferProblems, transferTitle } from "./transferModel";
import type { TransfersStore } from "./transfersStore";

/** Spoken every quarter, not at every file. */
function spokenText(transfer: SpaceTransfer, nameOf: NameOf): string {
  const title = transferTitle(transfer, nameOf);
  const percent = transferPercent(transfer);
  const quarter = percent === null ? 0 : Math.floor(percent / 25) * 25;
  const { summary } = transfer.state === "running" ? { summary: [] } : transferProblems(transfer);
  return [title, ...(quarter > 0 && quarter < 100 ? [formatPercent(quarter)] : []), ...summary].join(" ");
}

/** Progress and result of the copies and moves between spaces, in the corner where uploads show theirs. */
export function TransferTray({
  currentSpaceId,
  nameOf,
  started,
  store,
  transfers,
}: {
  currentSpaceId: string;
  nameOf: NameOf;
  /** Grows when one starts from this page. */
  started: number;
  store: TransfersStore;
  transfers: SpaceTransfer[];
}) {
  const trayRef = useRef<HTMLElement | null>(null);

  // Starting one from the selection bar takes the bar away, and the focus with it.
  useEffect(() => {
    if (started > 0 && document.activeElement === document.body) trayRef.current?.focus();
  }, [started]);

  return (
    <>
      <div aria-live="polite" className="sr-only">
        {transfers.map((transfer) => (
          <p key={transfer.id}>{spokenText(transfer, nameOf)}</p>
        ))}
      </div>
      {transfers.length > 0 ? (
        <aside
          aria-label={t("spaceTransfers.trayLabel")}
          className={cx(
            "focus-ring fixed right-4 bottom-4 z-40 grid max-h-[min(60vh,28rem)] w-[min(22rem,calc(100vw-2rem))] gap-3 overflow-y-auto rounded-xl border border-line bg-raised p-4 shadow-lg",
            // Above the upload cards of Fotos and Drive when they are in the corner too.
            "[body:has(section.fixed.bottom-4.right-4)_&]:bottom-52 [body:has(section.fixed.inset-x-3.bottom-3)_&]:bottom-52",
          )}
          ref={trayRef}
          tabIndex={-1}
        >
          {transfers.map((transfer) => (
            <TransferCard
              isHere={transfer.target_space_id === currentSpaceId}
              key={transfer.id}
              nameOf={nameOf}
              store={store}
              transfer={transfer}
            />
          ))}
        </aside>
      ) : null}
    </>
  );
}

function TransferCard({
  isHere,
  nameOf,
  store,
  transfer,
}: {
  /** The target is the space on screen: "Ver" would go nowhere. */
  isHere: boolean;
  nameOf: NameOf;
  store: TransfersStore;
  transfer: SpaceTransfer;
}) {
  const [busy, setBusy] = useState(false);
  const phase = transferPhase(transfer);
  const running = transfer.state === "running";
  const title = transferTitle(transfer, nameOf);
  const hint = transferHint(transfer);
  const percent = transferPercent(transfer);
  const problems = transferProblems(transfer);
  const canCancel = running && phase === "copying";

  async function run(action: (store: TransfersStore, id: string) => Promise<void>) {
    setBusy(true);
    await action(store, transfer.id);
    setBusy(false);
  }

  return (
    <div className="grid gap-2 not-first:border-t not-first:border-line not-first:pt-3">
      <div className="flex items-start gap-3">
        <span aria-hidden="true" className="mt-0.5 text-ink-muted">
          {running ? (
            <Spinner />
          ) : transfer.failed > 0 ? (
            <CircleAlert className="size-4 text-danger-ink" />
          ) : (
            <CircleCheck className="size-4 text-success-ink" />
          )}
        </span>
        <div className="grid min-w-0 flex-1 gap-0.5">
          <p className="text-base font-medium text-ink">{title}</p>
          {phase === "copying" ? (
            <p className="text-sm tabular-nums text-ink-muted">
              {formatMessage("spaceTransfers.detail.progress", {
                done: formatCount(transfer.copied),
                total: formatCount(transfer.total),
              })}
            </p>
          ) : null}
          {hint ? <p className="text-sm text-ink-muted">{hint}</p> : null}
          {problems.summary.map((line) => (
            <p className="text-sm text-ink-muted" key={line}>
              {line}
            </p>
          ))}
          {problems.reasons.length > 0 ? (
            <ul className="list-disc pl-4 text-sm text-ink-muted">
              {problems.reasons.map((reason) => (
                <li key={reason}>{reason}</li>
              ))}
            </ul>
          ) : null}
        </div>
        <IconButton
          icon={<X />}
          label={t("spaceTransfers.dismiss")}
          onClick={() => store.dismiss(transfer.id)}
          size="sm"
        />
      </div>
      {percent !== null ? <ProgressBar label={title} value={percent} /> : null}
      <div className="flex flex-wrap justify-end gap-2 empty:hidden">
        {transfer.failed > 0 && phase !== "undone" ? (
          <Button onClick={() => navigateTo("/activity")} size="sm" variant="ghost">
            {t("spaceTransfers.openActivity")}
          </Button>
        ) : null}
        {canCancel ? (
          <Button loading={busy} onClick={() => void run(cancelTransfer)} size="sm" variant="secondary">
            {t("spaceTransfers.cancel")}
          </Button>
        ) : null}
        {canUndo(transfer) ? (
          <Button loading={busy} onClick={() => void run(undoTransfer)} size="sm" variant="secondary">
            {t("spaceTransfers.undo")}
          </Button>
        ) : null}
        {canOpen(transfer) && !isHere ? (
          <Button onClick={() => openTransfer(store, transfer)} size="sm" variant="secondary">
            {t("spaceTransfers.open")}
          </Button>
        ) : null}
      </div>
    </div>
  );
}
