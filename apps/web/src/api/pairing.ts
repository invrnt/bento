import type { ApiClient } from "./client";
import { apiClient } from "./client";
import type { Override } from "./derive";
import type * as Api from "./generated/schema";
import type { ApiErrorBody, QrMatrix } from "./qr";

/** `PairingState` (backend `StrEnum`, serialized as `str`). */
export type PairingState =
  | "waiting"
  | "connected"
  | "awaiting_approval"
  | "approving"
  | "needs_telegram_login"
  | "bootstrapping"
  | "completed"
  | "rejected"
  | "failed"
  | "expired"
  | "cancelled";

/** What a Sync-channel guest shows next to the emojis. `devices_count` is the other device's unverified claim. */
export type PairingVault = Api.PairingVaultResponse;

/** `PairingResponse`; `error` uses the shared envelope and `qr`/`telegram_qr` the client's looser `QrMatrix`. */
export type Pairing = Override<
  Api.PairingResponse,
  {
    error: ApiErrorBody | null;
    qr: QrMatrix | null;
    role: "host" | "guest";
    state: PairingState;
    telegram_qr: QrMatrix | null;
    transport: "relay" | "telegram";
  }
>;

export type PairingRequest = Api.PairingRequestItem;

export const terminalPairingStates: ReadonlySet<PairingState> = new Set([
  "completed",
  "rejected",
  "failed",
  "expired",
  "cancelled",
]);

const path = (id: string, suffix = "") => `/pairing/${encodeURIComponent(id)}${suffix}`;

export function hostPairing(client: ApiClient = apiClient): Promise<Pairing> {
  return client.request<Pairing>("/pairing/host", { method: "POST" });
}

export function joinPairing(code: string, client: ApiClient = apiClient): Promise<Pairing> {
  const body: Api.PairingJoinRequest = { code };
  return client.request<Pairing>("/pairing/join", { body, method: "POST" });
}

/** New device shows a code (`bento://add…` QR) that an existing device scans from its in-app scanner. */
export function showPairingCode(client: ApiClient = apiClient): Promise<Pairing> {
  return client.request<Pairing>("/pairing/show-code", { method: "POST" });
}

/** Existing device joins the room a new device opened, with the code (or `bento://add` link) that it shows. */
export function addDeviceByCode(code: string, client: ApiClient = apiClient): Promise<Pairing> {
  const body: Api.PairingJoinRequest = { code };
  return client.request<Pairing>("/pairing/add-device", { body, method: "POST" });
}

/**
 * New device, "Sign in with my phone": the devices of the account with this phone number get a request; this device
 * shows the number to tap there once one of them answers.
 */
export function signInWithPhone(phone: string, client: ApiClient = apiClient): Promise<Pairing> {
  const body: Api.PairingPhoneRequest = { phone };
  return client.request<Pairing>("/pairing/phone", { body, method: "POST" });
}

export function requestPairingViaTelegram(client: ApiClient = apiClient): Promise<Pairing> {
  return client.request<Pairing>("/pairing/request", { method: "POST" });
}

export function getPairing(id: string, client: ApiClient = apiClient): Promise<Pairing> {
  return client.request<Pairing>(path(id));
}

export function approvePairing(id: string, client: ApiClient = apiClient): Promise<Pairing> {
  return client.request<Pairing>(path(id, "/approve"), { method: "POST" });
}

/** Sync-channel guest: the emojis match the other device, so accept its access (relay guests never confirm). */
export function confirmPairing(id: string, client: ApiClient = apiClient): Promise<Pairing> {
  return client.request<Pairing>(path(id, "/confirm"), { method: "POST" });
}

/**
 * A guest of the Sync-channel fallback must confirm itself before it accepts any access: with emojis, once they are
 * shown; with a number, once the other device approved ("was it you?").
 */
export function needsGuestConfirmation(pairing: Pairing): boolean {
  return (
    pairing.role === "guest" &&
    pairing.transport === "telegram" &&
    pairing.state === "awaiting_approval" &&
    pairing.sas !== null &&
    (pairing.number === null || pairing.number === undefined || pairing.host_approved === true)
  );
}

/** A Sync-channel guest that shows a number for the person to tap on the other device. */
export function showsGuestNumber(pairing: Pairing): pairing is Pairing & { number: number } {
  return (
    pairing.role === "guest" &&
    (pairing.transport === "telegram" || pairing.via_phone === true) &&
    pairing.state === "awaiting_approval" &&
    typeof pairing.number === "number"
  );
}

export function rejectPairing(id: string, client: ApiClient = apiClient): Promise<Pairing> {
  return client.request<Pairing>(path(id, "/reject"), { method: "POST" });
}

export function cancelPairing(id: string, client: ApiClient = apiClient): Promise<Pairing> {
  return client.request<Pairing>(path(id), { method: "DELETE" });
}

export function listPairingRequests(client: ApiClient = apiClient): Promise<{ items: PairingRequest[] }> {
  return client.request<{ items: PairingRequest[] }>("/pairing/requests");
}

export function reviewPairingRequest(id: string, client: ApiClient = apiClient): Promise<Pairing> {
  return client.request<Pairing>(`/pairing/requests/${encodeURIComponent(id)}/review`, { method: "POST" });
}

/** `number`: the one the person picked when the review shows `number_choices` (a wrong one refuses the request). */
export function approvePairingRequest(id: string, client: ApiClient = apiClient, number?: number): Promise<Pairing> {
  const body: Api.PairingApproveRequest | undefined = number === undefined ? undefined : { number };
  return client.request<Pairing>(`/pairing/requests/${encodeURIComponent(id)}/approve`, { body, method: "POST" });
}

export function rejectPairingRequest(id: string, client: ApiClient = apiClient): Promise<Pairing> {
  return client.request<Pairing>(`/pairing/requests/${encodeURIComponent(id)}/reject`, { method: "POST" });
}
