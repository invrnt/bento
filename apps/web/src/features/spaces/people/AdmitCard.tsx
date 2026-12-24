import { CircleCheck, TriangleAlert } from "lucide-react";
import { useId, useState } from "react";
import type { Space, SpaceInvite, SpaceInviteRequest } from "../../../api/spaces";
import { spacesApi } from "../../../api/spaces";
import { Button } from "../../../components/Button";
import { Callout } from "../../../components/Callout";
import { showToast } from "../../../components/Toast";
import { t } from "../../../i18n/dictionary";
import { cx } from "../../../lib/cx";
import { formatMessage } from "../../../lib/format";
import { PersonAvatar } from "../PersonAvatar";
import { spaceName } from "../spaceModel";
import { SafetyEmojis } from "./SafetyEmojis";
import { spaceErrorText } from "./spaceErrors";
import { personName } from "./usePeople";

export type AdmitCardProps = {
  invite: SpaceInvite;
  /** They were let in; their keys may still take a while. `before`: they were already in and get their access back. */
  onAdmitted: (person: { before: boolean; name: string; userId: number }) => void;
  /** Read the invitations again. */
  onChanged: () => Promise<void>;
  request: SpaceInviteRequest;
  space: Space;
};

/**
 * Someone who asks to join: who they are and whether to let them in. Whoever is already in and lost their keys gets
 * them back only after the emojis were compared, and what is approved is exactly the key those emojis are of.
 */
export function AdmitCard({ invite, onAdmitted, onChanged, request, space }: AdmitCardProps) {
  const titleId = useId();
  const requiredId = useId();
  const sameUser = (keys: { user_id: number }) => keys.user_id === request.user_id;
  const readmission = invite.readmissions.find(sameUser) ?? null;
  const keys = readmission ?? invite.introduced.find(sameUser) ?? null;
  // The answer is about one key: another one has other emojis and has to be compared again.
  const [answer, setAnswer] = useState<{ key: string; same: boolean } | null>(null);
  const [busy, setBusy] = useState<"admit" | "reject" | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const same = keys && answer?.key === keys.sign_pub ? answer.same : null;
  const allowed = readmission ? same === true : same !== false;

  const name = personName(request);
  const names = { name, space: spaceName(space) };

  async function decide(action: "admit" | "reject") {
    setBusy(action);
    setProblem(null);
    try {
      if (action === "admit") {
        await spacesApi.approveRequest(space.id, invite.id, {
          emojis_match: same === true,
          sign_pub: keys?.sign_pub ?? null,
          user_id: request.user_id,
        });
        onAdmitted({ before: readmission !== null, name, userId: request.user_id });
      } else {
        await spacesApi.rejectRequest(space.id, invite.id, request.user_id);
        showToast({ message: formatMessage("people.request.rejected", { name }) });
      }
    } catch (error) {
      setAnswer(null);
      setProblem(spaceErrorText(error, names.space));
    }
    await onChanged();
    setBusy(null);
  }

  return (
    <article aria-labelledby={titleId} className="grid gap-4">
      <div className="flex items-start gap-3.5">
        <PersonAvatar name={name} size="lg" src={spacesApi.avatarUrl(space.id, request.user_id)} />
        <div className="grid min-w-0 gap-0.5">
          <h3 className="break-words text-md font-semibold text-ink" id={titleId}>
            {formatMessage(readmission ? "people.readmit.title" : "people.request.wants", names)}
          </h3>
          {request.username ? <p className="truncate text-sm text-ink-muted">@{request.username}</p> : null}
          {/* The engine does not know it for someone who is already in. */}
          {readmission ? null : (
            <p
              className={cx(
                "mt-1 flex items-start gap-1.5 text-sm [&_svg]:mt-0.5 [&_svg]:size-4 [&_svg]:shrink-0",
                request.is_contact ? "text-success-ink" : "text-warning-ink",
              )}
            >
              {request.is_contact ? <CircleCheck aria-hidden="true" /> : <TriangleAlert aria-hidden="true" />}
              {t(request.is_contact ? "people.request.contact" : "people.request.stranger")}
            </p>
          )}
        </div>
      </div>

      {readmission ? <p className="text-base text-ink">{formatMessage("people.readmit.body", names)}</p> : null}
      {keys ? (
        <div className="grid gap-3 rounded-lg border border-line p-3">
          {readmission ? null : (
            <div>
              <p className="text-sm font-medium text-ink">{t("people.request.compare")}</p>
              <p className="text-sm text-ink-muted">{formatMessage("people.request.compare.body", names)}</p>
            </div>
          )}
          <SafetyEmojis emojis={keys.safety_emojis} />
          <div className="flex flex-wrap gap-2">
            {[true, false].map((value) => (
              <Button
                aria-pressed={same === value}
                className={cx(
                  "aria-pressed:border-transparent",
                  value
                    ? "aria-pressed:bg-success-soft aria-pressed:text-success-ink"
                    : "aria-pressed:bg-danger-soft aria-pressed:text-danger-ink",
                )}
                disabled={busy !== null}
                key={String(value)}
                onClick={() => setAnswer(same === value ? null : { key: keys.sign_pub, same: value })}
                size="sm"
              >
                {t(value ? "people.request.same" : "people.request.different")}
              </Button>
            ))}
          </div>
          {same === false ? (
            <Callout role="alert" title={t("people.mismatch.title")} tone="danger">
              {formatMessage(readmission ? "people.readmit.different" : "people.request.different.body", names)}
            </Callout>
          ) : null}
        </div>
      ) : null}

      {problem ? (
        <Callout role="alert" tone="danger">
          {problem}
        </Callout>
      ) : null}

      <div className="flex flex-wrap items-center gap-2">
        <Button
          aria-describedby={readmission && !allowed ? requiredId : undefined}
          disabled={busy !== null || !allowed}
          loading={busy === "admit"}
          onClick={() => void decide("admit")}
          variant="primary"
        >
          {t(readmission ? "people.readmit.admit" : "people.request.admit")}
        </Button>
        <Button disabled={busy !== null} loading={busy === "reject"} onClick={() => void decide("reject")}>
          {t(readmission ? "people.readmit.reject" : "people.request.reject")}
        </Button>
        {readmission && same === null ? (
          <p className="text-sm text-ink-muted" id={requiredId}>
            {t("people.readmit.required")}
          </p>
        ) : null}
      </div>
    </article>
  );
}
