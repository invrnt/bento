import { Undo2 } from "lucide-react";
import { useState } from "react";
import type { SpaceTransfer } from "../../../api/spaces";
import { Button } from "../../../components/Button";
import { Dialog } from "../../../components/Dialog";
import { t } from "../../../i18n/dictionary";
import { formatDate, formatMessage } from "../../../lib/format";
import { canUndo, undoTransfer } from "./transferActions";
import type { NameOf } from "./transferModel";
import { transferTitle } from "./transferModel";
import type { TransfersStore } from "./transfersStore";

/** The moves of the last days that can still be undone, also those whose card is gone or ended with Bento closed. */
export function RecentTransfersDialog({
  nameOf,
  onClose,
  open,
  store,
  transfers,
}: {
  nameOf: NameOf;
  onClose: () => void;
  open: boolean;
  store: TransfersStore;
  transfers: SpaceTransfer[];
}) {
  const [undoing, setUndoing] = useState<string | null>(null);
  const moves = transfers.filter(canUndo);

  async function undo(transfer: SpaceTransfer) {
    setUndoing(transfer.id);
    await undoTransfer(store, transfer.id);
    setUndoing(null);
    // From here the card tells how it goes.
    onClose();
  }

  return (
    <Dialog
      description={t("spaceTransfers.recent.body")}
      icon={<Undo2 />}
      onOpenChange={(next) => !next && onClose()}
      open={open}
      title={t("spaceTransfers.recent.title")}
    >
      {moves.length === 0 ? (
        <p>{t("spaceTransfers.recent.empty")}</p>
      ) : (
        <ul className="grid divide-y divide-line">
          {moves.map((transfer) => {
            const title = transferTitle(transfer, nameOf);
            return (
              <li className="flex items-center gap-3 py-2.5" key={transfer.id}>
                <div className="min-w-0 flex-1">
                  <p className="font-medium text-ink">{title}</p>
                  <p className="text-sm">
                    {formatDate(transfer.created_at, { dateStyle: "medium", timeStyle: "short" })}
                  </p>
                </div>
                <Button
                  aria-label={formatMessage("spaceTransfers.recent.undo", { title })}
                  disabled={undoing !== null}
                  loading={undoing === transfer.id}
                  onClick={() => void undo(transfer)}
                  size="sm"
                  variant="secondary"
                >
                  {t("spaceTransfers.undo")}
                </Button>
              </li>
            );
          })}
        </ul>
      )}
    </Dialog>
  );
}
