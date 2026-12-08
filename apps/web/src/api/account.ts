import type { ApiClient } from "./client";
import { apiClient } from "./client";
import type { Override } from "./derive";
import type * as Api from "./generated/schema";
import type { ApiErrorBody, QrMatrix } from "./qr";

/** `LoginStep` (backend `StrEnum`, serialized as `str`). */
export type LoginStep = "signed_out" | "qr_pending" | "code_required" | "password_required" | "authorized" | "failed";

export type TelegramAccount = Api.TelegramAccountResponse;

// `error` and `qr` use the client's looser envelopes (optional `details` / `logo_modules`); `step` is narrowed.
export type AccountStatus = Override<
  Pick<Api.AccountStatusResponse, "account" | "error" | "password_hint" | "qr" | "qr_expires_at" | "qr_url" | "step">,
  { error: ApiErrorBody | null; qr: QrMatrix | null; step: LoginStep }
>;

export function getAccount(client: ApiClient = apiClient): Promise<AccountStatus> {
  return client.request<AccountStatus>("/account");
}

export function startQrLogin(client: ApiClient = apiClient): Promise<AccountStatus> {
  return client.request<AccountStatus>("/account/login/qr", { method: "POST" });
}

export function startPhoneLogin(phone: string, client: ApiClient = apiClient): Promise<AccountStatus> {
  return client.request<AccountStatus>("/account/login/phone", { body: { phone }, method: "POST" });
}

export function submitLoginCode(code: string, client: ApiClient = apiClient): Promise<AccountStatus> {
  return client.request<AccountStatus>("/account/login/code", { body: { code }, method: "POST" });
}

export function submitLoginPassword(password: string, client: ApiClient = apiClient): Promise<AccountStatus> {
  return client.request<AccountStatus>("/account/login/password", { body: { password }, method: "POST" });
}

export function logout(client: ApiClient = apiClient): Promise<AccountStatus> {
  return client.request<AccountStatus>("/account/logout", { method: "POST" });
}

export const accountAvatarPath = "/api/account/avatar";
