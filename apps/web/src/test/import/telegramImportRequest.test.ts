import { describe, expect, it } from "vitest";
import type { TelegramMediaItem } from "../../api/telegram";
import { importRequest, selectedMessageIds } from "../../features/import/useTelegramImport";

function media(messageId: number): TelegramMediaItem {
  return {
    date: "2026-06-20T10:00:00Z",
    filename: `${messageId}.jpg`,
    kind: "photo",
    message_id: messageId,
    size_bytes: 1,
  };
}

describe("Telegram import request", () => {
  it("keeps the selected messages in list order", () => {
    expect(selectedMessageIds([media(3), media(1), media(2)], new Set([2, 3]))).toEqual([3, 2]);
  });

  it("asks for the whole chat or just the chosen messages", () => {
    expect(importRequest(42, true, [1, 2])).toEqual({ all: true, chat_id: 42 });
    expect(importRequest(42, false, [1, 2])).toEqual({ chat_id: 42, message_ids: [1, 2] });
  });
});
