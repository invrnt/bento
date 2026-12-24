import { Bell, CircleX, KeyRound, Link2, Pencil, UserMinus, UserPlus, UsersRound, Wrench } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import type { Space, SpaceInvite, SpaceMember } from "../../../api/spaces";
import { spacesApi } from "../../../api/spaces";
import { Button } from "../../../components/Button";
import { Callout } from "../../../components/Callout";
import { Spinner } from "../../../components/Spinner";
import { ErrorState, LoadingState } from "../../../components/States";
import { showToast } from "../../../components/Toast";
import { t } from "../../../i18n/dictionary";
import { formatBytes, formatMessage, formatNumber } from "../../../lib/format";
import { SettingsCard } from "../../settings/SettingsCard";
import { SpaceTile } from "../SpaceTile";
import { peopleCount, spaceName } from "../spaceModel";
import { useSpaces } from "../spacesStore";
import { AdmitCard } from "./AdmitCard";
import type { Guest } from "./admission";
import { admissionEnd, approvedGuest, introducedThemselves } from "./admission";
import { ConfirmDialog } from "./ConfirmDialog";
import { EditSpaceDialog } from "./EditSpaceDialog";
import { DeleteSpaceDialog, LeaveSpaceDialog } from "./EndSpaceDialogs";
import { InvitationList } from "./InvitationList";
import { InviteDialog } from "./InviteDialog";
import { MemberList } from "./MemberList";
import { repairForecast } from "./repair";
import { SpaceExit, SpaceSettings } from "./SpaceSettings";
import { spaceErrorText } from "./spaceErrors";
import type { People } from "./usePeople";
import { organizerName, personName, usePeople } from "./usePeople";
import { VerifyDialog } from "./VerifyDialog";

/** `MAX_SPACE_MEMBERS` of the engine, the organizer included. */
const maxPeople = 10;
/** For a toast with more than one sentence to read. */
const longToastMs = 12_000;

export type SpacePeoplePageProps = { space: Space };

type OpenDialog =
  | { kind: "delete" | "edit" | "leave" | "repair" }
  | { invite: SpaceInvite; kind: "cancel" }
  | { invite: SpaceInvite | null; kind: "invite" }
  | { kind: "remove" | "verify"; member: SpaceMember };

/** `/spaces/<id>/people`: who is in the space, who asks to join, the open invitations and the space's settings. */
export function SpacePeoplePage({ space }: SpacePeoplePageProps) {
  const [dialog, setDialog] = useState<OpenDialog | null>(null);
  const people = usePeople(space);
  const { failed, refresh: refreshSpaces } = useSpaces();
  const listRef = useRef<HTMLDivElement | null>(null);
  const name = spaceName(space);
  const names = { space: name };
  const organizer = space.role === "owner";
  const ending = space.leaving || space.deleting;
  const members = people.data?.members ?? [];
  const invites = people.data?.invites ?? [];
  const requests = invites.flatMap((invite) =>
    invite.approved || invite.outcome
      ? []
      : invite.requests.filter((request) => request.state === "pending").map((request) => ({ invite, request })),
  );
  const listedInvites = invites.filter((invite) => invite.state === "open" || invite.state === "approved");
  const full = Math.max(members.length, space.members_count) >= maxPeople;
  // Repairing now has a price: something may be lost, and whoever sent the missing key may have to go.
  const keyLost = space.error?.code === "space_keys_missing";
  const forecast = repairForecast(space, name);
  const close = () => setDialog(null);

  async function refresh() {
    await Promise.all([people.refresh(), refreshSpaces()]);
  }

  const removal = useRemovals(space, failed);
  useArrivals(people.data, name, dialog?.kind === "invite" || dialog?.kind === "cancel");

  // What was acted on (a request, a row with its menu) goes away: the focus stays on the list of people.
  const acted = useRef(false);
  // biome-ignore lint/correctness/useExhaustiveDependencies: what is on screen is the trigger; the effect does not read it
  useEffect(() => {
    if (!acted.current || dialog !== null || document.activeElement !== document.body) return;
    acted.current = false;
    listRef.current?.focus({ preventScroll: true });
  }, [dialog, members.length, removal.ids, requests.length]);

  async function unverify(member: SpaceMember) {
    try {
      await spacesApi.verifyMember(space.id, member.user_id, { verified: false });
      showToast({ message: formatMessage("people.verify.cleared", { name: personName(member) }) });
    } catch (error) {
      showToast({ message: spaceErrorText(error, name), tone: "danger" });
    }
    await people.refresh();
  }

  /** The member as the last answer has them, so an open dialog compares the emojis of now. */
  const latest = (member: SpaceMember) => members.find((other) => other.user_id === member.user_id) ?? member;

  return (
    <div className="mx-auto grid w-full max-w-3xl gap-4 pb-16">
      <header className="mb-2 flex flex-wrap items-center gap-4">
        <SpaceTile color={space.color ?? ""} name={name} size="lg" />
        <div className="min-w-0 flex-1 basis-48">
          <h1 className="truncate text-2xl font-semibold tracking-tighter text-ink">{name}</h1>
          <p className="text-base text-ink-muted">
            {/* The same people as in the list below: while leaving, the space may count one less. */}
            {[peopleCount(members.length || space.members_count), formatBytes(space.usage.bytes)]
              .filter(Boolean)
              .join(" · ")}
          </p>
        </div>
        {organizer && !ending ? (
          <Button leadingIcon={<Pencil />} onClick={() => setDialog({ kind: "edit" })} size="sm">
            {t("people.edit")}
          </Button>
        ) : null}
      </header>

      {ending ? (
        <Callout
          action={
            space.leaving ? (
              <Button onClick={() => setDialog({ kind: "leave" })} size="sm">
                {t("people.leaving.again")}
              </Button>
            ) : null
          }
          icon={<Spinner />}
          role="status"
          title={formatMessage(space.deleting ? "people.deleting" : "people.leaving", names)}
          tone="info"
        >
          {t(space.deleting ? "people.deleting.body" : "people.leaving.body")}
        </Callout>
      ) : null}

      {keyLost && !ending && !space.repairing ? (
        <Callout
          action={
            organizer ? (
              <Button leadingIcon={<Wrench />} onClick={() => setDialog({ kind: "repair" })} size="sm">
                {t("people.repair")}
              </Button>
            ) : null
          }
          icon={<KeyRound />}
          title={formatMessage("people.repair.needed", names)}
          tone="warning"
        >
          {organizer
            ? formatMessage("people.repair.lost.body", names)
            : formatMessage("people.repair.needed.member", { owner: organizerName(space) })}
        </Callout>
      ) : null}

      <p className="sr-only" role="status">
        {requests
          .map(({ request }) => formatMessage("people.request.wants", { name: personName(request), space: name }))
          .join(". ")}
      </p>
      {requests.length > 0 && !ending ? (
        <SettingsCard description={t("people.requests.body")} icon={<Bell />} title={t("people.requests.title")}>
          {requests.map(({ invite, request }) => (
            <div className="px-5 py-4" key={`${invite.id}:${request.user_id}`}>
              <AdmitCard
                invite={invite}
                onAdmitted={() => undefined}
                onChanged={() => {
                  acted.current = true;
                  return refresh();
                }}
                request={request}
                space={space}
              />
            </div>
          ))}
        </SettingsCard>
      ) : null}

      <div className="rounded-lg outline-none" ref={listRef} tabIndex={-1}>
        <SettingsCard
          action={
            organizer && !ending ? (
              <Button
                disabled={full}
                leadingIcon={<UserPlus />}
                onClick={() => setDialog({ invite: null, kind: "invite" })}
                variant="primary"
              >
                {t("people.invite")}
              </Button>
            ) : null
          }
          description={
            organizer && full
              ? formatMessage("people.full", { count: formatNumber(maxPeople) })
              : organizer && members.length === 1
                ? t("people.alone")
                : null
          }
          icon={<UsersRound />}
          title={t("people.title")}
        >
          {people.data ? (
            <MemberList
              locked={ending}
              members={members}
              onRemove={(member) => setDialog({ kind: "remove", member })}
              onUnverify={(member) => void unverify(member)}
              onVerify={(member) => setDialog({ kind: "verify", member })}
              removing={removal.ids}
              space={space}
            />
          ) : people.error ? (
            <div className="p-5">
              <ErrorState
                body={spaceErrorText(people.error, name)}
                onRetry={() => void people.refresh()}
                title={t("people.loadFailed")}
              />
            </div>
          ) : (
            <LoadingState label={t("people.loading")} />
          )}
        </SettingsCard>
      </div>

      {listedInvites.length > 0 && !ending ? (
        <SettingsCard description={t("people.invitations.body")} icon={<Link2 />} title={t("people.invitations.title")}>
          <InvitationList
            invites={listedInvites}
            members={members}
            onCancel={(invite) => setDialog({ invite, kind: "cancel" })}
            onShow={(invite) => setDialog({ invite, kind: "invite" })}
            space={name}
          />
        </SettingsCard>
      ) : null}

      {ending ? null : (
        <>
          <SpaceSettings onChanged={refreshSpaces} onRepair={() => setDialog({ kind: "repair" })} space={space} />
          <SpaceExit
            onDelete={() => setDialog({ kind: "delete" })}
            onLeave={() => setDialog({ kind: "leave" })}
            space={space}
          />
        </>
      )}

      {dialog?.kind === "edit" ? <EditSpaceDialog onClose={close} onDone={refreshSpaces} space={space} /> : null}
      {dialog?.kind === "leave" ? <LeaveSpaceDialog onClose={close} onDone={refreshSpaces} space={space} /> : null}
      {dialog?.kind === "delete" ? <DeleteSpaceDialog onClose={close} onDone={refreshSpaces} space={space} /> : null}
      {dialog?.kind === "invite" ? (
        <InviteDialog
          invite={dialog.invite}
          onClose={() => {
            close();
            void refresh();
          }}
          space={space}
        />
      ) : null}
      {dialog?.kind === "verify" ? (
        <VerifyDialog
          member={latest(dialog.member)}
          onChanged={people.refresh}
          onClose={close}
          onRemove={() => setDialog({ kind: "remove", member: dialog.member })}
          space={space}
        />
      ) : null}
      {dialog?.kind === "remove" ? (
        <ConfirmDialog
          confirmLabel={t("people.remove.confirm")}
          errorText={(error) => spaceErrorText(error, name)}
          icon={<UserMinus />}
          onClose={close}
          onConfirm={async () => {
            await spacesApi.removeMember(space.id, dialog.member.user_id);
            await refresh();
            acted.current = true;
            removal.start(dialog.member.user_id, personName(dialog.member));
          }}
          title={formatMessage("people.remove.title", { ...names, name: personName(dialog.member) })}
        >
          <p className="text-ink">{formatMessage("people.remove.body", names)}</p>
          <p className="font-medium text-ink">{t("people.remove.final")}</p>
        </ConfirmDialog>
      ) : null}
      {dialog?.kind === "cancel" ? (
        <CancelInvitationDialog
          // Someone may be let in from another device while it is being asked.
          invite={invites.find((invite) => invite.id === dialog.invite.id) ?? dialog.invite}
          members={members}
          onClose={close}
          onDone={refresh}
          space={space}
        />
      ) : null}
      {dialog?.kind === "repair" ? (
        <ConfirmDialog
          confirmLabel={t(keyLost ? "people.repair.lost.confirm" : "people.repair.confirm")}
          errorText={(error) => spaceErrorText(error, name)}
          icon={<Wrench />}
          onClose={close}
          onConfirm={async () => {
            await spacesApi.repair(space.id);
            await refresh();
          }}
          title={formatMessage("people.repair.title", names)}
          tone={keyLost ? "danger" : "default"}
        >
          {keyLost ? (
            <>
              <p className="text-ink">{formatMessage("people.repair.lost.body", names)}</p>
              <p className="font-medium text-ink">{forecast.who}</p>
              {forecast.content ? <p className="text-ink">{forecast.content}</p> : null}
            </>
          ) : (
            <p className="text-ink">{formatMessage("people.repair.explain", names)}</p>
          )}
        </ConfirmDialog>
      ) : null}
    </div>
  );
}

/**
 * What cancelling means depends on who was let in: nobody yet, only the link stops working; someone who was already in,
 * they stay without their access; someone new, they do not get in, and can be invited again unless their Bento had
 * introduced itself. That is only sure when the engine has their keys: they may be on their way.
 */
function CancelInvitationDialog({
  invite,
  members,
  onClose,
  onDone,
  space,
}: {
  invite: SpaceInvite;
  members: SpaceMember[];
  onClose: () => void;
  onDone: () => Promise<void>;
  space: Space;
}) {
  const { approved } = invite;
  const names = { name: personName(approved), space: spaceName(space) };
  const newcomer = approved !== null && !members.some((member) => member.user_id === approved.user_id);
  const copy = newcomer
    ? {
        body: formatMessage(
          introducedThemselves(invite) ? "people.access.cancel.final" : "people.access.cancel.body",
          names,
        ),
        confirm: t("people.access.cancel.confirm"),
        done: formatMessage("people.access.cancelled", names),
        title: formatMessage("people.access.cancel.title", names),
      }
    : {
        body: approved ? formatMessage("people.readmit.cancel.body", names) : t("people.invitation.cancel.body"),
        confirm: t("people.invitation.cancel.confirm"),
        done: t("people.invitation.cancelled"),
        title: approved ? formatMessage("people.readmit.cancel.title", names) : t("people.invitation.cancel.title"),
      };
  return (
    <ConfirmDialog
      cancelLabel={t("people.keep")}
      confirmLabel={copy.confirm}
      errorText={(error) => spaceErrorText(error, names.space)}
      icon={<CircleX />}
      onClose={onClose}
      onConfirm={async () => {
        await spacesApi.revokeInvite(space.id, invite.id);
        showToast({ message: copy.done });
        await onDone();
      }}
      title={copy.title}
    >
      <p className="text-ink">{copy.body}</p>
    </ConfirmDialog>
  );
}

/** Removals asked for here: done, and said so, only once the space no longer lists the person as being removed. */
function useRemovals(space: Space, failed: boolean) {
  const [asked, setAsked] = useState<ReadonlyMap<number, string>>(new Map());
  const name = spaceName(space);

  useEffect(() => {
    if (failed) return;
    const done = [...asked].filter(([id]) => !space.pending_removals.includes(id));
    if (done.length === 0) return;
    for (const [, person] of done) {
      showToast({ message: formatMessage("people.remove.done", { name: person, space: name }), tone: "success" });
    }
    setAsked(new Map([...asked].filter(([id]) => space.pending_removals.includes(id))));
  }, [asked, failed, name, space.pending_removals]);

  const ids = useMemo(() => new Set([...asked.keys(), ...space.pending_removals]), [asked, space.pending_removals]);
  return {
    ids,
    /** After the spaces were read again, so what they say is about this removal. */
    start: (id: number, person: string) => setAsked((current) => new Map(current).set(id, person)),
  };
}

/** Says how it ended for whoever was let in, unless a dialog about the invitation is on screen. */
function useArrivals(people: People | null, space: string, silent: boolean) {
  const waiting = useRef<ReadonlyMap<string, Guest>>(new Map());
  const silentRef = useRef(silent);
  silentRef.current = silent;
  useEffect(() => {
    if (!people) return;
    const granting = new Map<string, Guest>();
    for (const invite of people.invites) {
      // Whom it is for may change when another device let in someone else: the end is told to the first one.
      const guest = waiting.current.get(invite.id) ?? approvedGuest(invite);
      if (!guest) continue;
      if (!invite.outcome) {
        granting.set(invite.id, guest);
        continue;
      }
      // Those that were over before this page was opened are not news.
      if (!waiting.current.has(invite.id) || silentRef.current) continue;
      const end = admissionEnd(invite, guest, people.members, space);
      if (!end) continue;
      showToast({
        durationMs: end.body ? longToastMs : undefined,
        message: end.body ? `${end.title}. ${end.body}` : end.title,
        tone: end.kind === "out" ? undefined : "success",
      });
    }
    waiting.current = granting;
  }, [people, space]);
}
