import type { ApiClient } from "./client";
import { apiClient } from "./client";
import type { Narrow, Override } from "./derive";
import type * as Api from "./generated/schema";
import type { QrMatrix } from "./qr";

/** `VaultState` (backend `StrEnum`, serialized as `str`). */
export type VaultState = "local_only" | "signed_out" | "no_vault" | "locked" | "bootstrapping" | "ready";

/**
 * `VaultStatusResponse` without the `creation` progress. `reason` is only set with `locked` (`device_removed`: another
 * device removed this one; the local library stays) or `signed_out`. `recovery_kit_stale`: the saved kit wraps an
 * older key epoch and no longer opens the cloud, so a new one is needed.
 */
export type VaultStatus = Narrow<Omit<Api.VaultStatusResponse, "creation">, { state: VaultState }>;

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

/** `recovery_qr` uses the client's looser `QrMatrix` and is optional for fixtures. */
export type CreatedVault = Override<Api.CreatedVaultResponse, { recovery_qr?: QrMatrix; vault: VaultStatus }>;

export type RecoveryCode = Override<Api.RecoveryCodeResponse, { recovery_qr?: QrMatrix }>;

export function getVault(client: ApiClient = apiClient, signal?: AbortSignal): Promise<VaultStatus> {
  return client.request<VaultStatus>("/vault", signal ? { signal } : {});
}

export function createVault(client: ApiClient = apiClient): Promise<CreatedVault> {
  return client.request<CreatedVault>("/vault", { method: "POST" });
}

export function unlockVault(recoveryCode: string, client: ApiClient = apiClient): Promise<VaultStatus> {
  const body: Api.RecoveryCodeRequest = { recovery_code: recoveryCode };
  return client.request<VaultStatus>("/vault/unlock", { body, method: "POST" });
}

export function rotateRecoveryCode(client: ApiClient = apiClient): Promise<RecoveryCode> {
  return client.request<RecoveryCode>("/vault/recovery-code", { method: "POST" });
}

/** Marks the kit as saved; the engine checks that the whole code opens the current kit. */
export function confirmRecoveryKit(recoveryCode: string, client: ApiClient = apiClient): Promise<VaultStatus> {
  const body: Api.RecoveryCodeRequest = { recovery_code: recoveryCode };
  return client.request<VaultStatus>("/vault/recovery-code/confirm", { body, method: "POST" });
}

export function verifyRecoveryCode(recoveryCode: string, client: ApiClient = apiClient): Promise<Api.VerifyResponse> {
  const body: Api.RecoveryCodeRequest = { recovery_code: recoveryCode };
  return client.request<Api.VerifyResponse>("/vault/recovery-code/verify", { body, method: "POST" });
}
