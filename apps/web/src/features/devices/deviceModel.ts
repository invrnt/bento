import type { Device, DeviceRemoval, RemovalStep } from "../../api/devices";
import type { VaultStatus } from "../../api/vault";

/** The device belongs to a cloud vault (ready or still downloading it): devices, backup and the kit apply. */
export function hasCloudVault(vault: Pick<VaultStatus, "state"> | null | undefined): boolean {
  return vault?.state === "ready" || vault?.state === "bootstrapping";
}

/** Another device joined and nobody here has confirmed it yet; this device never needs a review. */
export function needsReview(device: Device): boolean {
  return Boolean(device.needs_review) && !device.current;
}

/** This device, then the ones waiting for a review, then the most recently seen. */
export function sortDevices(devices: Device[]): Device[] {
  return [...devices].sort((left, right) => {
    if (left.current !== right.current) return left.current ? -1 : 1;
    if (Boolean(left.needs_review) !== Boolean(right.needs_review)) return left.needs_review ? -1 : 1;
    return (right.last_seen_at ?? "").localeCompare(left.last_seen_at ?? "");
  });
}

/** Active devices only (removed ones stay in the API history), in display order. */
export function activeDevices(devices: Device[]): Device[] {
  return sortDevices(devices.filter((device) => !device.removed_at));
}

/** This device (always keeps access) first, then the ones waiting for a review, then the rest. */
export function orderRecipients(recipients: Device[]): Device[] {
  const rank = (device: Device) => (device.current ? 0 : needsReview(device) ? 1 : 2);
  return [...recipients].sort((left, right) => rank(left) - rank(right));
}

/** The devices that receive the new key when `removedId` is removed, excluding the removed one itself. */
export function removalRecipients(recipients: Device[], removedId: string): Device[] {
  return orderRecipients(recipients.filter((recipient) => recipient.id !== removedId && !recipient.removed_at));
}

/** Only devices still offered by the preview can be excluded; this device always keeps access. */
export function excludedRecipientIds(recipients: Device[], unticked: ReadonlySet<string>): string[] {
  return recipients
    .filter((recipient) => !recipient.current && unticked.has(recipient.id))
    .map((recipient) => recipient.id);
}

/** How many devices a removal took out besides the one the person chose. */
export function alsoRemovedCount(removal: DeviceRemoval | null): number {
  if (!removal) return 0;
  return (removal.removed_device_ids ?? []).filter((id) => id !== removal.device.id).length;
}

/** The name to save after an inline edit, or `null` when nothing would change. */
export function renamedName(draft: string, current: string): string | null {
  const trimmed = draft.trim();
  return trimmed && trimmed !== current ? trimmed : null;
}

/** Ticks or unticks a device in the "keep access" list without mutating the previous set. */
export function toggleKept(unticked: ReadonlySet<string>, id: string, keep: boolean): ReadonlySet<string> {
  const next = new Set(unticked);
  if (keep) next.delete(id);
  else next.add(id);
  return next;
}

/** The devices a removal can also take out: every recipient but this one (it always keeps access). */
export function otherDevices(recipients: Device[]): Device[] {
  return recipients.filter((recipient) => !recipient.current);
}

/** The steps of a removal, in the order the engine runs them. */
export const REMOVAL_STEPS: readonly RemovalStep[] = ["keys", "grants", "recovery_kit"];

/** Whether `step` is done, running or still to come while the removal is on `current`. */
export function removalStepState(step: RemovalStep, current: RemovalStep): "done" | "running" | "pending" {
  const order = REMOVAL_STEPS.indexOf(step) - REMOVAL_STEPS.indexOf(current);
  return order < 0 ? "done" : order === 0 ? "running" : "pending";
}
