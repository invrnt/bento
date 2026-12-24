import { Send, Zap } from "lucide-react";
import { useRef, useState } from "react";
import type { ShareVersion, TelegramChat } from "../../api/telegram";
import { shareAssetToTelegram } from "../../api/telegram";
import { showToast } from "../../components/Toast";
import { formatMessage } from "../../lib/format";
import { chatTitle } from "./TelegramChatPicker";
import { telegramErrorMessage } from "./telegramErrors";

export type ShareFn = (
  assetId: string,
  chatId: number,
  caption?: string,
  version?: ShareVersion,
) => Promise<{ reused?: boolean; sent: boolean }>;

const defaultShare: ShareFn = (assetId, chatId, caption, version) =>
  shareAssetToTelegram(assetId, chatId, caption, version);

export type ShareToTelegram = {
  caption: string;
  chat: TelegramChat | null;
  error: string | null;
  /** Closes the dialog while a send is still going: the engine finishes it and a toast says how it went. */
  leave: () => void;
  send: () => Promise<void>;
  sending: boolean;
  setCaption: (caption: string) => void;
  setChat: (chat: TelegramChat | null) => void;
  setVersion: (version: ShareVersion) => void;
  version: ShareVersion;
};

/** Sends one file to the chosen chat with an optional caption; closes and confirms with a toast. */
export function useShareToTelegram(
  assetId: string,
  onClose: () => void,
  share: ShareFn = defaultShare,
): ShareToTelegram {
  const [chat, setChat] = useState<TelegramChat | null>(null);
  const [caption, setCaption] = useState("");
  const [version, setVersion] = useState<ShareVersion>("original");
  const [sending, setSending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const left = useRef(false);

  function leave() {
    left.current = true;
    onClose();
  }

  async function send() {
    if (!chat) {
      return;
    }

    setSending(true);
    setError(null);
    try {
      const result = await share(assetId, chat.id, caption.trim() || undefined, version);
      if (!left.current) {
        onClose();
      }
      const instant = result.reused === true;
      showToast({
        icon: instant ? <Zap /> : <Send />,
        message: formatMessage(instant ? "share.sentInstantly" : "share.sent", { chat: chatTitle(chat) }),
        tone: "success",
      });
    } catch (caught) {
      const message = telegramErrorMessage(caught);
      if (left.current) {
        showToast({
          message: formatMessage("share.failedAfterClose", { chat: chatTitle(chat), reason: message }),
          tone: "danger",
        });
        return;
      }
      setError(message);
      setSending(false);
    }
  }

  return { caption, chat, error, leave, send, sending, setCaption, setChat, setVersion, version };
}
