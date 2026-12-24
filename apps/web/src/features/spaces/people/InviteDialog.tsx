import { Check, Copy, Share2, UserPlus } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import type { Space, SpaceInvite } from "../../../api/spaces";
import { spacesApi } from "../../../api/spaces";
import { Button } from "../../../components/Button";
import { Callout } from "../../../components/Callout";
import { Dialog } from "../../../components/Dialog";
import { Input } from "../../../components/Input";
import { QrCode } from "../../../components/QrCode";
import { Spinner } from "../../../components/Spinner";
import { LoadingState } from "../../../components/States";
import { t } from "../../../i18n/dictionary";
import { copyText } from "../../../lib/clipboard";
import { rescueFocus } from "../../../lib/focus";
import { formatDay, formatMessage } from "../../../lib/format";
import { errorCode } from "../../onboarding/apiErrors";
import { spaceName } from "../spaceModel";
import { AdmitCard } from "./AdmitCard";
import type { Guest } from "./admission";
import { admissionEnd, approvedGuest, endReason } from "./admission";
import { spaceErrorText } from "./spaceErrors";
import { personName, usePeople } from "./usePeople";

/** A space that was just created or renamed is still being published: how often, and how many times, to ask again. */
const retryMs = 1_000;
const maxRetries = 60;
const pollMs = 5_000;

export type InviteDialogProps = {
  /** An invitation already open, to show its code again. Without it a new one is made. */
  invite?: SpaceInvite | null;
  onClose: () => void;
  space: Space;
};

/** "Invita a alguien a Familia": the code and the link; when somebody asks, the same dialog asks whether to admit. */
export function InviteDialog({ invite: existing = null, onClose, space }: InviteDialogProps) {
  const [made, setMade] = useState<SpaceInvite | null>(existing);
  const [problem, setProblem] = useState<string | null>(null);
  /** Whoever was let in here, or was the first this dialog saw as let in. */
  const [guest, setGuest] = useState<Guest | null>(null);
  const people = usePeople(space, pollMs);
  const run = useRef(0);
  const viewRef = useRef<HTMLDivElement | null>(null);
  const name = spaceName(space);

  const create = useCallback(async () => {
    run.current += 1;
    const mine = run.current;
    setMade(null);
    setGuest(null);
    setProblem(null);
    for (let attempt = 0; ; attempt += 1) {
      try {
        const invite = await spacesApi.createInvite(space.id);
        if (mine === run.current) setMade(invite);
        return;
      } catch (error) {
        if (mine !== run.current) return;
        if (errorCode(error) !== "space_sync_pending" || attempt >= maxRetries) {
          setProblem(spaceErrorText(error, name));
          return;
        }
      }
      await new Promise((resolve) => setTimeout(resolve, retryMs));
      if (mine !== run.current) return;
    }
  }, [name, space.id]);
  const createRef = useRef(create);
  createRef.current = create;

  const hasInvite = existing !== null;
  useEffect(() => {
    // On the next task, so an effect that React runs twice in development does not leave an invitation behind.
    const timer = hasInvite ? undefined : setTimeout(() => void createRef.current(), 0);
    return () => {
      clearTimeout(timer);
      run.current += 1;
    };
  }, [hasInvite]);

  const invite = people.data?.invites.find((listed) => listed.id === made?.id) ?? made;
  const members = people.data?.members ?? [];
  const approved = invite ? approvedGuest(invite) : null;
  const approvedId = approved?.userId;
  const approvedName = approved?.name;
  useEffect(() => {
    // Another device of the organizer let them in. Whom it is for may still change: the end is told to the first one.
    if (approvedId === undefined || approvedName === undefined) return;
    setGuest((current) => current ?? { name: approvedName, userId: approvedId });
  }, [approvedId, approvedName]);
  const person = guest ?? approved;
  const over = invite !== null && invite.outcome !== null;
  const end = invite && person ? admissionEnd(invite, person, members, name) : null;
  const requests = person || over ? [] : (invite?.requests.filter((request) => request.state === "pending") ?? []);

  const view = problem
    ? "problem"
    : !invite
      ? "preparing"
      : person
        ? end
          ? "end"
          : "granting"
        : over
          ? "closed"
          : requests.length > 0
            ? "requests"
            : "code";

  // What had the focus went away with the last view: the next one starts from its top.
  // biome-ignore lint/correctness/useExhaustiveDependencies: `view` is a deliberate re-run trigger; the effect does not read it
  useEffect(() => {
    rescueFocus(viewRef.current);
  }, [view]);

  const names = { name: person?.name ?? "", space: name };
  const again = view === "end" || view === "closed";

  return (
    <Dialog
      actions={
        <>
          {again ? (
            <Button leadingIcon={<UserPlus />} onClick={() => void create()}>
              {t("inviteSpace.another")}
            </Button>
          ) : null}
          {view === "problem" ? <Button onClick={() => void create()}>{t("common.retry")}</Button> : null}
          <Button onClick={onClose} variant={again ? "primary" : "ghost"}>
            {t(again ? "inviteSpace.done" : "common.close")}
          </Button>
        </>
      }
      icon={<UserPlus />}
      onOpenChange={(open) => !open && onClose()}
      open
      size="lg"
      title={formatMessage("inviteSpace.title", { name })}
    >
      <p className="sr-only" role="status">
        {requests
          .map((request) => formatMessage("people.request.wants", { name: personName(request), space: name }))
          .join(". ")}
      </p>
      <div className="grid gap-5 outline-none" ref={viewRef} tabIndex={-1}>
        {view === "problem" ? (
          <Callout role="alert" tone="danger">
            {problem}
          </Callout>
        ) : null}
        {view === "preparing" ? <LoadingState label={t("inviteSpace.preparing")} /> : null}
        {view === "code" && invite ? <InviteCode invite={invite} name={name} /> : null}
        {view === "requests" && invite
          ? requests.map((request) => (
              <AdmitCard
                invite={invite}
                key={request.user_id}
                onAdmitted={setGuest}
                onChanged={people.refresh}
                request={request}
                space={space}
              />
            ))
          : null}
        {view === "granting" ? (
          <div className="flex items-start gap-3 py-4" role="status">
            <Spinner className="mt-1 text-accent-ink" />
            <div>
              <p className="font-medium text-ink">{formatMessage("people.granting", names)}</p>
              <p className="text-sm text-ink-muted">
                {formatMessage(
                  members.some((member) => member.user_id === person?.userId)
                    ? "people.granting.member"
                    : "people.granting.body",
                  { date: formatDay(invite?.expires_at), space: name },
                )}
              </p>
            </div>
          </div>
        ) : null}
        {end ? (
          <Callout role="status" title={end.title} tone={end.kind === "out" ? "neutral" : "success"}>
            {end.body}
          </Callout>
        ) : null}
        {view === "closed" ? (
          <Callout role="status" title={t("inviteSpace.closed")} tone="neutral">
            {[endReason(invite?.outcome ?? null), t("inviteSpace.closed.body")].filter(Boolean).join(" ")}
          </Callout>
        ) : null}
      </div>
    </Dialog>
  );
}

function InviteCode({ invite, name }: { invite: SpaceInvite; name: string }) {
  const [copied, setCopied] = useState<"done" | "failed" | null>(null);
  const link = invite.web_link ?? invite.link;
  const canShare = typeof navigator.share === "function";

  async function share(shared: string) {
    const text = formatMessage("inviteSpace.share.text", { name });
    try {
      // A `bento://` link is not a URL every app takes: it goes in the text.
      await navigator.share(invite.web_link ? { text, url: shared } : { text: `${text} ${shared}` });
    } catch {
      // The person closed the system's sheet; the link is still here to copy.
    }
  }

  return (
    <>
      <div className="grid gap-6 sm:grid-cols-[13.5rem_minmax(0,1fr)] sm:items-center">
        <div className="mx-auto w-full max-w-[13.5rem] rounded-xl border border-line bg-white p-1.5 shadow-xs">
          {invite.qr ? <QrCode label={formatMessage("inviteSpace.qr", { name })} matrix={invite.qr} /> : null}
        </div>
        <div className="grid min-w-0 gap-4">
          <ol aria-label={t("inviteSpace.steps.label")} className="grid gap-2.5 text-base text-ink">
            {([1, 2, 3] as const).map((step) => (
              <li className="flex gap-2.5" key={step}>
                <span
                  aria-hidden="true"
                  className="grid size-6 shrink-0 place-items-center rounded-full bg-accent-soft text-xs font-semibold text-accent-ink"
                >
                  {step}
                </span>
                {t(`inviteSpace.step${step}`)}
              </li>
            ))}
          </ol>
          {link ? (
            <div className="flex flex-wrap gap-2">
              <Button
                data-autofocus
                leadingIcon={copied === "done" ? <Check /> : <Copy />}
                onClick={() => void copyText(link).then((ok) => setCopied(ok ? "done" : "failed"))}
                variant="primary"
              >
                {t(copied === "done" ? "inviteSpace.copied" : "inviteSpace.copy")}
              </Button>
              {canShare ? (
                <Button leadingIcon={<Share2 />} onClick={() => void share(link)}>
                  {t("inviteSpace.share")}
                </Button>
              ) : null}
            </div>
          ) : null}
          <p className="sr-only" role="status">
            {copied === "done" ? t("inviteSpace.copied") : null}
          </p>
          <p className="text-sm text-ink-muted">
            {formatMessage("inviteSpace.expires", { date: formatDay(invite.expires_at) })}
          </p>
        </div>
      </div>
      {copied === "failed" && link ? (
        <Input
          autoFocus
          hint={t("inviteSpace.link.manual")}
          label={t("inviteSpace.link")}
          onFocus={(event) => event.target.select()}
          readOnly
          value={link}
        />
      ) : null}
      <p className="text-sm text-ink-muted">{formatMessage("inviteSpace.sees", { name })}</p>
    </>
  );
}
