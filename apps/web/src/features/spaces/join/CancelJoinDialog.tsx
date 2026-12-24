import { CircleX } from "lucide-react";
import type { SpaceJoin } from "../../../api/spaces";
import { spacesApi } from "../../../api/spaces";
import { t } from "../../../i18n/dictionary";
import { formatMessage } from "../../../lib/format";
import { errorCode } from "../../onboarding/apiErrors";
import { ConfirmDialog } from "../people/ConfirmDialog";
import { spaceErrorText } from "../people/spaceErrors";

/** "¿Cancelar tu solicitud?": gives up a join that nobody answered yet. */
export function CancelJoinDialog({
  join,
  onCancelled,
  onClose,
}: {
  join: SpaceJoin;
  onCancelled: (join: SpaceJoin) => unknown;
  onClose: () => void;
}) {
  const names = { space: join.space.name };
  return (
    <ConfirmDialog
      cancelLabel={t("joinSpace.cancel.keep")}
      confirmLabel={t("joinSpace.waiting.cancel")}
      errorText={(error) =>
        errorCode(error) === "space_already_member"
          ? formatMessage("joinSpace.cancel.late", names)
          : spaceErrorText(error, names.space)
      }
      icon={<CircleX />}
      onClose={onClose}
      onConfirm={async () => {
        await onCancelled(await spacesApi.cancelJoin(join.id));
      }}
      title={t("joinSpace.cancel.title")}
    >
      <p className="text-ink">{formatMessage("joinSpace.cancel.body", names)}</p>
    </ConfirmDialog>
  );
}
