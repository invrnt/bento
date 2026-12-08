import type { Loose } from "./derive";
import type * as Api from "./generated/schema";

/**
 * QR modules as rows of "0"/"1" (backend `QrMatrix`). `logo_modules` is optional because codes built on the client or
 * by older backends omit it (0 or absent = no logo).
 */
export type QrMatrix = Loose<Api.QrMatrix, "logo_modules">;

/**
 * The backend's error envelope (`ErrorBody`). `details` is optional because the pairing (`PairingErrorResponse`) and
 * client-side fallback errors carry none.
 */
export type ApiErrorBody = Loose<Api.ErrorBody, "details">;
