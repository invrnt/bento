import { MonitorSmartphone, Plus, Unplug } from "lucide-react";
import { useState } from "react";
import type { ApiClient } from "../../api/client";
import { apiClient } from "../../api/client";
import type { Device, DeviceRemoval } from "../../api/devices";
import type { VaultStatus } from "../../api/vault";
import { isRemovedDevice } from "../../api/vault";
import { Button } from "../../components/Button";
import { Card } from "../../components/Card";
import { EmptyState, ErrorState, LoadingState } from "../../components/States";
import { t } from "../../i18n/dictionary";
import { AddDeviceDialog } from "../pairing/AddDeviceDialog";
import { DeviceRow } from "./DeviceRow";
import { sharedNames } from "./deviceLabels";
import { activeDevices, hasCloudVault } from "./deviceModel";
import { NewRecoveryKitDialog } from "./NewRecoveryKitDialog";
import { RemoveDeviceDialog } from "./RemoveDeviceDialog";
import { useDeviceList } from "./useDevices";

export type DevicesSectionProps = {
  accountName?: string | null;
  client?: ApiClient;
  /** After a review, a removal or a new device: the vault, account and Activity may have changed. */
  onChanged?: () => void;
  onConnect?: () => void;
  pairingPollIntervalMs?: number;
  vault: VaultStatus | null;
};

/** Ajustes › Dispositivos: every device in the vault, review new ones, rename, remove (new kit), add. */
export function DevicesSection({
  accountName,
  client = apiClient,
  onChanged,
  onConnect,
  pairingPollIntervalMs,
  vault,
}: DevicesSectionProps) {
  const cloud = hasCloudVault(vault);
  const devices = useDeviceList(client, cloud);
  const [adding, setAdding] = useState(false);
  const [removing, setRemoving] = useState<Device | null>(null);
  const [removal, setRemoval] = useState<DeviceRemoval | null>(null);

  if (!cloud) {
    const removed = isRemovedDevice(vault);
    return (
      <EmptyState
        action={
          onConnect ? (
            <Button onClick={onConnect} variant="primary">
              {removed ? t("join.removed.rejoin") : t("devices.connect")}
            </Button>
          ) : undefined
        }
        body={removed ? t("account.removed.body") : t("devices.localBody")}
        icon={removed ? <Unplug /> : <MonitorSmartphone />}
        title={removed ? t("join.removed.title") : t("devices.localTitle")}
      />
    );
  }

  const items = activeDevices(devices.data?.items ?? []);
  const isShared = sharedNames(items);

  function refreshAndNotify() {
    void devices.refresh();
    onChanged?.();
  }

  return (
    <section aria-labelledby="devices-title" className="grid gap-4">
      <div className="flex flex-wrap items-end justify-between gap-3">
        <div className="min-w-0">
          <h2 className="text-lg font-semibold text-ink" id="devices-title">
            {t("devices.title")}
          </h2>
          <p className="mt-0.5 text-base text-ink-muted">{t("devices.body")}</p>
        </div>
        <Button leadingIcon={<Plus />} onClick={() => setAdding(true)} variant="primary">
          {t("devices.add")}
        </Button>
      </div>

      {devices.isLoading && !devices.data ? <LoadingState /> : null}
      {devices.error && !devices.data ? (
        <ErrorState body={t("devices.loadFailed")} onRetry={() => void devices.refresh()} />
      ) : null}

      {items.length ? (
        <Card as="section" padding="none">
          <ul className="divide-y divide-line">
            {items.map((device) => (
              <DeviceRow
                client={client}
                device={device}
                key={device.id}
                onRemove={() => setRemoving(device)}
                onRenamed={() => void devices.refresh()}
                onReviewed={refreshAndNotify}
                showAdded={isShared(device.name)}
              />
            ))}
          </ul>
        </Card>
      ) : null}

      <AddDeviceDialog
        client={client}
        onAdded={refreshAndNotify}
        onOpenChange={setAdding}
        open={adding}
        pollIntervalMs={pairingPollIntervalMs}
      />

      {removing ? (
        <RemoveDeviceDialog
          client={client}
          device={removing}
          knownDevices={items}
          onClose={() => setRemoving(null)}
          onRemoved={(result) => {
            setRemoving(null);
            setRemoval(result);
            refreshAndNotify();
          }}
        />
      ) : null}

      <NewRecoveryKitDialog
        accountName={accountName}
        client={client}
        createdAt={vault?.created_at}
        onClose={() => setRemoval(null)}
        onConfirmed={() => {
          setRemoval(null);
          onChanged?.();
        }}
        removal={removal}
      />
    </section>
  );
}
