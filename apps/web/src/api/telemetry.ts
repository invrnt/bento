import type { ApiClient } from "./client";
import { apiClient } from "./client";
import type * as Api from "./generated/schema";

/** Usage statistics: the level, why it is set, and the batches sent in the last 30 days (newest first). */
export type TelemetryStatus = Api.TelemetryResponse;
export type TelemetryLevel = Api.TelemetryLevelRequest["level"];

export function getTelemetry(client: ApiClient = apiClient): Promise<TelemetryStatus> {
  return client.request<TelemetryStatus>("/telemetry");
}

export function setTelemetryLevel(level: TelemetryLevel, client: ApiClient = apiClient): Promise<TelemetryStatus> {
  const body: Api.TelemetryLevelRequest = { level };
  return client.request<TelemetryStatus>("/telemetry", { body, method: "PUT" });
}

/** A new pseudonym from the next delivery on. */
export function resetTelemetry(client: ApiClient = apiClient): Promise<TelemetryStatus> {
  return client.request<TelemetryStatus>("/telemetry/reset", { method: "POST" });
}

/** Asks the server to delete everything sent under this and recent pseudonyms. */
export function forgetTelemetry(client: ApiClient = apiClient): Promise<TelemetryStatus> {
  return client.request<TelemetryStatus>("/telemetry/forget", { method: "POST" });
}
