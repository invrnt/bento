import { ChevronRight, Clock, Plus, UserMinus, UsersRound } from "lucide-react";
import { useState } from "react";
import type { Space, SpaceJoin } from "../../../api/spaces";
import { spacesApi } from "../../../api/spaces";
import { StatusDot } from "../../../components/Badge";
import { Button } from "../../../components/Button";
import { EmptyState } from "../../../components/States";
import { showToast } from "../../../components/Toast";
import { t } from "../../../i18n/dictionary";
import { formatMessage } from "../../../lib/format";
import { spaceHref } from "../../../lib/spacePath";
import { errorCode } from "../../onboarding/apiErrors";
import { CreateSpaceDialog } from "../../spaces/create/CreateSpaceDialog";
import { CancelJoinDialog } from "../../spaces/join/CancelJoinDialog";
import { isWaitingJoin, joinStateText } from "../../spaces/join/joinModel";
import { spaceErrorText } from "../../spaces/people/spaceErrors";
import { SpaceTile } from "../../spaces/SpaceTile";
import {
  attentionText,
  createBlockedText,
  endedSpaces,
  endedText,
  mountedSharedSpaces,
  pendingJoins,
  spaceDetail,
  spaceName,
} from "../../spaces/spaceModel";
import { useSpaces } from "../../spaces/spacesStore";
import { SettingsCard } from "../SettingsCard";

export type SpacesSectionProps = { onNavigate: (href: string) => void };

/** Ajustes › Espacios, listed only while shared spaces are on: the spaces, the requests to join and creating one. */
export function SpacesSection({ onNavigate }: SpacesSectionProps) {
  const { data, refresh } = useSpaces();
  const [creating, setCreating] = useState(false);
  const [created, setCreated] = useState<Space | null>(null);
  const [cancelling, setCancelling] = useState<SpaceJoin | null>(null);
  if (!data?.enabled) return null;

  const spaces = mountedSharedSpaces(data);
  const waiting = pendingJoins(data);
  // Those that ended badly in the last day are said too; whoever cancelled one knows.
  const failed = data.joins.filter((join) => ["expired", "failed", "rejected"].includes(join.state));
  const joins = [...waiting, ...failed];
  const ended = endedSpaces(data);
  const blocked = createBlockedText(data);

  async function dismiss(space: Space) {
    try {
      await spacesApi.dismiss(space.id);
      await refresh();
    } catch (error) {
      const text =
        errorCode(error) === "space_sync_pending"
          ? spaceErrorText(error, spaceName(space))
          : t("spaces.ended.dismissFailed");
      showToast({ message: text, tone: "danger" });
    }
  }

  // With a request under way there is something here already, and joining comes before creating.
  const onlyAsking = spaces.length === 0 && waiting.length > 0;
  const create = (
    <Button
      disabled={blocked !== null}
      leadingIcon={<Plus />}
      onClick={() => setCreating(true)}
      variant={onlyAsking ? "secondary" : "primary"}
    >
      {t("spacesSettings.create")}
    </Button>
  );

  return (
    <div className="grid gap-4">
      {onlyAsking ? null : spaces.length === 0 ? (
        <EmptyState
          action={create}
          body={blocked ?? t("spacesSettings.empty.body")}
          icon={<UsersRound />}
          size="sm"
          title={t("spacesSettings.empty")}
        />
      ) : (
        <SettingsCard action={create} description={blocked} icon={<UsersRound />} title={t("spacesSettings.title")}>
          <ul className="divide-y divide-line">
            {spaces.map((space) => (
              <li key={space.id}>
                <SpaceRow onOpen={() => onNavigate(spaceHref("/people", space.id))} space={space} />
              </li>
            ))}
          </ul>
        </SettingsCard>
      )}

      {joins.length > 0 ? (
        <SettingsCard icon={<Clock />} title={t("spacesSettings.joins")}>
          <ul className="divide-y divide-line">
            {joins.map((join) => (
              <li className="flex flex-wrap items-center gap-3 px-5 py-3" key={join.id}>
                <SpaceTile color={join.space.color ?? ""} name={join.space.name} />
                <span className="grid min-w-0 flex-1 basis-48">
                  <span className="truncate text-base font-medium text-ink">{join.space.name}</span>
                  <span className="text-sm text-ink-muted">{joinStateText(join)}</span>
                </span>
                {isWaitingJoin(join) ? (
                  <Button
                    aria-label={formatMessage("spacesSettings.joins.cancel", { name: join.space.name })}
                    onClick={() => setCancelling(join)}
                    size="sm"
                  >
                    {t("people.invitation.cancel")}
                  </Button>
                ) : null}
              </li>
            ))}
          </ul>
        </SettingsCard>
      ) : null}

      {onlyAsking ? (
        <div className="flex flex-wrap items-center gap-3 px-1">
          {create}
          {blocked ? <p className="text-sm text-ink-muted">{blocked}</p> : null}
        </div>
      ) : null}

      {ended.length > 0 ? (
        <SettingsCard icon={<UserMinus />} title={t("spacesSettings.ended")}>
          <ul className="divide-y divide-line">
            {ended.map((space) => (
              <li className="flex flex-wrap items-center justify-between gap-3 px-5 py-3" key={space.id}>
                <span className="min-w-0 text-base text-ink">{endedText(space)}</span>
                <Button
                  aria-label={`${endedText(space)}. ${t("spaces.ended.dismiss")}`}
                  onClick={() => void dismiss(space)}
                  size="sm"
                >
                  {t("spaces.ended.dismiss")}
                </Button>
              </li>
            ))}
          </ul>
        </SettingsCard>
      ) : null}

      <p className="px-1 text-sm text-ink-muted">{t("spacesSettings.body")}</p>

      {/* The new space opens after inviting: going there now would take this page, and the dialog, away. */}
      <CreateSpaceDialog
        onClose={() => {
          setCreating(false);
          if (created) onNavigate(spaceHref("/photos", created.id));
          setCreated(null);
        }}
        onCreated={(space) => {
          setCreated(space);
          void refresh();
        }}
        open={creating}
      />
      {cancelling ? (
        <CancelJoinDialog join={cancelling} onCancelled={() => refresh()} onClose={() => setCancelling(null)} />
      ) : null}
    </div>
  );
}

function SpaceRow({ onOpen, space }: { onOpen: () => void; space: Space }) {
  const name = spaceName(space);
  const attention = attentionText(space);
  const detail = [spaceDetail(space), attention].filter(Boolean).join(" · ");
  return (
    <button
      aria-label={`${formatMessage("spacesSettings.open", { name })}. ${detail}`}
      className="focus-ring flex w-full items-center gap-3 px-5 py-3 text-left transition-colors duration-150 hover:bg-hover"
      onClick={onOpen}
      type="button"
    >
      <SpaceTile color={space.color ?? ""} name={name} />
      <span className="grid min-w-0 flex-1">
        <span className="truncate text-base font-medium text-ink">{name}</span>
        <span className="truncate text-sm text-ink-muted">{detail}</span>
      </span>
      {attention ? <StatusDot className="size-2" tone="warning" /> : null}
      <ChevronRight aria-hidden="true" className="size-4 shrink-0 text-ink-subtle" />
    </button>
  );
}
