import type { NavigateRequest, NavigationTarget } from "../shared/contracts";
import type { AttentionItem } from "./activity";
import type { FolderBackupSummary } from "./folder-backup";
import type { AttentionCopyKind, MainStrings } from "./i18n";
import type { SendToSummary } from "./send-to";
import type { SpaceNews } from "./space-news";
import type { SharedSpace } from "./spaces";

export interface NotificationOptions {
  title: string;
  body: string;
  silent?: boolean;
  icon?: string;
}

export interface NotificationLike {
  show(): void;
  on(event: "click" | "close" | "failed", listener: () => void): unknown;
}

export interface AttentionMemory {
  readonly notifiedAttentionIds: ReadonlySet<string>;
  rememberAttention(ids: readonly string[]): Promise<void>;
  readonly backgroundNoticeShown: boolean;
  markBackgroundNoticeShown(): Promise<void>;
}

export interface DesktopNotifierOptions {
  platform: NodeJS.Platform;
  strings: MainStrings;
  supported: () => boolean;
  create: (options: NotificationOptions) => NotificationLike;
  memory: AttentionMemory;
  /** Focuses the window and, when given, routes the renderer. */
  activate: (request: NavigateRequest | null) => void;
  /** While true (main window focused), new attention items are only remembered: Actividad already shows them. */
  quiet?: () => boolean;
  /** The name of a shared space, for the notices that only bring its id. */
  spaceName?: (spaceId: string) => Promise<string | null>;
  icon?: string;
}

/** Notices that only bring the space's id: its name has to be looked up. */
const SPACE_NAME_KINDS: ReadonlySet<AttentionItem["kind"]> = new Set([
  "space_join_request",
  "space_member_joined",
  "space_bulk_trash",
  "space_keys_unreadable",
]);

/** Above this many new items, one summary notification is shown instead of several. */
const MAX_INDIVIDUAL_NOTIFICATIONS = 2;

export function attentionTarget(item: Pick<AttentionItem, "kind" | "action" | "space">): NavigationTarget {
  if (item.space) {
    if (item.action === "open_space") return "space-photos";
    if (item.action === "open_space_people") return "space-people";
    if (item.action === "open_space_trash") return "space-trash";
  }
  if (item.action === "save_recovery_kit" || item.kind === "recovery_kit") return "recovery-kit";
  if (item.action === "open_settings") return "settings";
  return "activity";
}

/** Native notifications only for things the user must act on, plus Send-to results and the one-time background notice. */
export class DesktopNotifier {
  // Electron drops click handlers of garbage-collected notifications, so keep them alive until closed.
  private readonly live = new Set<NotificationLike>();

  constructor(private readonly options: DesktopNotifierOptions) {}

  async attention(items: readonly AttentionItem[]): Promise<void> {
    const known = this.options.memory.notifiedAttentionIds;
    const fresh = items.filter((item) => !known.has(item.id));
    if (!fresh.length) return;
    await this.options.memory.rememberAttention(fresh.map((item) => item.id));
    if (this.options.quiet?.()) return;
    const { notifications } = this.options.strings;
    if (fresh.length > MAX_INDIVIDUAL_NOTIFICATIONS) {
      this.show(
        { title: notifications.attentionSummary(fresh.length), body: notifications.attentionBody },
        { target: "activity" },
      );
      return;
    }
    for (const item of fresh) {
      const kind: AttentionCopyKind = item.kind === "unknown" ? "generic" : item.kind;
      const waitMinutes = item.retryAfterSeconds ? Math.max(1, Math.ceil(item.retryAfterSeconds / 60)) : undefined;
      const { space } = item;
      const spaceName =
        space && SPACE_NAME_KINDS.has(item.kind) ? await this.options.spaceName?.(space.id).catch(() => null) : null;
      const target = attentionTarget(item);
      this.show(
        {
          title: notifications.attentionTitle(kind, {
            waitMinutes,
            name: space?.name,
            by: space?.by,
            count: space?.count,
            space: spaceName ?? undefined,
          }),
          body: notifications.attentionBody,
        },
        { target, attentionId: item.id, ...(space && target.startsWith("space-") ? { spaceId: space.id } : {}) },
      );
    }
  }

  /**
   * What someone added to a shared space. The engine already decided that it is due, so the window's focus does not
   * matter. The id is remembered in case the engine never hears that it was posted: then it is not posted twice.
   */
  async spaceNews(space: SharedSpace, news: SpaceNews): Promise<boolean> {
    if (!this.options.supported()) return false;
    const id = `space_news:${space.id}:${news.id}`;
    if (this.options.memory.notifiedAttentionIds.has(id)) return true;
    await this.options.memory.rememberAttention([id]);
    const { spaces } = this.options.strings;
    this.show(
      { title: spaces.news(news.person, news.count, space.name ?? spaces.unnamed), body: "" },
      { target: "space-photos", spaceId: space.id },
    );
    return true;
  }

  sendToSummary(summary: SendToSummary): void {
    const { notifications, spaces } = this.options.strings;
    const notAdded = summary.failed + summary.rejected;
    const { space } = summary;
    const spaceName = space?.name ?? spaces.unnamed;
    const failure = [
      notAdded ? notifications.filesFailed(notAdded) : "",
      summary.problem ? spaces.problem(summary.problem, spaceName) : "",
    ]
      .filter(Boolean)
      .join(" ");
    if (summary.added > 0) {
      this.show(
        {
          title: space ? spaces.filesAdded(summary.added, spaceName) : notifications.filesAdded(summary.added),
          body: failure,
        },
        space ? { target: "space-drive", spaceId: space.id } : { target: "drive" },
      );
    } else if (notAdded > 0) {
      this.show({ title: notifications.filesNoneAdded, body: failure }, { target: "activity" });
    }
  }

  /** Result of the file manager's "Back up with Bento"; one failure is explained, several are counted. */
  folderBackupSummary(summary: FolderBackupSummary): void {
    const { folderBackup, spaces } = this.options.strings;
    const [first] = summary.failed;
    const failure = first
      ? summary.failed.length === 1
        ? folderBackup.failure(first.reason, folderName(first.path))
        : folderBackup.failedTitle(summary.failed.length)
      : "";
    if (summary.added.length > 0) {
      this.show(
        {
          title: folderBackup.added(summary.added.length),
          body: failure || (summary.space && summary.onlyNew ? spaces.onlyNew : folderBackup.addedBody),
        },
        { target: "activity" },
      );
    } else if (first) {
      this.show(
        { title: folderBackup.failedTitle(summary.failed.length), body: summary.failed.length === 1 ? failure : "" },
        { target: "settings" },
      );
    }
  }

  /** Shown the first time closing the window keeps Bento running. */
  async backgroundNotice(): Promise<void> {
    if (this.options.memory.backgroundNoticeShown) return;
    await this.options.memory.markBackgroundNoticeShown();
    const { notifications } = this.options.strings;
    this.show(
      { title: notifications.backgroundTitle, body: notifications.backgroundBody(this.options.platform), silent: true },
      null,
    );
  }

  private show(options: NotificationOptions, request: NavigateRequest | null): void {
    if (!this.options.supported()) return;
    const notification = this.options.create({ ...options, ...(this.options.icon ? { icon: this.options.icon } : {}) });
    this.live.add(notification);
    const release = (): void => {
      this.live.delete(notification);
    };
    notification.on("click", () => {
      release();
      this.options.activate(request);
    });
    notification.on("close", release);
    notification.on("failed", release);
    notification.show();
  }

  get liveCount(): number {
    return this.live.size;
  }
}

function folderName(folder: string): string {
  return folder.split(/[\\/]/u).filter(Boolean).at(-1) ?? folder;
}
