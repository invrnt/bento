import type { MessageKey } from "../../../i18n/dictionary";
import { t } from "../../../i18n/dictionary";
import { formatDuration, formatMessage } from "../../../lib/format";
import { apiErrorBody, retryAfterSeconds } from "../../onboarding/apiErrors";

const errorKeys: Readonly<Record<string, MessageKey>> = {
  channel_not_listed: "spaceError.telegram",
  network_error: "spaceError.engine",
  server_error: "spaceError.engine",
  space_already_member: "spaceError.alreadyMember",
  space_confirm_mismatch: "spaceError.nameMismatch",
  space_former_member: "spaceError.formerMember",
  space_invite_expired: "spaceError.inviteExpired",
  space_invite_revoked: "spaceError.inviteRevoked",
  space_invite_used: "spaceError.inviteUsed",
  space_invites_limit: "spaceError.invitesLimit",
  space_keys_missing: "spaceError.keysMissing",
  space_keys_unreadable: "spaceError.keysUnreadable",
  space_member_not_found: "spaceError.memberGone",
  space_members_limit: "spaceError.membersLimit",
  space_not_found: "spaceError.gone",
  space_not_ready: "spaceError.notReady",
  space_owner_cannot_be_removed: "spaceError.ownerCannotBeRemoved",
  space_owner_cannot_leave: "spaceError.ownerCannotLeave",
  space_owner_required: "spaceError.ownerRequired",
  space_readmission_unconfirmed: "spaceError.unconfirmed",
  space_request_changed: "spaceError.requestChanged",
  space_request_not_found: "spaceError.requestGone",
  space_sync_pending: "spaceError.syncPending",
  spaces_disabled: "spaceError.gone",
  storage_unavailable: "spaceError.telegram",
  telegram_network: "spaceError.telegram",
  telegram_not_authorized: "telegram.error.notConnected",
  telegram_not_available: "spaceError.telegram",
  telegram_not_configured: "telegram.error.notConnected",
  telegram_unavailable: "spaceError.telegram",
  vault_not_ready: "spaces.create.notReady",
};

/** What a refused action of a shared space means, in words that say what to do next. */
export function spaceErrorText(error: unknown, space: string): string {
  const body = apiErrorBody(error);
  if (body?.code === "space_sync_pending" && body.details?.reason === "cleanup") {
    return formatMessage("spaceError.cleanup", { space });
  }
  if (body?.code === "space_sync_pending" && body.details?.reason === "keys_missing") {
    return formatMessage("spaceError.keysMissing", { space });
  }
  if (body?.code === "telegram_flood_wait") {
    const duration = formatDuration(retryAfterSeconds(body));
    return duration ? formatMessage("telegram.error.floodWait", { duration }) : t("spaceError.telegram");
  }
  return formatMessage(errorKeys[body?.code ?? ""] ?? "spaceError.generic", { space });
}
