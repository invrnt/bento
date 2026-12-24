import type { SpaceJoin, SpaceJoinPreview } from "../../../api/spaces";
import type { MessageKey } from "../../../i18n/dictionary";
import { t } from "../../../i18n/dictionary";
import { formatMessage } from "../../../lib/format";

/** The organizer's name in the middle of a sentence, or words for whoever sent the invitation. */
export function inviterName(from: Pick<SpaceJoin, "owner">): string {
  return from.owner.name?.trim() || t("joinSpace.inviter");
}

/** "Ana te invita a Familia"; for one that cannot be used, what became of it instead. */
export function offerTitle(preview: SpaceJoinPreview, block: InvitationBlock | null): string {
  const names = { space: preview.space.name };
  switch (block) {
    case "already":
      return formatMessage("joinSpace.ready.title", names);
    case "expired":
      return formatMessage("joinSpace.title.expired", names);
    case "former":
      return formatMessage("joinSpace.title.former", names);
    case "invalid":
    case "used":
      return formatMessage("joinSpace.title.used", names);
    case "own":
      return formatMessage("joinSpace.title.own", names);
    default:
      return invitationTitle(preview);
  }
}

/** "Ana te invita a Familia". */
export function invitationTitle({ owner, space }: Pick<SpaceJoinPreview, "owner" | "space">): string {
  const name = owner.name?.trim();
  return name
    ? formatMessage("joinSpace.title", { owner: name, space: space.name })
    : formatMessage("joinSpace.title.noOwner", { space: space.name });
}

/** Nobody has answered yet: it can still be given up. */
export function isWaitingJoin(join: SpaceJoin): boolean {
  return join.state === "waiting_approval";
}

export function isUnfinishedJoin(join: SpaceJoin): boolean {
  return isWaitingJoin(join) || join.state === "joining" || join.state === "bootstrapping";
}

/** They were already in the space: nobody lets them in again, and the organizer compares the emojis first. */
export function isReadmission(join: SpaceJoin): boolean {
  return join.state === "joining" && join.readmission;
}

const failureKeys: Readonly<Record<string, MessageKey>> = {
  space_access_lost: "joinSpace.ended.lost",
  space_former_member: "joinSpace.blocked.former",
  space_grant_invalid: "joinSpace.ended.unsafe",
  space_invite_expired: "joinSpace.ended.expired",
  space_invite_invalid: "joinSpace.invalid",
  space_invite_stale: "joinSpace.ended.stale",
};

/** Why a join ended without the space, and what to do about it. */
export function joinFailureText(join: SpaceJoin): string {
  const names = { owner: inviterName(join), space: join.space.name };
  const known = failureKeys[join.error?.code ?? ""];
  if (known) return formatMessage(known, names);
  if (join.state === "expired") return formatMessage("joinSpace.ended.expired", names);
  if (join.state === "rejected" || join.error?.code === "space_invite_revoked") {
    return formatMessage(
      join.owner.name?.trim() ? "joinSpace.ended.rejected" : "joinSpace.ended.rejected.noOwner",
      names,
    );
  }
  return formatMessage("joinSpace.ended.generic", names);
}

/** One line about a join for a list. */
export function joinStateText(join: SpaceJoin): string {
  switch (join.state) {
    case "waiting_approval":
      return t("joinSpace.state.waiting");
    case "joining":
      return isReadmission(join)
        ? formatMessage("joinSpace.state.readmission", { owner: inviterName(join) })
        : t("joinSpace.state.joining");
    case "bootstrapping":
      return t("joinSpace.state.downloading");
    case "completed":
      return formatMessage("joinSpace.ready.title", { space: join.space.name });
    case "cancelled":
      return t("joinSpace.cancelled");
    default:
      return joinFailureText(join);
  }
}

/** Why an invitation cannot be used, from the preview's `reason` or the code that refused it; null when it can. */
export type InvitationBlock = "already" | "expired" | "former" | "invalid" | "limit" | "notReady" | "own" | "used";

export function previewBlock(preview: SpaceJoinPreview): InvitationBlock | null {
  // Whoever made it is a member too: that it is theirs says more.
  if (preview.reason === "own_space") return "own";
  if (preview.already_member) return "already";
  switch (preview.reason) {
    case "expired":
      return "expired";
    case "former_member":
      return "former";
    case "limit":
      return "limit";
    case "vault_not_ready":
      return "notReady";
    default:
      return null;
  }
}

const refusals: Readonly<Record<string, InvitationBlock>> = {
  space_already_member: "already",
  space_former_member: "former",
  space_invite_expired: "expired",
  space_invite_invalid: "invalid",
  space_invite_revoked: "used",
  space_invite_used: "used",
  space_limit_reached: "limit",
  vault_not_ready: "notReady",
};

export function refusalBlock(code: string | null): InvitationBlock | null {
  return (code && refusals[code]) || null;
}
