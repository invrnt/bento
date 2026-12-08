import { LockOpen, Send } from "lucide-react";
import { Button } from "../../components/Button";
import { Callout } from "../../components/Callout";
import { Dialog } from "../../components/Dialog";
import { Input } from "../../components/Input";
import { t } from "../../i18n/dictionary";
import { TelegramChatPicker } from "./TelegramChatPicker";
import type { ShareFn } from "./useShareToTelegram";
import { useShareToTelegram } from "./useShareToTelegram";
import type { ListChats } from "./useTelegramChats";

export type ShareTarget = { id: string; name: string };

export type ShareApi = {
  listChats?: ListChats;
  share?: ShareFn;
};

export type ShareToTelegramDialogProps = {
  api?: ShareApi;
  onClose: () => void;
  /** The file to send; `null` keeps the dialog closed. */
  target: ShareTarget | null;
};

/** Sends a plaintext copy of one file to a Telegram chat, saying so before it happens. */
export function ShareToTelegramDialog({ api, onClose, target }: ShareToTelegramDialogProps) {
  if (!target) {
    return null;
  }

  return <ShareDialogBody api={api} key={target.id} onClose={onClose} target={target} />;
}

function ShareDialogBody({ api = {}, onClose, target }: { api?: ShareApi; onClose: () => void; target: ShareTarget }) {
  const { caption, chat, error, send, sending, setCaption, setChat } = useShareToTelegram(
    target.id,
    onClose,
    api.share,
  );

  return (
    <Dialog
      actions={
        <>
          <Button onClick={onClose} variant="ghost">
            {t("share.cancel")}
          </Button>
          <Button
            disabled={!chat}
            form="share-telegram-form"
            leadingIcon={<Send />}
            loading={sending}
            type="submit"
            variant="primary"
          >
            {t("share.send")}
          </Button>
        </>
      }
      description={target.name}
      icon={<Send />}
      onOpenChange={(open) => {
        if (!open && !sending) {
          onClose();
        }
      }}
      open
      title={t("share.title")}
    >
      <div className="grid gap-4">
        <TelegramChatPicker listChats={api.listChats} onSelect={setChat} selectedId={chat?.id ?? null} />
        {/* Only the caption submits on Enter; Enter in the chat search must not send. */}
        <form
          id="share-telegram-form"
          onSubmit={(event) => {
            event.preventDefault();
            void send();
          }}
        >
          <Input
            label={t("share.caption.label")}
            maxLength={1024}
            onChange={(event) => setCaption(event.currentTarget.value)}
            placeholder={t("share.caption.placeholder")}
            value={caption}
          />
        </form>
        <Callout icon={<LockOpen />} tone="info">
          {t("share.plaintextNotice")}
        </Callout>
        {error ? (
          <Callout role="alert" tone="danger">
            {error}
          </Callout>
        ) : null}
      </div>
    </Dialog>
  );
}
