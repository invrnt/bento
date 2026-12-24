import { Import } from "lucide-react";
import { useMemo, useState } from "react";
import type { TelegramChat, TelegramMediaItem } from "../../api/telegram";
import { showToast } from "../../components/Toast";
import { t } from "../../i18n/dictionary";
import { formatPlural } from "../../lib/format";
import { appRoutes } from "../activity/activityModel";
import { activityStore } from "../activity/activityStore";
import { telegramErrorMessage } from "../share/telegramErrors";
import { useSpaceApis } from "../spaces/SpaceContext";
import type { ListMedia, MediaFilter } from "./useTelegramMedia";
import { useTelegramMedia } from "./useTelegramMedia";

export type ImportRequest = { all?: boolean; chat_id: number; message_ids?: number[] };

export type ImportMedia = (request: ImportRequest) => Promise<{ job_id: string; queued: number }>;

/** The whole chat, or the chosen messages in the order they were listed. */
export function importRequest(chatId: number, wholeChat: boolean, messageIds: number[]): ImportRequest {
  return wholeChat ? { all: true, chat_id: chatId } : { chat_id: chatId, message_ids: messageIds };
}

/** Message ids of the selected items, in list order. */
export function selectedMessageIds(items: readonly TelegramMediaItem[], selected: ReadonlySet<number>): number[] {
  return items.filter((item) => selected.has(item.message_id)).map((item) => item.message_id);
}

export type TelegramImport = {
  allLoadedSelected: boolean;
  backToChats: () => void;
  canSelectWholeChat: boolean;
  changeKind: (next: MediaFilter) => void;
  chat: TelegramChat | null;
  error: string | null;
  kind: MediaFilter;
  media: ReturnType<typeof useTelegramMedia>;
  selected: Set<number>;
  selectedCount: number;
  setChat: (chat: TelegramChat | null) => void;
  setStep: (step: "chat" | "media") => void;
  step: "chat" | "media";
  submit: () => Promise<void>;
  submitting: boolean;
  toggle: (item: TelegramMediaItem) => void;
  toggleAll: () => void;
  toggleWholeChat: () => void;
  wholeChat: boolean;
};

/** Chat → media selection and the background import it queues. */
export function useTelegramImport({
  importMedia: givenImport,
  listMedia,
  onClose,
  onNavigate,
}: {
  importMedia?: ImportMedia;
  listMedia?: ListMedia;
  onClose: () => void;
  onNavigate: (href: string) => void;
}): TelegramImport {
  const spaceApis = useSpaceApis();
  const importMedia = givenImport ?? spaceApis.importFromTelegram;
  const [step, setStep] = useState<"chat" | "media">("chat");
  const [chat, setChat] = useState<TelegramChat | null>(null);
  const [kind, setKind] = useState<MediaFilter>("all");
  const [selected, setSelected] = useState<Set<number>>(new Set());
  const [wholeChat, setWholeChat] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const media = useTelegramMedia(step === "media" && chat ? chat.id : null, kind, listMedia);

  const selectedCount = useMemo(
    () => media.items.filter((item) => selected.has(item.message_id)).length,
    [media.items, selected],
  );
  const allLoadedSelected = media.items.length > 0 && selectedCount === media.items.length;
  const canSelectWholeChat = allLoadedSelected && Boolean(media.nextCursor) && kind === "all";

  function changeKind(next: MediaFilter) {
    setKind(next);
    setSelected(new Set());
    setWholeChat(false);
  }

  function toggle(item: TelegramMediaItem) {
    setWholeChat(false);
    setSelected((current) => {
      const next = new Set(current);
      if (next.has(item.message_id)) {
        next.delete(item.message_id);
      } else {
        next.add(item.message_id);
      }
      return next;
    });
  }

  function toggleAll() {
    setWholeChat(false);
    setSelected(allLoadedSelected ? new Set() : new Set(media.items.map((item) => item.message_id)));
  }

  function backToChats() {
    setStep("chat");
    setSelected(new Set());
    setWholeChat(false);
  }

  function toggleWholeChat() {
    if (wholeChat) {
      setSelected(new Set());
    }
    setWholeChat(!wholeChat);
  }

  async function submit() {
    if (!chat || (!wholeChat && selectedCount === 0)) {
      return;
    }

    setSubmitting(true);
    setError(null);
    const messageIds = selectedMessageIds(media.items, selected);
    try {
      const result = await importMedia(importRequest(chat.id, wholeChat, messageIds));
      onClose();
      void activityStore.refresh();
      showToast({
        action: { label: t("import.viewProgress"), onAction: () => onNavigate(appRoutes.activity) },
        icon: <Import />,
        message: formatPlural(result.queued ?? messageIds.length, {
          one: "import.started.one",
          other: "import.started.other",
        }),
        tone: "success",
      });
    } catch (caught) {
      setError(telegramErrorMessage(caught));
      setSubmitting(false);
    }
  }

  return {
    allLoadedSelected,
    backToChats,
    canSelectWholeChat,
    changeKind,
    chat,
    error,
    kind,
    media,
    selected,
    selectedCount,
    setChat,
    setStep,
    step,
    submit,
    submitting,
    toggle,
    toggleAll,
    toggleWholeChat,
    wholeChat,
  };
}
