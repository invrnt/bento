import type { SpaceInvite, SpaceInviteOutcome, SpaceMember } from "../../../api/spaces";
import type { MessageKey } from "../../../i18n/dictionary";
import { t } from "../../../i18n/dictionary";
import { formatMessage } from "../../../lib/format";
import { personName } from "./usePeople";

/** Someone who was let in with an invitation. */
export type Guest = { name: string; userId: number };

/** What an invitation that is over meant for whoever was let in. Only `joined` and `regained` are a success. */
export type AdmissionEnd = {
  body: string | null;
  kind: "joined" | "regained" | "out";
  title: string;
};

/** Why nobody got in with it; `granted` and what a newer engine may say have no reason here. */
const reasonKeys: Readonly<Partial<Record<string, MessageKey>>> = {
  cancelled: "people.end.cancelled",
  ended: "people.end.elsewhere",
  expired: "people.end.expired",
  keys_changed: "people.end.keysChanged",
} satisfies Partial<Record<SpaceInviteOutcome["result"], MessageKey>>;

/** Why an invitation nobody was let in with is over. */
export function endReason(outcome: SpaceInviteOutcome | null): string | null {
  const key = reasonKeys[outcome?.result ?? ""];
  return key ? t(key) : null;
}

const sentences = (...parts: (string | null)[]) => parts.filter(Boolean).join(" ");

/** How it ended for `guest`, from what the engine says and nothing else; null while it is not over. */
export function admissionEnd(
  invite: SpaceInvite,
  guest: Guest,
  members: SpaceMember[],
  space: string,
): AdmissionEnd | null {
  const { approved, outcome } = invite;
  const member = members.find((candidate) => candidate.user_id === guest.userId);
  if (!outcome) return null;
  const names = { name: guest.name, space };
  const say = (title: MessageKey, body: string | null): AdmissionEnd => ({
    body,
    kind: "out",
    title: formatMessage(title, names),
  });

  if (outcome.result === "granted" && outcome.user_id === guest.userId) {
    return outcome.readmission
      ? { body: null, kind: "regained", title: formatMessage("people.regained", names) }
      : { body: null, kind: "joined", title: formatMessage("people.joined", names) };
  }
  if (outcome.result === "keys_in_use") {
    return say("people.end.keysInUse", formatMessage("people.end.keysInUse.body", names));
  }
  if (outcome.result === "member_gone") return say("people.end.gone", formatMessage("people.end.gone.body", names));

  if (outcome.result === "granted" && outcome.user_id === null) {
    return say("people.inviteOver", member ? formatMessage("people.inviteOver.body", names) : null);
  }
  // `granted` for somebody else: another device of the organizer let them in with the same link.
  const lost = outcome.result === "granted";
  const winner = lost && approved?.user_id === outcome.user_id ? approved.name.trim() : "";
  const reason = lost
    ? formatMessage("people.end.lost", { other: winner || t("people.someoneElse") })
    : endReason(outcome);
  // Whoever loses a place they had just been given may be listed for a moment more: only those from before stay.
  if (member && (!lost || Date.parse(member.added_at) < Date.parse(invite.created_at))) {
    return say("people.inviteOver", sentences(reason, formatMessage("people.inviteOver.body", names)));
  }
  // What decides if they can come back is whether their Bento had answered, and the engine does not say it. When the
  // time ran out for them it normally had not; when it was for somebody else by then, nothing is known.
  const next =
    outcome.result === "expired" && approved?.user_id === guest.userId
      ? t("people.end.again")
      : formatMessage("people.end.maybeAgain", names);
  return say(
    outcome.result === "cancelled" ? "people.access.cancelled" : "people.notJoined",
    sentences(outcome.result === "cancelled" ? null : reason, next),
  );
}

/** Whether the engine already has the keys of whoever was let in: cancelling now shuts that account out for good. */
export function introducedThemselves(invite: SpaceInvite): boolean {
  return invite.introduced.some((keys) => keys.user_id === invite.approved?.user_id);
}

export function approvedGuest(invite: SpaceInvite): Guest | null {
  return invite.approved ? { name: personName(invite.approved), userId: invite.approved.user_id } : null;
}
