import { ArrowLeft, CircleCheck, UsersRound } from "lucide-react";
import type { ReactNode } from "react";
import { useEffect, useRef, useState } from "react";
import type { SpaceJoin, SpaceJoinPreview } from "../../../api/spaces";
import { spacesApi } from "../../../api/spaces";
import { Button } from "../../../components/Button";
import { Callout } from "../../../components/Callout";
import { Input } from "../../../components/Input";
import { LoadingState } from "../../../components/States";
import { t } from "../../../i18n/dictionary";
import { formatDay, formatMessage, formatNumber } from "../../../lib/format";
import { errorCode } from "../../onboarding/apiErrors";
import { HeroIcon, SetupFrame } from "../../onboarding/SetupFrame";
import { SafetyEmojis } from "../people/SafetyEmojis";
import { spaceErrorText } from "../people/spaceErrors";
import { useLiveResource } from "../people/useLiveResource";
import { SpaceTile } from "../SpaceTile";
import type { SpacesData } from "../spaceModel";
import { mountedSharedSpaces, pendingJoins, spaceName } from "../spaceModel";
import { useSpaces } from "../spacesStore";
import { CancelJoinDialog } from "./CancelJoinDialog";
import { inviteLink } from "./inviteLink";
import type { InvitationBlock } from "./joinModel";
import {
  inviterName,
  isReadmission,
  isUnfinishedJoin,
  isWaitingJoin,
  joinFailureText,
  offerTitle,
  previewBlock,
  refusalBlock,
} from "./joinModel";

const pollMs = 5_000;

export type InvitePageProps = {
  /** The invitation as `POST /spaces/joins(/preview)` takes it; null when the address had none. A secret: not logged. */
  link: string | null;
  /** The cloud exists but is closed on this device: it has to be unlocked, not connected. */
  locked?: boolean;
  /** This device has a cloud of its own; without one it has to be set up before joining. */
  member: boolean;
  onBack: () => void;
  /** The request was sent, or the space is here: go to it (or to Mi espacio while it is pending). */
  onOpenSpace: (spaceId: string) => void;
  /** Opens the first run (or the unlock screen) for someone without a cloud. */
  onSetUp: () => void;
};

/** `/invite`: who invites to what, asking to join, and how the request goes until the space opens. */
export function InvitePage({ link, locked = false, member, onBack, onOpenSpace, onSetUp }: InvitePageProps) {
  // Pasted here, for a page that was reloaded: also in memory only.
  const [pasted, setPasted] = useState<{ after: string | null; link: string } | null>(null);
  // A link that arrives later wins over the pasted one.
  const active = pasted && pasted.after === link ? pasted.link : link;
  // Counts the links, so each one starts from nothing without the secret being a key.
  const shown = useRef({ link: active, turn: 0 });
  if (shown.current.link !== active) shown.current = { link: active, turn: shown.current.turn + 1 };

  if (!active) {
    return <NoInvitation member={member} onBack={onBack} onLink={(next) => setPasted({ after: link, link: next })} />;
  }
  return (
    <Invitation
      key={shown.current.turn}
      link={active}
      locked={locked}
      member={member}
      onBack={onBack}
      onOpenSpace={onOpenSpace}
      onSetUp={onSetUp}
    />
  );
}

function NoInvitation({
  member,
  onBack,
  onLink,
}: {
  member: boolean;
  onBack: () => void;
  onLink: (link: string) => void;
}) {
  const [text, setText] = useState("");
  const [invalid, setInvalid] = useState(false);
  return (
    <SetupFrame
      description={t("joinSpace.none")}
      hero={
        <HeroIcon>
          <UsersRound />
        </HeroIcon>
      }
      stepKey="none"
      title={t("route.invite.title")}
      width="md"
    >
      {/* Without a cloud, setup comes first, and it only comes back to a link that was opened. */}
      {member ? (
        <form
          className="mb-6 grid gap-3"
          onSubmit={(event) => {
            event.preventDefault();
            const pasted = inviteLink(text);
            if (pasted) onLink(pasted);
            else setInvalid(true);
          }}
        >
          <Input
            autoComplete="off"
            error={invalid ? t("joinSpace.invalid") : undefined}
            label={t("joinSpace.paste.label")}
            onChange={(event) => {
              setText(event.target.value);
              setInvalid(false);
            }}
            spellCheck={false}
            value={text}
          />
          <Button className="justify-self-start" disabled={!text.trim()} type="submit" variant="primary">
            {t("joinSpace.paste.submit")}
          </Button>
        </form>
      ) : null}
      <Button leadingIcon={<ArrowLeft />} onClick={onBack} variant={member ? "ghost" : "secondary"}>
        {t("joinSpace.back")}
      </Button>
    </SetupFrame>
  );
}

function Invitation({ link, locked, member, onBack, onOpenSpace, onSetUp }: InvitePageProps & { link: string }) {
  const { data: spaces } = useSpaces();
  const preview = useLiveResource(() => spacesApi.previewJoin(link), "preview", pollMs);
  const [asked, setAsked] = useState<SpaceJoin | null>(null);
  const live = useLiveResource(() => spacesApi.getJoin(asked?.id ?? ""), asked?.id ?? null, pollMs);
  const [cancelled, setCancelled] = useState<string | null>(null);
  const join = live.data ?? asked;

  // Opening the link again finds the request that is already under way.
  const underWay = asked || !preview.data ? undefined : findJoin(spaces, preview.data, cancelled);
  useEffect(() => {
    if (underWay) setAsked(underWay);
  }, [underWay]);

  if (join) {
    return (
      <JoinProgress
        gone={errorCode(live.error) === "space_not_found"}
        join={join}
        onBack={onBack}
        onCancelled={() => {
          setCancelled(join.id);
          setAsked(null);
        }}
        onOpenSpace={onOpenSpace}
        spaces={spaces}
      />
    );
  }

  if (!preview.data) {
    const invalid = errorCode(preview.error) === "space_invite_invalid";
    return (
      <SetupFrame
        hero={
          <HeroIcon tone={preview.error ? "warning" : "accent"}>
            <UsersRound />
          </HeroIcon>
        }
        stepKey="reading"
        title={t("route.invite.title")}
        width="md"
      >
        {preview.error ? (
          <div className="grid gap-5">
            <Callout role="alert" tone={invalid ? "warning" : "danger"}>
              {invalid ? t("joinSpace.invalid") : spaceErrorText(preview.error, t("spaces.unnamed"))}
            </Callout>
            <div className="flex flex-wrap gap-2">
              {invalid ? null : (
                <Button onClick={() => void preview.refresh()} variant="primary">
                  {t("common.retry")}
                </Button>
              )}
              <Button leadingIcon={<ArrowLeft />} onClick={onBack} variant={invalid ? "primary" : "ghost"}>
                {t("joinSpace.back")}
              </Button>
            </div>
          </div>
        ) : (
          <LoadingState label={t("joinSpace.loading")} />
        )}
      </SetupFrame>
    );
  }

  return (
    <Offer
      cancelled={cancelled !== null}
      link={link}
      locked={locked === true}
      member={member}
      onAsked={setAsked}
      onBack={onBack}
      onOpenSpace={onOpenSpace}
      onRefused={preview.refresh}
      onSetUp={onSetUp}
      preview={preview.data}
      spaces={spaces}
    />
  );
}

/** What the invitation offers, with the one thing that can be done about it. */
function Offer({
  cancelled,
  link,
  locked,
  member,
  onAsked,
  onBack,
  onOpenSpace,
  onRefused,
  onSetUp,
  preview,
  spaces,
}: {
  cancelled: boolean;
  link: string;
  locked: boolean;
  member: boolean;
  onAsked: (join: SpaceJoin) => void;
  onBack: () => void;
  onOpenSpace: (spaceId: string) => void;
  onRefused: () => Promise<void>;
  onSetUp: () => void;
  preview: SpaceJoinPreview;
  spaces: SpacesData | null;
}) {
  const [busy, setBusy] = useState(false);
  const [refused, setRefused] = useState<InvitationBlock | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const names = { owner: inviterName(preview), space: preview.space.name };
  const said = previewBlock(preview);
  // `notReady` passes by itself: only the preview of now counts for it.
  const block = said ?? (refused === "notReady" ? null : refused);
  const setUp = !member && (block === null || block === "notReady");
  const here = block === "already" || block === "own" ? spaceHere(preview, spaces) : null;
  const canAsk = !setUp && block === null;
  // What is in the space is only promised with an invitation that can be used, now or in a while.
  const promising = block === null || block === "notReady" || block === "limit";

  async function ask() {
    setBusy(true);
    setProblem(null);
    try {
      onAsked(await spacesApi.join(link));
      return;
    } catch (error) {
      const next = refusalBlock(errorCode(error));
      setRefused(next);
      if (next === null || next === "notReady") setProblem(spaceErrorText(error, names.space));
      await onRefused();
    }
    setBusy(false);
  }

  return (
    <SetupFrame
      description={
        promising ? (
          <>
            <p>{t("joinSpace.body")}</p>
            <p className="mt-1">{t("joinSpace.private")}</p>
          </>
        ) : undefined
      }
      hero={<SpaceTile color={preview.space.color ?? ""} name={preview.space.name} size="lg" />}
      stepKey="offer"
      title={offerTitle(preview, block)}
      width="md"
    >
      <div className="grid gap-5">
        {setUp ? (
          <Callout tone="info">{t(locked ? "joinSpace.unlock.body" : "joinSpace.setUp.body")}</Callout>
        ) : block ? (
          <Callout role="status" tone={toneOf(block)}>
            {blockText(block, names, spaces)}
          </Callout>
        ) : (
          <p className="text-sm text-ink-muted">
            {cancelled ? `${t("joinSpace.cancelled")} ` : null}
            {formatMessage("joinSpace.expires", { date: formatDay(preview.expires_at) })}
          </p>
        )}
        {problem ? (
          <Callout role="alert" tone="danger">
            {problem}
          </Callout>
        ) : null}
        <div className="grid gap-2.5">
          {setUp ? (
            <Button className="w-full" onClick={onSetUp} size="lg" variant="primary">
              {t(locked ? "joinSpace.unlock" : "joinSpace.setUp")}
            </Button>
          ) : null}
          {canAsk || (block === "notReady" && !setUp) ? (
            <Button
              className="w-full"
              disabled={!canAsk}
              loading={busy}
              onClick={() => void ask()}
              size="lg"
              variant="primary"
            >
              {t(cancelled ? "joinSpace.askAgain" : "joinSpace.ask")}
            </Button>
          ) : null}
          {here ? (
            <Button className="w-full" onClick={() => onOpenSpace(here.id)} size="lg" variant="primary">
              {formatMessage("joinSpace.open", { space: here.name })}
            </Button>
          ) : null}
          <BackButton only={!setUp && !here && block !== null && block !== "notReady"} onBack={onBack}>
            {t(block && !setUp ? "joinSpace.back" : "joinSpace.later")}
          </BackButton>
        </div>
      </div>
    </SetupFrame>
  );
}

function BackButton({ children, only, onBack }: { children: string; only: boolean; onBack: () => void }) {
  return (
    <Button
      className={only ? "w-full" : "justify-self-center"}
      onClick={onBack}
      size={only ? "lg" : "md"}
      variant={only ? "primary" : "ghost"}
    >
      {children}
    </Button>
  );
}

/** The request after it was sent, until the space opens or it is known that it will not. */
function JoinProgress({
  gone,
  join,
  onBack,
  onCancelled,
  onOpenSpace,
  spaces,
}: {
  /** The engine does not have it any more. */
  gone: boolean;
  join: SpaceJoin;
  onBack: () => void;
  onCancelled: () => void;
  onOpenSpace: (spaceId: string) => void;
  spaces: SpacesData | null;
}) {
  const [cancelling, setCancelling] = useState(false);
  const names = { owner: inviterName(join), space: join.space.name };
  const here = mountedSharedSpaces(spaces).some((space) => space.id === join.space_id);
  // It opens as soon as it exists here and goes on downloading inside.
  const ready = !gone && (join.state === "completed" || (isUnfinishedJoin(join) && here));
  const openRef = useRef(onOpenSpace);
  openRef.current = onOpenSpace;
  const opened = useRef(false);
  useEffect(() => {
    if (!ready || opened.current) return;
    opened.current = true;
    openRef.current(join.space_id);
  }, [join.space_id, ready]);

  const wasCancelled = join.state === "cancelled";
  const cancelledRef = useRef(onCancelled);
  cancelledRef.current = onCancelled;
  useEffect(() => {
    // From another window: back to the invitation, which can still be used.
    if (wasCancelled) cancelledRef.current();
  }, [wasCancelled]);

  const tile = <SpaceTile color={join.space.color ?? ""} name={join.space.name} size="lg" />;
  const back = (variant: "ghost" | "primary") => (
    <Button onClick={onBack} variant={variant}>
      {t("joinSpace.back")}
    </Button>
  );

  if (ready) {
    return (
      <Progress
        body={t("joinSpace.downloading.body")}
        hero={tile}
        step="ready"
        title="joinSpace.ready.title"
        {...names}
      >
        <Button leadingIcon={<CircleCheck />} onClick={() => onOpenSpace(join.space_id)} variant="primary">
          {formatMessage("joinSpace.open", names)}
        </Button>
      </Progress>
    );
  }

  if (!gone && isWaitingJoin(join)) {
    return (
      <Progress
        body={formatMessage("joinSpace.waiting.body", names)}
        hero={tile}
        step="waiting"
        title="joinSpace.waiting.title"
        {...names}
      >
        <p className="text-sm text-ink-muted">
          {formatMessage("joinSpace.waiting.until", { date: formatDay(join.expires_at) })}
        </p>
        {join.safety_emojis.length > 0 ? (
          <div className="grid gap-2">
            <p className="text-sm text-ink-muted">{formatMessage("joinSpace.waiting.emojis", names)}</p>
            <SafetyEmojis emojis={join.safety_emojis} />
          </div>
        ) : null}
        <div className="flex flex-wrap gap-2">
          {back("primary")}
          <Button onClick={() => setCancelling(true)} variant="ghost">
            {t("joinSpace.waiting.cancel")}
          </Button>
        </div>
        {cancelling ? (
          <CancelJoinDialog join={join} onCancelled={onCancelled} onClose={() => setCancelling(false)} />
        ) : null}
      </Progress>
    );
  }

  if (!gone && isReadmission(join)) {
    return (
      <Progress
        body={formatMessage("joinSpace.readmission.body", names)}
        hero={tile}
        step="readmission"
        title="joinSpace.readmission.title"
        {...names}
      >
        {join.safety_emojis.length > 0 ? <SafetyEmojis emojis={join.safety_emojis} /> : null}
        <p className="text-sm text-ink-muted">{t("joinSpace.readmission.later")}</p>
        <div>{back("primary")}</div>
      </Progress>
    );
  }

  if (!gone && isUnfinishedJoin(join)) {
    return (
      <Progress
        body={formatMessage("joinSpace.joining.body", names)}
        hero={tile}
        step="joining"
        title="joinSpace.joining.title"
        {...names}
      >
        <LoadingState className="min-h-0 py-2" label={t("joinSpace.state.joining")} />
        <div>{back("primary")}</div>
      </Progress>
    );
  }

  return (
    <Progress
      body={gone ? t("joinSpace.ended.gone") : joinFailureText(join)}
      hero={tile}
      step="ended"
      title="joinSpace.ended.title"
      {...names}
    >
      <div>{back("primary")}</div>
    </Progress>
  );
}

function Progress({
  body,
  children,
  hero,
  owner,
  space,
  step,
  title,
}: {
  body: string;
  children: ReactNode;
  hero: ReactNode;
  owner: string;
  space: string;
  step: string;
  title:
    | "joinSpace.ended.title"
    | "joinSpace.joining.title"
    | "joinSpace.readmission.title"
    | "joinSpace.ready.title"
    | "joinSpace.waiting.title";
}) {
  return (
    <SetupFrame description={body} hero={hero} stepKey={step} title={formatMessage(title, { owner, space })} width="md">
      <div className="grid gap-5">{children}</div>
    </SetupFrame>
  );
}

function toneOf(block: InvitationBlock): "info" | "warning" {
  return block === "already" || block === "own" || block === "notReady" ? "info" : "warning";
}

function blockText(block: InvitationBlock, names: { owner: string; space: string }, spaces: SpacesData | null): string {
  switch (block) {
    case "already":
      return t("joinSpace.blocked.already");
    case "expired":
      return formatMessage("joinSpace.blocked.expired", names);
    case "former":
      return formatMessage("joinSpace.blocked.former", names);
    case "invalid":
      return t("joinSpace.invalid");
    case "limit":
      return formatMessage(
        pendingJoins(spaces).length > 0 ? "joinSpace.blocked.limit.requests" : "joinSpace.blocked.limit",
        { count: formatNumber(spaces?.limit || 4) },
      );
    case "notReady":
      return t("joinSpace.preparing");
    case "own":
      return t("joinSpace.blocked.own");
    case "used":
      return formatMessage("joinSpace.blocked.used", names);
  }
}

/** The space of the invitation, when it is on this device. */
function spaceHere(preview: SpaceJoinPreview, spaces: SpacesData | null): { id: string; name: string } | null {
  const space = mountedSharedSpaces(spaces).find((candidate) => candidate.id === preview.space_id);
  return space ? { id: space.id, name: spaceName(space) } : null;
}

/**
 * The request to join this space that is under way. As in the engine, one that nobody answered, or whose invitation
 * ran out of time, gives way to a newer invitation of the same space: that one is offered instead.
 */
function findJoin(spaces: SpacesData | null, preview: SpaceJoinPreview, except: string | null): SpaceJoin | undefined {
  const now = Date.now();
  const givesWay = (join: SpaceJoin) =>
    (isWaitingJoin(join) || Date.parse(join.expires_at) <= now) &&
    Date.parse(preview.expires_at) > Date.parse(join.expires_at);
  return spaces?.joins.find(
    (join) => join.space_id === preview.space_id && join.id !== except && isUnfinishedJoin(join) && !givesWay(join),
  );
}
