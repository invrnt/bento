import { Send } from "lucide-react";
import { useState } from "react";
import type { TelegramChat } from "../../api/telegram";
import { shareAssetToTelegram } from "../../api/telegram";
import { showToast } from "../../components/Toast";
import { formatMessage } from "../../lib/format";
import { chatTitle } from "./TelegramChatPicker";
import { telegramErrorMessage } from "./telegramErrors";

export type ShareFn = (assetId: string, chatId: number, caption?: string) => Promise<unknown>;

const defaultShare: ShareFn = (assetId, chatId, caption) => shareAssetToTelegram(assetId, chatId, caption);

export type ShareToTelegram = {
  caption: string;
  chat: TelegramChat | null;
  error: string | null;
  send: () => Promise<void>;
  sending: boolean;
  setCaption: (caption: string) => void;
  setChat: (chat: TelegramChat | null) => void;
};

/** Sends one file to the chosen chat with an optional caption; closes and confirms with a toast. */
export function useShareToTelegram(
  assetId: string,
  onClose: () => void,
  share: ShareFn = defaultShare,
): ShareToTelegram {
  const [chat, setChat] = useState<TelegramChat | null>(null);
  const [caption, setCaption] = useState("");
  const [sending, setSending] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function send() {
    if (!chat) {
      return;
    }

    setSending(true);
    setError(null);
    try {
      await share(assetId, chat.id, caption.trim() || undefined);
      onClose();
      showToast({ icon: <Send />, message: formatMessage("share.sent", { chat: chatTitle(chat) }), tone: "success" });
    } catch (caught) {
      setError(telegramErrorMessage(caught));
      setSending(false);
    }
  }

  return { caption, chat, error, send, sending, setCaption, setChat };
}
