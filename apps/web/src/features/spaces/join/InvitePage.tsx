import { ArrowLeft, UsersRound } from "lucide-react";
import { Button } from "../../../components/Button";
import { EmptyState } from "../../../components/States";
import { t } from "../../../i18n/dictionary";

export type InvitePageProps = {
  /** The invitation as `POST /spaces/joins(/preview)` takes it; null when the address had none. A secret: not logged. */
  link: string | null;
  /** This device has a cloud of its own; without one it has to be set up before joining. */
  member: boolean;
  onBack: () => void;
  /** The request was sent, or the space is here: go to it (or to Mi espacio while it is pending). */
  onOpenSpace: (spaceId: string) => void;
  /** Opens the first run (or the unlock screen) for someone without a cloud. */
  onSetUp: () => void;
};

/** `/invite`: what the invitation is for and asking to join. Placeholder of the frame (Stage 37). */
export function InvitePage({ onBack }: InvitePageProps) {
  return (
    <main className="grid min-h-dvh place-items-center bg-tray p-6">
      <EmptyState
        action={
          <Button leadingIcon={<ArrowLeft />} onClick={onBack}>
            {t("route.notFound.action")}
          </Button>
        }
        body={t("route.invite.body")}
        icon={<UsersRound />}
        title={t("route.invite.title")}
      />
    </main>
  );
}
