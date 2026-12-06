import type { ApiClient } from "./client";
import { apiClient } from "./client";
import type { QrMatrix } from "./qr";

export type VaultState = "local_only" | "signed_out" | "no_vault" | "locked" | "bootstrapping" | "ready";

export type VaultStatus = {
  created_at: string | null;
  devices_count: number;
  other_vaults: number;
  /** Only with `locked`: `device_removed` means another device removed this one (the local library stays). */
  reason: string | null;
  recovery_kit_saved: boolean;
  /** The saved kit wraps an older key epoch and no longer opens the cloud: generate a new one. */
  recovery_kit_stale: boolean;
  state: VaultState;
  usage: { bytes: number; files: number };
  vault_id: string | null;
};

/** Another device removed this one from the cloud: show the calm "join again" screen. */
export function isRemovedDevice(vault: Pick<VaultStatus, "reason" | "state"> | null | undefined): boolean {
  return vault?.state === "locked" && vault.reason === "device_removed";
}

export type ReconnectReason = "session_closed" | "device_removed";

/** A signed-out device that was attached to a cloud before: offer to reconnect, not the first-run welcome. */
export function reconnectReason(
  vault: Pick<VaultStatus, "reason" | "state"> | null | undefined,
): ReconnectReason | null {
  if (vault?.state !== "signed_out") return null;
  return vault.reason === "session_closed" || vault.reason === "device_removed" ? vault.reason : null;
}

export type CreatedVault = { recovery_code: string; recovery_qr?: QrMatrix; vault: VaultStatus };

export function getVault(client: ApiClient = apiClient, signal?: AbortSignal): Promise<VaultStatus> {
  return client.request<VaultStatus>("/vault", signal ? { signal } : {});
}

export function createVault(client: ApiClient = apiClient): Promise<CreatedVault> {
  return client.request<CreatedVault>("/vault", { method: "POST" });
}

export function unlockVault(recoveryCode: string, client: ApiClient = apiClient): Promise<VaultStatus> {
  return client.request<VaultStatus>("/vault/unlock", { body: { recovery_code: recoveryCode }, method: "POST" });
}

export function rotateRecoveryCode(
  client: ApiClient = apiClient,
): Promise<{ recovery_code: string; recovery_qr?: QrMatrix }> {
  return client.request<{ recovery_code: string; recovery_qr?: QrMatrix }>("/vault/recovery-code", { method: "POST" });
}

export function confirmRecoveryKit(lastGroup: string, client: ApiClient = apiClient): Promise<VaultStatus> {
  return client.request<VaultStatus>("/vault/recovery-code/confirm", {
    body: { last_group: lastGroup },
    method: "POST",
  });
}

export function verifyRecoveryCode(recoveryCode: string, client: ApiClient = apiClient): Promise<{ valid: boolean }> {
  return client.request<{ valid: boolean }>("/vault/recovery-code/verify", {
    body: { recovery_code: recoveryCode },
    method: "POST",
  });
}
