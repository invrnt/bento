import type { ApiClient } from "./client";
import { apiClient } from "./client";
import type { Narrow } from "./derive";
import type * as Api from "./generated/schema";

/** `TelegramChatResponse` with the backend's `TelegramChatKind` narrowed. */
export type TelegramChat = Narrow<Api.TelegramChatResponse, { kind: "saved" | "user" | "group" | "channel" }>;

export type TelegramMediaKind = "photo" | "video" | "audio" | "document";

export type TelegramMediaItem = Narrow<Api.TelegramMediaResponse, { kind: TelegramMediaKind }>;

export type TelegramMediaPage = Narrow<Api.TelegramMediaPageResponse, { items: TelegramMediaItem[] }>;

export type TelegramImportRequest = Api.bento__interfaces__http__routes_telegram__ImportRequest;

export function listTelegramChats(
  params: { limit?: number; query?: string } = {},
  client: ApiClient = apiClient,
): Promise<{ items: TelegramChat[] }> {
  return client.request<{ items: TelegramChat[] }>("/telegram/chats", { query: params });
}

export function shareAssetToTelegram(
  assetId: string,
  chatId: number,
  caption?: string,
  client: ApiClient = apiClient,
): Promise<Api.ShareResponse> {
  const body: Api.ShareRequest = caption ? { caption, chat_id: chatId } : { chat_id: chatId };
  return client.request<Api.ShareResponse>(`/assets/${encodeURIComponent(assetId)}/share/telegram`, {
    body,
    method: "POST",
  });
}

export function listTelegramMedia(
  params: { chat_id: number; cursor?: string | null; kind?: TelegramMediaKind | "all" },
  client: ApiClient = apiClient,
): Promise<TelegramMediaPage> {
  return client.request<TelegramMediaPage>("/telegram/import/media", {
    query: params,
  });
}

export function importFromTelegram(
  request: TelegramImportRequest,
  client: ApiClient = apiClient,
): Promise<Api.ImportResponse> {
  return client.request<Api.ImportResponse>("/telegram/import", { body: request, method: "POST" });
}

export function assetContentPath(assetId: string): string {
  return `/api/assets/${encodeURIComponent(assetId)}/content`;
}
