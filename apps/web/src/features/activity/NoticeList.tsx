import {
  Check,
  Clock,
  CloudUpload,
  Inbox,
  KeyRound,
  MonitorSmartphone,
  RefreshCw,
  RotateCw,
  Settings2,
  Trash2,
  TriangleAlert,
  Unplug,
  UserRoundPlus,
  UsersRound,
} from "lucide-react";
import type { ReactNode } from "react";
import { useEffect, useRef } from "react";

import type { AttentionItem } from "../../api/activity";
import { Button } from "../../components/Button";
import type { MessageKey } from "../../i18n/dictionary";
import { t } from "../../i18n/dictionary";
import { cx } from "../../lib/cx";
import { attentionBody, attentionTitle, isNews, isStaleKitItem } from "./activityModel";

export type NoticeListProps = {
  /** Notice to highlight and focus, from `/activity?attention=<id>` (desktop notifications). */
  focusId: string | null;
  items: AttentionItem[];
  /** The list's name; "Avisos" when there is none. */
  label?: string;
  onRun: (item: AttentionItem) => void;
  pendingId: string | null;
};

/** Cloud and account notices from `/activity` (recovery kit, devices, sync), each with one action. */
export function NoticeList({
  focusId,
  items,
  label = t("activity.attention.label"),
  onRun,
  pendingId,
}: NoticeListProps) {
  return (
    <ul aria-label={label} className="divide-y divide-line">
      {items.map((item) => (
        <NoticeRow
          focused={item.id === focusId}
          item={item}
          key={item.id}
          onRun={() => onRun(item)}
          pending={pendingId === item.id}
        />
      ))}
    </ul>
  );
}

const noticeIcons: Record<string, ReactNode> = {
  clock_skew: <Clock />,
  device_removed: <Unplug />,
  inbox_failed: <Inbox />,
  new_device: <MonitorSmartphone />,
  recovery_kit: <KeyRound />,
  space_bulk_trash: <Trash2 />,
  space_closed: <UsersRound />,
  space_join_request: <UserRoundPlus />,
  space_joined: <UsersRound />,
  space_key_changed: <KeyRound />,
  space_keys_unreadable: <KeyRound />,
  space_member_joined: <UserRoundPlus />,
  space_removed: <UsersRound />,
  sync_error: <RefreshCw />,
  upload_failed: <CloudUpload />,
  worker_failed: <TriangleAlert />,
};

const actionContent: Record<Exclude<AttentionItem["action"], "none">, { icon: ReactNode; key: MessageKey }> = {
  dismiss_space: { icon: <Check />, key: "activity.action.dismissSpace" },
  open_devices: { icon: <MonitorSmartphone />, key: "activity.action.openDevices" },
  open_settings: { icon: <Settings2 />, key: "activity.action.openSettings" },
  open_space: { icon: <UsersRound />, key: "activity.action.openSpace" },
  open_space_people: { icon: <UsersRound />, key: "activity.action.openPeople" },
  open_space_trash: { icon: <Trash2 />, key: "activity.action.openSpaceTrash" },
  retry: { icon: <RotateCw />, key: "activity.action.retry" },
  save_recovery_kit: { icon: <KeyRound />, key: "activity.action.saveKit" },
};

function NoticeRow({
  focused,
  item,
  onRun,
  pending,
}: {
  focused: boolean;
  item: AttentionItem;
  onRun: () => void;
  pending: boolean;
}) {
  const action = item.action === "none" ? null : actionContent[item.action];
  const actionKey: MessageKey | null = isStaleKitItem(item) ? "activity.action.renewKit" : (action?.key ?? null);
  // News and a kit to save are routine; a stale kit, a new device or a removal deserve a closer look.
  const calm = isNews(item) || (item.kind === "recovery_kit" && !isStaleKitItem(item));
  const rowRef = useRef<HTMLLIElement | null>(null);

  // Arriving from a desktop notification: bring that item into view and move focus to it once.
  useEffect(() => {
    if (focused) {
      rowRef.current?.scrollIntoView?.({ block: "center" });
      rowRef.current?.focus();
    }
  }, [focused]);

  return (
    <li
      aria-current={focused || undefined}
      className={cx(
        "flex flex-col gap-3 p-4 outline-none transition-colors duration-200 sm:flex-row sm:items-center",
        focused && "bg-accent-soft/60 shadow-[inset_3px_0_0_var(--color-accent)]",
      )}
      data-attention-id={item.id}
      ref={rowRef}
      tabIndex={focused ? -1 : undefined}
    >
      <div className="flex min-w-0 flex-1 gap-3">
        <span
          aria-hidden="true"
          className={cx(
            "grid size-9 shrink-0 place-items-center rounded-md [&_svg]:size-[1.125rem]",
            calm ? "bg-accent-soft text-accent-ink" : "bg-warning-soft text-warning-ink",
          )}
        >
          {noticeIcons[item.kind] ?? <TriangleAlert />}
        </span>
        <div className="min-w-0">
          <p className="font-medium text-ink">{attentionTitle(item)}</p>
          <p className="text-sm text-ink-muted">{attentionBody(item)}</p>
        </div>
      </div>
      {action && actionKey ? (
        <Button
          className="self-start sm:self-center"
          leadingIcon={action.icon}
          loading={pending}
          onClick={onRun}
          size="sm"
        >
          {t(actionKey)}
        </Button>
      ) : null}
    </li>
  );
}
