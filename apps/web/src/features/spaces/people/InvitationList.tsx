import { Check, Copy, QrCode as QrIcon } from "lucide-react";
import { useState } from "react";
import type { SpaceInvite, SpaceMember } from "../../../api/spaces";
import { Button } from "../../../components/Button";
import { Spinner } from "../../../components/Spinner";
import { t } from "../../../i18n/dictionary";
import { copyText } from "../../../lib/clipboard";
import { formatDay, formatMessage } from "../../../lib/format";
import { personName } from "./usePeople";

export type InvitationListProps = {
  invites: SpaceInvite[];
  members: SpaceMember[];
  onCancel: (invite: SpaceInvite) => void;
  /** Its code and link again. */
  onShow: (invite: SpaceInvite) => void;
  /** The name of the space. */
  space: string;
};

/** Personas › Invitaciones: the open ones, and those of someone who was let in and is still on the way. */
export function InvitationList({ invites, members, onCancel, onShow, space }: InvitationListProps) {
  return (
    <ul className="divide-y divide-line">
      {invites.map((invite) => (
        <li className="flex flex-wrap items-center justify-between gap-x-4 gap-y-2 px-5 py-3" key={invite.id}>
          {invite.approved ? (
            <GrantingRow
              invite={invite}
              member={members.some((member) => member.user_id === invite.approved?.user_id)}
              onCancel={onCancel}
              space={space}
            />
          ) : (
            <OpenRow invite={invite} onCancel={onCancel} onShow={onShow} />
          )}
        </li>
      ))}
    </ul>
  );
}

function OpenRow({
  invite,
  onCancel,
  onShow,
}: { invite: SpaceInvite } & Pick<InvitationListProps, "onCancel" | "onShow">) {
  const [copied, setCopied] = useState(false);
  const link = invite.web_link ?? invite.link;
  const created = formatDay(invite.created_at);

  async function copy(text: string) {
    // When the browser refuses, the dialog has the link to select.
    if (await copyText(text)) setCopied(true);
    else onShow(invite);
  }

  return (
    <>
      <p className="min-w-0 text-base text-ink">
        {formatMessage("people.invitation.open", { created, date: formatDay(invite.expires_at) })}
      </p>
      <div className="flex flex-wrap gap-2">
        {link ? (
          <Button leadingIcon={copied ? <Check /> : <Copy />} onClick={() => void copy(link)} size="sm">
            {t(copied ? "inviteSpace.copied" : "inviteSpace.copy")}
          </Button>
        ) : null}
        <Button leadingIcon={<QrIcon />} onClick={() => onShow(invite)} size="sm" variant="ghost">
          {t("people.invitation.show")}
        </Button>
        <Button
          aria-label={formatMessage("people.invitation.cancel.label", { created })}
          onClick={() => onCancel(invite)}
          size="sm"
          variant="danger-ghost"
        >
          {t("people.invitation.cancel")}
        </Button>
      </div>
      <span className="sr-only" role="status">
        {copied ? t("inviteSpace.copied") : null}
      </span>
    </>
  );
}

function GrantingRow({
  invite,
  member,
  onCancel,
  space,
}: {
  invite: SpaceInvite;
  /** They are in the space already: running out of time leaves them there, instead of out for good. */
  member: boolean;
  onCancel: (invite: SpaceInvite) => void;
  space: string;
}) {
  const name = personName(invite.approved);
  return (
    <>
      <div className="flex min-w-0 items-start gap-3">
        <Spinner className="mt-1 text-accent-ink" />
        <div className="min-w-0">
          <p className="text-base font-medium text-ink">{formatMessage("people.granting", { name })}</p>
          <p className="text-sm text-ink-muted">
            {formatMessage(member ? "people.granting.member" : "people.granting.body", {
              date: formatDay(invite.expires_at),
              space,
            })}
          </p>
        </div>
      </div>
      <Button
        aria-label={formatMessage("people.invitation.cancel.approved", { name })}
        onClick={() => onCancel(invite)}
        size="sm"
        variant="danger-ghost"
      >
        {t("people.invitation.cancel")}
      </Button>
    </>
  );
}
