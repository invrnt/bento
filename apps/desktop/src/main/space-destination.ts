import type { MainStrings } from "./i18n";
import type { SharedSpace, SpaceDestination, SpacesClient } from "./spaces";

export interface NativeQuestion {
  message: string;
  detail: string;
  /** `&` marks an access key; a literal one is `&&` (`normalizeAccessKeys`). */
  buttons: string[];
  defaultId: number;
  cancelId: number;
}

export interface DestinationMemory {
  /** The shared space chosen last for "Send to Bento"; `null` for the personal space. */
  readonly sendToSpaceId: string | null;
  rememberSendToSpace(spaceId: string | null): Promise<void>;
}

export interface SpaceDestinationOptions {
  spaces: Pick<SpacesClient, "list" | "enabled">;
  strings: MainStrings;
  memory: DestinationMemory;
  /** Shows a native question and resolves with the index of the pressed button. */
  ask: (question: NativeQuestion) => Promise<number>;
}

const MAX_LISTED_FOLDERS = 5;

/**
 * The "Save in: My space ▾" line of the host's own hand-offs. Native message boxes have no menu, so the line is
 * text and "Change…" lists the spaces. Without shared spaces nothing is added to what was asked before them.
 */
export class SpaceDestinationPicker {
  constructor(private readonly options: SpaceDestinationOptions) {}

  /**
   * Where "Send to Bento" files go; `null` when the person cancels. Rejects when the remembered shared space cannot
   * be checked: files meant for it are not sent anywhere else.
   */
  async sendTo(count: number): Promise<SpaceDestination | null> {
    const { spaces, memory } = this.options;
    const strings = this.options.strings.spaces;
    const remembered = memory.sendToSpaceId;
    const all = await spaces.list();
    if (!all) {
      if (remembered) throw new Error("spaces_unavailable");
      return { space: null };
    }
    const open = all.filter((space) => space.open);
    const current = open.find((space) => space.id === remembered) ?? null;
    const ended = remembered !== null && !current;
    if (!open.length) {
      if (!ended) return { space: null };
      // With the feature off the space did not end: Bento works as it did before shared spaces.
      if (!all.some((space) => space.id === remembered) && !(await spaces.enabled())) return { space: null };
    }
    let choice: SpaceDestination | null;
    if (ended) {
      choice = await this.choose(open, null, strings.endedTitle, strings.endedDetail);
    } else {
      const label = this.label(current, open);
      const answer = await this.options.ask({
        message: strings.sendTitle(count),
        detail: current ? `${strings.destination(label)}\n${strings.visibleTo(label)}` : strings.destination(label),
        buttons: [strings.save, strings.change, strings.cancel],
        defaultId: 0,
        cancelId: 2,
      });
      if (answer === 0) choice = { space: current };
      else if (answer === 1)
        choice = await this.choose(open, { space: current }, strings.chooseTitle, strings.chooseDetail);
      else choice = null;
    }
    // Forgetting the choice only means asking from the personal space next time.
    if (choice) await memory.rememberSendToSpace(choice.space?.id ?? null).catch(() => undefined);
    return choice;
  }

  /**
   * Asks before backing up folders. The destination always starts at the personal space and is never remembered:
   * a folder goes to a shared space only when the person chooses it for that folder.
   */
  async backup(folders: readonly string[]): Promise<SpaceDestination | null> {
    const copy = this.options.strings.folderBackup;
    const strings = this.options.strings.spaces;
    const listed = `${folders.slice(0, MAX_LISTED_FOLDERS).join("\n")}${folders.length > MAX_LISTED_FOLDERS ? "\n…" : ""}`;
    const message = copy.confirmTitle(folders.length);
    const open = ((await this.options.spaces.list()) ?? []).filter((space) => space.open);
    if (!open.length) {
      const answer = await this.options.ask({
        message,
        detail: `${listed}\n\n${copy.confirmDetail}`,
        buttons: [copy.confirm, copy.cancel],
        defaultId: 0,
        cancelId: 1,
      });
      return answer === 0 ? { space: null } : null;
    }
    let destination: SpaceDestination = { space: null };
    while (true) {
      const label = this.label(destination.space, open);
      const answer = await this.options.ask({
        message,
        detail: `${listed}\n\n${strings.destination(label)}\n\n${
          destination.space ? strings.backupDetail(label) : copy.confirmDetail
        }`,
        buttons: [copy.confirm, strings.change, copy.cancel],
        defaultId: 0,
        cancelId: 2,
      });
      if (answer === 0) return destination;
      if (answer !== 1) return null;
      destination = (await this.choose(open, destination, strings.chooseTitle, strings.chooseDetail)) ?? destination;
    }
  }

  private async choose(
    open: readonly SharedSpace[],
    current: SpaceDestination | null,
    message: string,
    detail: string,
  ): Promise<SpaceDestination | null> {
    const choices: Array<SharedSpace | null> = [null, ...open];
    const cancelId = choices.length;
    const selected = current ? choices.findIndex((space) => space?.id === current.space?.id) : cancelId;
    const answer = await this.options.ask({
      message,
      detail,
      buttons: [
        ...choices.map((space) => this.label(space, open).replace(/&/gu, "&&")),
        this.options.strings.spaces.cancel,
      ],
      defaultId: selected < 0 ? cancelId : selected,
      cancelId,
    });
    return answer >= 0 && answer < choices.length ? { space: choices[answer] ?? null } : null;
  }

  /** The name people see; one shared by two spaces (or taken from "My space") also says whose space it is. */
  private label(space: SharedSpace | null, open: readonly SharedSpace[]): string {
    const { personal, unnamed } = this.options.strings.spaces;
    if (!space) return personal;
    const name = space.name ?? unnamed;
    const same = (other: string | null): boolean => (other ?? unnamed).toLowerCase() === name.toLowerCase();
    const repeated = same(personal) || open.some((other) => other.id !== space.id && same(other.name));
    return repeated ? `${name} · ${space.ownerName ?? unnamed}` : name;
  }
}
