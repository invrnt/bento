import type { ApiClient } from "./client";
import { apiClient } from "./client";
import type { Narrow, Override } from "./derive";
import type * as Api from "./generated/schema";
import type { QrMatrix } from "./qr";

/**
 * `DevicePlatform` as the desktop renders it. The backend enum also has `android`, which is missing here, so an
 * Android device reaches the UI with a value outside this union.
 */
export type DevicePlatform = "linux" | "macos" | "windows" | "other";

/**
 * `DeviceResponse`. `first_seen_at`: when this device first learned about it (null when added here, e.g. as pairing
 * host); `introduced_by`: the device whose sync data introduced it; `needs_review`: active, first seen through sync
 * and not acknowledged yet ("Nuevo").
 */
export type Device = Narrow<Api.DeviceResponse, { platform: DevicePlatform }>;

/**
 * `DeviceRemovalResponse`; `removed_device_ids` lists the removed device first, then every excluded one.
 * `recovery_qr` uses the client's looser `QrMatrix` and is optional for fixtures.
 */
export type DeviceRemoval = Override<Api.DeviceRemovalResponse, { device: Device; recovery_qr?: QrMatrix }>;

/** `recipients`: active devices that would receive the new keys, this device first. */
export type RemovalPreview = Narrow<Api.DeviceRemovalPreviewResponse, { recipients: Device[] }>;

/** A removal step, in order: new keys, their grants to the devices that keep access, then the new recovery kit. */
export type RemovalStep = "keys" | "grants" | "recovery_kit";

/** `DeviceRemovalProgressResponse` with its string enums narrowed. */
export type RemovalProgress = Narrow<
  Api.DeviceRemovalProgressResponse,
  { state: "running" | "done" | "failed"; step: RemovalStep; steps: RemovalStep[] }
>;

/** `DeviceRemovalStatusResponse`: the last removal of the engine process, step by step (never the recovery code). */
export type RemovalStatus = Narrow<Api.DeviceRemovalStatusResponse, { removal: RemovalProgress | null }>;

export function listDevices(client: ApiClient = apiClient): Promise<{ items: Device[] }> {
  // `DevicesResponse` with the narrowed `Device`.
  return client.request<{ items: Device[] }>("/devices");
}

export function renameDevice(id: string, name: string, client: ApiClient = apiClient): Promise<Device> {
  const body: Api.DeviceRenameRequest = { name };
  return client.request<Device>(`/devices/${encodeURIComponent(id)}`, { body, method: "PATCH" });
}

export function getRemovalPreview(id: string, client: ApiClient = apiClient): Promise<RemovalPreview> {
  return client.request<RemovalPreview>(`/devices/${encodeURIComponent(id)}/removal-preview`);
}

/** Removes `id`; `excludeDeviceIds` are removed too and get no share of the new keys. */
export function removeDevice(
  id: string,
  excludeDeviceIds: readonly string[] = [],
  client: ApiClient = apiClient,
): Promise<DeviceRemoval> {
  return client.request<DeviceRemoval>(`/devices/${encodeURIComponent(id)}`, {
    ...(excludeDeviceIds.length ? { body: { exclude_device_ids: [...excludeDeviceIds] } } : {}),
    method: "DELETE",
  });
}

/** Which step the running removal is on (`DELETE /devices/{id}` answers only once it is done). */
export function getRemovalStatus(client: ApiClient = apiClient): Promise<RemovalStatus> {
  return client.request<RemovalStatus>("/devices/removal");
}

/** "Es mío": the person reviewed a device first seen through sync. */
export function acknowledgeDevice(id: string, client: ApiClient = apiClient): Promise<Device> {
  return client.request<Device>(`/devices/${encodeURIComponent(id)}/acknowledge`, { method: "POST" });
}
