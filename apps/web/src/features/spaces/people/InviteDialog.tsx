import { Check, CircleCheck, Copy, Share2, UserPlus } from "lucide-react";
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
import { spaceErrorText } from "./spaceErrors";
import { admissionOutcome, personName, usePeople, wasInBefore } from "./usePeople";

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

type Admitted = { before: boolean; name: string; userId: number };

/** "Invita a alguien a Familia": the code and the link; when somebody asks, the same dialog asks whether to admit. */
export function InviteDialog({ invite: existing = null, onClose, space }: InviteDialogProps) {
  const [made, setMade] = useState<SpaceInvite | null>(existing);
  const [problem, setProblem] = useState<string | null>(null);
  const [admitted, setAdmitted] = useState<Admitted | null>(null);
  /** Whoever was let in, still known once the invitation is over. */
  const [lastGuest, setLastGuest] = useState<Admitted | null>(null);
  const people = usePeople(space, pollMs);
  const run = useRef(0);
  const viewRef = useRef<HTMLDivElement | null>(null);
  const name = spaceName(space);

  const create = useCallback(async () => {
    run.current += 1;
    const mine = run.current;
    setMade(null);
    setAdmitted(null);
    setLastGuest(null);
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

  const listed = made ? people.data?.invites.find((invite) => invite.id === made.id) : undefined;
  // Once it was in the list, not being there means that it ended.
  const [seen, setSeen] = useState<string | null>(existing?.id ?? null);
  useEffect(() => {
    if (listed) setSeen(listed.id);
  }, [listed]);
  const over = made !== null && people.data !== null && !listed && seen === made.id;
  const invite = listed ?? made;

  // Another device of the organizer may be the one that let them in.
  const approved = invite?.approved ?? null;
  const guest: Admitted | null =
    admitted ?? (approved ? { before: false, name: personName(approved), userId: approved.user_id } : null);
  const guestId = guest?.userId;
  const guestBefore =
    guest !== null &&
    (guest.before || (invite !== null && wasInBefore(invite, people.data?.members ?? [], guest.userId)));
  const guestName = guest?.name;
  useEffect(() => {
    if (guestId === undefined || guestName === undefined) return;
    // The keys that said "already in" go away once they are replaced: what was seen once stays.
    setLastGuest((last) => ({
      before: guestBefore || (last !== null && last.userId === guestId && last.before),
      name: guestName,
      userId: guestId,
    }));
  }, [guestBefore, guestId, guestName]);
  const person = guest ?? (over ? lastGuest : null);
  const before = guestBefore || (lastGuest !== null && lastGuest.userId === person?.userId && lastGuest.before);
  const requests = person || over ? [] : (invite?.requests.filter((request) => request.state === "pending") ?? []);

  const view = problem
    ? "problem"
    : !invite
      ? "preparing"
      : person
        ? over
          ? admissionOutcome(
              { before, expiresAt: invite.expires_at, userId: person.userId },
              people.data?.members ?? [],
            )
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
  const again = view === "joined" || view === "notJoined" || view === "ended" || view === "closed";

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
                onAdmitted={setAdmitted}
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
                  before || people.data?.members.some((member) => member.user_id === person?.userId)
                    ? "people.granting.member"
                    : "people.granting.body",
                  { date: formatDay(invite?.expires_at), space: name },
                )}
              </p>
            </div>
          </div>
        ) : null}
        {view === "joined" ? (
          <Callout icon={<CircleCheck />} role="status" title={formatMessage("people.joined", names)} tone="success" />
        ) : null}
        {view === "notJoined" ? (
          <Callout role="status" title={formatMessage("people.notJoined", names)} tone="warning">
            {formatMessage("people.notJoined.body", names)}
          </Callout>
        ) : null}
        {view === "ended" ? (
          <Callout role="status" title={formatMessage("people.inviteOver", names)} tone="neutral">
            {formatMessage("people.inviteOver.body", names)}
          </Callout>
        ) : null}
        {view === "closed" ? (
          <Callout role="status" title={t("inviteSpace.closed")} tone="neutral">
            {t("inviteSpace.closed.body")}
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
