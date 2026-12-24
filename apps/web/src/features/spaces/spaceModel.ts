import type { Space, SpaceColor, SpaceJoin } from "../../api/spaces";
import { personalSpaceId, spaceColors } from "../../api/spaces";
import { t } from "../../i18n/dictionary";
import { formatMessage, formatNumber, formatPlural } from "../../lib/format";

/** What `GET /spaces` and `GET /spaces/joins` say together. */
export type SpacesData = {
  canCreate: boolean;
  /** False while the feature is off: every entry point of the spaces is hidden. */
  enabled: boolean;
  joins: SpaceJoin[];
  limit: number;
  /** The personal space first, then the shared ones; ended ones stay until they are dismissed. */
  spaces: Space[];
};

export const disabledSpaces: SpacesData = { canCreate: false, enabled: false, joins: [], limit: 0, spaces: [] };

export function isMounted(space: Space): boolean {
  return space.state === "active" || space.state === "bootstrapping";
}

/** Its first download is under way: `bootstrap` says it, the state is `active` from the start. */
export function isDownloading(space: Space): boolean {
  return Boolean(space.bootstrap);
}

export function mountedSpaces(data: SpacesData | null): Space[] {
  return data?.enabled ? data.spaces.filter(isMounted) : [];
}

export function mountedSharedSpaces(data: SpacesData | null): Space[] {
  return mountedSpaces(data).filter((space) => space.kind === "shared");
}

/** The spaces that ended without this person asking for it. Whoever left or deleted one knows. */
export function endedSpaces(data: SpacesData | null): Space[] {
  return data?.enabled ? data.spaces.filter((space) => !isMounted(space) && !endedByMe(space)) : [];
}

function endedByMe(space: Space): boolean {
  return space.state === "left" || (space.state === "closed" && space.role === "owner");
}

export function spaceName(space: Pick<Space, "kind" | "name">): string {
  return space.kind === "personal" ? t("spaces.personal") : space.name?.trim() || t("spaces.unnamed");
}

/** The tile's letter: the first one of the name. */
export function spaceInitial(name: string): string {
  return Array.from(name.trim())[0]?.toLocaleUpperCase() ?? "·";
}

/** A color of a newer version shows as the first one. */
export function spaceColor(color: string | null | undefined): SpaceColor {
  return spaceColors.find((known) => known === color) ?? spaceColors[0];
}

export function peopleCount(count: number): string {
  return formatPlural(count, { one: "spaces.people.one", other: "spaces.people.other" });
}

/** The space's keys are missing or unreadable here: it can be read, not changed. */
export function isMissingKeys(space: Space): boolean {
  return space.error?.code === "space_keys_unreadable" || space.error?.code === "space_keys_missing";
}

/** Something in the space waits for this person; said in words, not only with a dot. */
export function attentionText(space: Space): string | null {
  if (space.pending_requests > 0) {
    return formatPlural(space.pending_requests, { one: "spaces.requests.one", other: "spaces.requests.other" });
  }
  return isMissingKeys(space) ? t("spaces.attention.access") : null;
}

/** The line under a space's name in the switcher. */
export function spaceDetail(space: Space): string {
  if (space.kind === "personal") return t("spaces.personal.detail");
  if (space.deleting) return t("spaces.state.deleting");
  if (space.leaving) return t("spaces.state.leaving");
  if (isDownloading(space)) return t("spaces.state.bootstrapping");
  return `${t(space.role === "owner" ? "spaces.role.owner" : "spaces.role.member")} · ${peopleCount(space.members_count)}`;
}

/** "Ana te quitó de Familia": why a space is no longer here. */
export function endedText(space: Space): string {
  const name = spaceName(space);
  if (space.state === "left") return formatMessage("spaces.ended.left", { name });
  if (endedByMe(space)) return formatMessage("spaces.ended.deleted", { name });
  const owner = space.owner?.name?.trim();
  if (owner && space.state === "removed") return formatMessage("spaces.ended.removed", { name, owner });
  if (owner && space.state === "closed") return formatMessage("spaces.ended.closed", { name, owner });
  return formatMessage("spaces.ended.lost", { name });
}

/** Joins still waiting whose space is not listed yet. */
export function pendingJoins(data: SpacesData | null): SpaceJoin[] {
  if (!data?.enabled) return [];
  const listed = new Set(mountedSpaces(data).map((space) => space.id));
  return data.joins.filter(
    (join) => ["waiting_approval", "joining", "bootstrapping"].includes(join.state) && !listed.has(join.space_id),
  );
}

/** The limit counts the requests under way too: with any, the way out is to cancel one. */
export function createLimitText(data: SpacesData | null): string {
  return formatMessage(pendingJoins(data).length > 0 ? "spaces.create.limitRequests" : "spaces.create.limit", {
    count: formatNumber(data?.limit || 4),
  });
}

/** Why another space cannot be created now; null when it can. */
export function createBlockedText(data: SpacesData): string | null {
  if (data.canCreate) return null;
  return mountedSharedSpaces(data).length + pendingJoins(data).length >= data.limit
    ? createLimitText(data)
    : t("spaces.create.notReady");
}

/** What the URL's space is on this device. */
export type SpaceStanding =
  | { kind: "ready"; space: Space | null }
  /** The list has not arrived yet. */
  | { kind: "loading" }
  | { kind: "unreachable" }
  /** `space`: the ended one, when it is still listed. `silent`: the feature is off, so nothing is said. */
  | { kind: "gone"; silent: boolean; space: Space | null };

export function spaceStanding(spaceId: string, data: SpacesData | null, failed: boolean): SpaceStanding {
  const space = data?.spaces.find((candidate) => candidate.id === spaceId) ?? null;
  if (spaceId === personalSpaceId) return { kind: "ready", space };
  if (!data) return { kind: failed ? "unreachable" : "loading" };
  if (!data.enabled) return { kind: "gone", silent: true, space: null };
  if (space && space.kind === "shared" && isMounted(space)) return { kind: "ready", space };
  return { kind: "gone", silent: false, space };
}
