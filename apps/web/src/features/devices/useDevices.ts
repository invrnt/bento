import { useEffect, useState } from "react";
import type { ApiClient } from "../../api/client";
import type { Device, DeviceRemoval, RemovalPreview, RemovalStep } from "../../api/devices";
import {
  acknowledgeDevice,
  getRemovalPreview,
  getRemovalStatus,
  listDevices,
  removeDevice,
  renameDevice,
} from "../../api/devices";
import type { PolledResource } from "../../lib/usePolledResource";
import { usePolledResource } from "../../lib/usePolledResource";
import { errorCode } from "../onboarding/apiErrors";
import { excludedRecipientIds, removalRecipients, renamedName, toggleKept } from "./deviceModel";

/** The vault's devices; nothing is requested while this device is not in a cloud vault. */
export function useDeviceList(client: ApiClient, cloud: boolean): PolledResource<{ items: Device[] }> {
  return usePolledResource(
    () => (cloud ? listDevices(client) : Promise.resolve({ items: [] as Device[] })),
    null,
    cloud,
  );
}

export type DeviceRename = {
  cancel: () => void;
  editing: boolean;
  failed: boolean;
  name: string;
  save: () => Promise<void>;
  saving: boolean;
  setName: (name: string) => void;
  startEditing: () => void;
};

/** Inline rename: an unchanged or blank name just closes the editor. */
export function useDeviceRename(client: ApiClient, device: Device, onRenamed: () => void): DeviceRename {
  const [editing, setEditing] = useState(false);
  const [name, setName] = useState(device.name);
  const [saving, setSaving] = useState(false);
  const [failed, setFailed] = useState(false);

  async function save() {
    const next = renamedName(name, device.name);
    if (next === null) {
      setEditing(false);
      return;
    }
    setSaving(true);
    setFailed(false);
    try {
      await renameDevice(device.id, next, client);
      setEditing(false);
      onRenamed();
    } catch {
      setFailed(true);
    } finally {
      setSaving(false);
    }
  }

  function cancel() {
    setName(device.name);
    setEditing(false);
    setFailed(false);
  }

  return { cancel, editing, failed, name, save, saving, setName, startEditing: () => setEditing(true) };
}

export type DeviceReview = { acknowledge: () => Promise<void>; acknowledging: boolean; failed: boolean };

/** "Es mío": confirms a new device that joined the vault. */
export function useDeviceReview(client: ApiClient, device: Device, onReviewed: () => void): DeviceReview {
  const [acknowledging, setAcknowledging] = useState(false);
  const [failed, setFailed] = useState(false);

  async function acknowledge() {
    setAcknowledging(true);
    setFailed(false);
    try {
      await acknowledgeDevice(device.id, client);
      onReviewed();
    } catch {
      setFailed(true);
    } finally {
      setAcknowledging(false);
    }
  }

  return { acknowledge, acknowledging, failed };
}

export type RemovalProblem = "failed" | "exclusionInvalid";

export type DeviceRemovalFlow = {
  busy: boolean;
  excluded: string[];
  loadingPreview: boolean;
  preview: PolledResource<RemovalPreview>;
  problem: RemovalProblem | null;
  recipients: Device[];
  remove: () => Promise<void>;
  /** The step the running removal is on (`keys` until the engine reports one). */
  step: RemovalStep;
  toggle: (id: string, keep: boolean) => void;
  unticked: ReadonlySet<string>;
};

/** Removing a device: who keeps access to the new key (the preview), which ones to drop too, then the removal. */
export function useDeviceRemoval(
  client: ApiClient,
  device: Device,
  onRemoved: (removal: DeviceRemoval) => void,
): DeviceRemovalFlow {
  const preview = usePolledResource(() => getRemovalPreview(device.id, client), null, device.id);
  const [unticked, setUnticked] = useState<ReadonlySet<string>>(() => new Set());
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<RemovalProblem | null>(null);
  const step = useRemovalStep(client, device.id, busy);
  const recipients = removalRecipients(preview.data?.recipients ?? [], device.id);
  const excluded = excludedRecipientIds(recipients, unticked);

  function toggle(id: string, keep: boolean) {
    setProblem(null);
    setUnticked((current) => toggleKept(current, id, keep));
  }

  async function remove() {
    setBusy(true);
    setProblem(null);
    try {
      onRemoved(await removeDevice(device.id, excluded, client));
    } catch (caught) {
      if (errorCode(caught) === "device_exclusion_invalid") {
        setProblem("exclusionInvalid");
        void preview.refresh();
      } else {
        setProblem("failed");
      }
      setBusy(false);
    }
  }

  return {
    busy,
    excluded,
    loadingPreview: preview.isLoading && !preview.data,
    preview,
    problem,
    recipients,
    remove,
    step,
    toggle,
    unticked,
  };
}

export const REMOVAL_STEP_POLL_MS = 800;

/** Polls `GET /devices/removal` while `active`; a failed poll just keeps the last known step. */
export function useRemovalStep(
  client: ApiClient,
  deviceId: string,
  active: boolean,
  intervalMs = REMOVAL_STEP_POLL_MS,
): RemovalStep {
  const [step, setStep] = useState<RemovalStep>("keys");

  useEffect(() => {
    if (!active) {
      setStep("keys");
      return;
    }
    let cancelled = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    async function tick() {
      try {
        const { removal } = await getRemovalStatus(client);
        if (!cancelled && removal?.device_id === deviceId && removal.state === "running") setStep(removal.step);
      } catch {
        // Keep the last step: the removal itself reports failures.
      }
      if (!cancelled) timer = setTimeout(() => void tick(), intervalMs);
    }
    void tick();
    return () => {
      cancelled = true;
      if (timer) clearTimeout(timer);
    };
  }, [active, client, deviceId, intervalMs]);

  return step;
}
