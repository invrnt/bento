import { UsersRound } from "lucide-react";
import { Callout } from "../../../components/Callout";
import { t } from "../../../i18n/dictionary";

export type InvitationNoteProps = {
  /** The invitation that waits for this setup, for `POST /spaces/joins/preview`. A secret: not logged, not stored. */
  link: string;
};

/**
 * In the first run, what the person came for. Placeholder of the frame (Stage 37): the join piece reads the link and
 * says "Ana te invita a Familia".
 */
export function InvitationNote(_props: InvitationNoteProps) {
  return (
    <Callout className="mb-5" icon={<UsersRound />} role="status" title={t("spaces.invitation.title")} tone="info">
      {t("spaces.invitation.body")}
    </Callout>
  );
}
