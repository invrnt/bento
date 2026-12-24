import { UsersRound } from "lucide-react";
import { useEffect, useState } from "react";
import type { SpaceJoinPreview } from "../../../api/spaces";
import { spacesApi } from "../../../api/spaces";
import { Callout } from "../../../components/Callout";
import { t } from "../../../i18n/dictionary";
import { formatMessage } from "../../../lib/format";
import { invitationTitle, inviterName } from "./joinModel";

export type InvitationNoteProps = {
  /** The invitation that waits for this setup, for `POST /spaces/joins/preview`. A secret: not logged, not stored. */
  link: string;
};

/** In the first run, what the person came for: "Ana te invita a Familia". Without an answer it stays generic. */
export function InvitationNote({ link }: InvitationNoteProps) {
  const [preview, setPreview] = useState<SpaceJoinPreview | null>(null);

  useEffect(() => {
    let active = true;
    setPreview(null);
    spacesApi.previewJoin(link).then(
      (answer) => {
        if (active) setPreview(answer);
      },
      () => undefined,
    );
    return () => {
      active = false;
    };
  }, [link]);

  return (
    <Callout
      className="mb-5"
      icon={<UsersRound />}
      role="status"
      title={preview ? invitationTitle(preview) : t("spaces.invitation.title")}
      tone="info"
    >
      {preview?.reason === "expired"
        ? formatMessage("joinSpace.blocked.expired", { owner: inviterName(preview) })
        : t("spaces.invitation.body")}
    </Callout>
  );
}
