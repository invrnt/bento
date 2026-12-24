import { Check, Copy, QrCode as QrIcon } from "lucide-react";
import { useState } from "react";
import type { SpaceInvite } from "../../../api/spaces";
import { Button } from "../../../components/Button";
import { Spinner } from "../../../components/Spinner";
import { t } from "../../../i18n/dictionary";
import { copyText } from "../../../lib/clipboard";
import { formatDay, formatMessage } from "../../../lib/format";
import { personName } from "./usePeople";

export type InvitationListProps = {
  invites: SpaceInvite[];
  onCancel: (invite: SpaceInvite) => void;
  /** Its code and link again. */
  onShow: (invite: SpaceInvite) => void;
};

/** Personas › Invitaciones: the open ones, and those of someone who was let in and is still on the way. */
export function InvitationList({ invites, onCancel, onShow }: InvitationListProps) {
  return (
    <ul className="divide-y divide-line">
      {invites.map((invite) => (
        <li className="flex flex-wrap items-center justify-between gap-x-4 gap-y-2 px-5 py-3" key={invite.id}>
          {invite.approved ? (
            <GrantingRow invite={invite} onCancel={onCancel} />
          ) : (
            <OpenRow invite={invite} onCancel={onCancel} onShow={onShow} />
          )}
        </li>
      ))}
    </ul>
  );
}

function OpenRow({ invite, onCancel, onShow }: { invite: SpaceInvite } & Omit<InvitationListProps, "invites">) {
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

function GrantingRow({ invite, onCancel }: { invite: SpaceInvite; onCancel: (invite: SpaceInvite) => void }) {
  const name = personName(invite.approved);
  return (
    <>
      <div className="flex min-w-0 items-start gap-3">
        <Spinner className="mt-1 text-accent-ink" />
        <div className="min-w-0">
          <p className="text-base font-medium text-ink">{formatMessage("people.granting", { name })}</p>
          <p className="text-sm text-ink-muted">{t("people.granting.body")}</p>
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
