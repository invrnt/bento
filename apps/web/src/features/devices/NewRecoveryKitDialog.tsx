import { KeyRound } from "lucide-react";
import type { ApiClient } from "../../api/client";
import type { DeviceRemoval } from "../../api/devices";
import { Callout } from "../../components/Callout";
import { Dialog } from "../../components/Dialog";
import { t } from "../../i18n/dictionary";
import { formatPlural } from "../../lib/format";
import { tf } from "../onboarding/format";
import { RecoveryKit } from "../recovery/RecoveryKit";
import { recoveryQrFrom } from "../recovery/recoveryCode";
import { mountedSharedSpaces } from "../spaces/spaceModel";
import { useSpaces } from "../spaces/spacesStore";
import { alsoRemovedCount } from "./deviceModel";

/** After a removal: what happened, open sessions to close by hand, and the new recovery kit to save. */
export function NewRecoveryKitDialog({
  accountName,
  client,
  createdAt,
  onClose,
  onConfirmed,
  removal,
}: {
  accountName?: string | null;
  client: ApiClient;
  createdAt?: string | null;
  onClose: () => void;
  onConfirmed: () => void;
  removal: DeviceRemoval | null;
}) {
  const shared = mountedSharedSpaces(useSpaces().data);
  const alsoRemoved = alsoRemovedCount(removal);

  return (
    <Dialog
      description={t("devices.newKit.body")}
      icon={<KeyRound />}
      onOpenChange={(open) => !open && onClose()}
      open={removal !== null}
      size="lg"
      title={t("devices.newKit.title")}
    >
      {removal ? (
        <div className="grid gap-4">
          <Callout role="status" tone="success">
            {alsoRemoved > 0
              ? formatPlural(
                  alsoRemoved,
                  { one: "devices.removedMore.one", other: "devices.removedMore.other" },
                  { name: removal.device.name },
                )
              : tf("devices.removed", { name: removal.device.name })}
          </Callout>
          {shared.length > 0 ? <p>{t("spaces.recovery.device")}</p> : null}
          {!removal.telegram_session_closed ? (
            <Callout role="status" tone="warning">
              {tf("devices.sessionOpen", { name: removal.device.name })}
            </Callout>
          ) : null}
          {alsoRemoved > 0 ? (
            <Callout role="status" tone="warning">
              {t("devices.excludedSessionsOpen")}
            </Callout>
          ) : null}
          <RecoveryKit
            accountName={accountName}
            client={client}
            code={removal.recovery_code}
            createdAt={createdAt}
            qr={recoveryQrFrom(removal)}
            onConfirmed={onConfirmed}
          />
        </div>
      ) : null}
    </Dialog>
  );
}
