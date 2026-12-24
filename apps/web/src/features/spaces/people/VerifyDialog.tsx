import { ShieldCheck, TriangleAlert, UserMinus } from "lucide-react";
import { useState } from "react";
import type { Space, SpaceMember } from "../../../api/spaces";
import { spacesApi } from "../../../api/spaces";
import { Button } from "../../../components/Button";
import { Callout } from "../../../components/Callout";
import { Dialog } from "../../../components/Dialog";
import { showToast } from "../../../components/Toast";
import { t } from "../../../i18n/dictionary";
import { formatMessage } from "../../../lib/format";
import { errorCode } from "../../onboarding/apiErrors";
import { spaceName } from "../spaceModel";
import { SafetyEmojis } from "./SafetyEmojis";
import { spaceErrorText } from "./spaceErrors";
import { useMounted } from "./useMounted";
import { organizerName, personName } from "./usePeople";

/** "Verificar…": the ten emojis to compare with someone, and what to do when they are not the same. */
export function VerifyDialog({
  member,
  onChanged,
  onClose,
  onRemove,
  space,
}: {
  member: SpaceMember;
  onChanged: () => Promise<void>;
  onClose: () => void;
  /** For the organizer, when the emojis do not match. */
  onRemove: () => void;
  space: Space;
}) {
  const mounted = useMounted();
  // The ones that were on the screen since the person began to compare; they change only when it is said.
  const [shown, setShown] = useState(member.safety_emojis ?? []);
  const [stale, setStale] = useState(false);
  const [busy, setBusy] = useState(false);
  const [mismatch, setMismatch] = useState(false);
  const [clearFailed, setClearFailed] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const name = personName(member);
  const names = { name, owner: organizerName(space), space: spaceName(space) };
  const organizer = space.role === "owner";
  const current = member.safety_emojis ?? [];
  const changed = current.length > 0 && current.join() !== shown.join();

  async function match() {
    setBusy(true);
    setProblem(null);
    setStale(false);
    try {
      await spacesApi.verifyMember(space.id, member.user_id, { safety_emojis: shown, verified: true });
      showToast({ message: formatMessage("people.verify.done", names), tone: "success" });
      if (mounted.current) onClose();
      void onChanged();
      return;
    } catch (error) {
      if (errorCode(error) === "space_request_changed") setStale(true);
      else setProblem(spaceErrorText(error, names.space));
      await onChanged();
    }
    setBusy(false);
  }

  async function noMatch() {
    setMismatch(true);
    setClearFailed(false);
    if (!member.verified) return;
    // A mark that no longer holds must not stay.
    try {
      await spacesApi.verifyMember(space.id, member.user_id, { verified: false });
    } catch {
      setClearFailed(true);
    }
    await onChanged();
  }

  if (mismatch) {
    return (
      <Dialog
        actions={
          <>
            <Button onClick={() => setMismatch(false)} variant="ghost">
              {t("people.mismatch.back")}
            </Button>
            {organizer ? (
              <Button leadingIcon={<UserMinus />} onClick={onRemove} variant="danger">
                {formatMessage("people.mismatch.remove", names)}
              </Button>
            ) : (
              <Button data-autofocus onClick={onClose} variant="primary">
                {t("spaces.ended.dismiss")}
              </Button>
            )}
          </>
        }
        icon={<TriangleAlert />}
        key="mismatch"
        onOpenChange={(open) => !open && onClose()}
        open
        title={t("people.mismatch.title")}
        tone="danger"
      >
        <p className="text-ink" role="alert">
          {formatMessage(
            organizer
              ? "people.mismatch.owner"
              : member.role === "owner"
                ? "people.mismatch.organizer"
                : "people.mismatch.member",
            names,
          )}
        </p>
        {clearFailed ? (
          <Callout className="mt-3" role="alert" tone="warning">
            {formatMessage("people.verify.clearFailed", names)}
          </Callout>
        ) : null}
      </Dialog>
    );
  }

  return (
    <Dialog
      actions={
        <>
          <Button disabled={busy || changed} onClick={() => void noMatch()}>
            {t("people.request.different")}
          </Button>
          <Button disabled={changed} loading={busy} onClick={() => void match()} variant="primary">
            {t("people.request.same")}
          </Button>
        </>
      }
      icon={<ShieldCheck />}
      key="compare"
      onOpenChange={(open) => !open && onClose()}
      open
      title={formatMessage("people.verify.title", names)}
    >
      <div className="grid gap-4">
        <p className="text-ink">{formatMessage("people.verify.body", names)}</p>
        <SafetyEmojis emojis={shown} />
        <p className="text-sm">{formatMessage("people.verify.where", names)}</p>
        {changed || stale ? (
          <Callout
            action={
              changed ? (
                <Button
                  onClick={() => {
                    setShown(current);
                    setStale(false);
                  }}
                  size="sm"
                >
                  {t("people.mismatch.back")}
                </Button>
              ) : null
            }
            role="alert"
            tone="warning"
          >
            {t("people.verify.changed")}
          </Callout>
        ) : null}
        {problem ? (
          <Callout role="alert" tone="danger">
            {problem}
          </Callout>
        ) : null}
      </div>
    </Dialog>
  );
}
