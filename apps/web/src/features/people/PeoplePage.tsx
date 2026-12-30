import { ScanFace, Settings2 } from "lucide-react";
import { useMemo, useState } from "react";

import type { PeopleApi, PeopleStatus, Person } from "../../api/people";
import { peopleApi } from "../../api/people";
import { ActionContextMenu } from "../../components/ActionContextMenu";
import { Button } from "../../components/Button";
import { Checkbox } from "../../components/Checkbox";
import type { MenuItem } from "../../components/Menu";
import { PageHeader } from "../../components/PageHeader";
import { ProgressBar } from "../../components/ProgressBar";
import { EmptyState, ErrorState, LoadingState } from "../../components/States";
import { t } from "../../i18n/dictionary";
import { formatCount, formatMessage, formatPlural } from "../../lib/format";
import { FaceCrop } from "./FaceCrop";
import { PersonActionsMenu, personMenuLabel, usePersonActions } from "./PersonActions";
import { usePeople } from "./usePeople";

export type PeoplePageProps = {
  api?: PeopleApi;
  onOpenPerson?: (id: string) => void;
  onOpenSettings?: () => void;
};

/** Photos left to analyze, or null when there is nothing to report. */
export function analysisProgress(status: PeopleStatus | null): { done: number; total: number } | null {
  if (!status?.enabled || status.photos === 0 || status.analyzed >= status.photos) return null;
  return { done: status.analyzed, total: status.photos };
}

export function PeoplePage({ api = peopleApi, onOpenPerson, onOpenSettings }: PeoplePageProps) {
  const [showHidden, setShowHidden] = useState(false);
  const list = usePeople(api, showHidden);
  const { loadState, people, status } = list;
  const actions = usePersonActions({
    api,
    onChanged: (previousId, person) => {
      list.replace(previousId, person);
      list.reload();
    },
  });
  const progress = analysisProgress(status);
  const named = useMemo(() => people.filter((person) => person.named), [people]);
  const unnamed = useMemo(() => people.filter((person) => !person.named), [people]);

  return (
    <div className="grid w-full content-start gap-8">
      <PageHeader description={t("people.subtitle")} title={t("people.title")}>
        <div className="flex flex-wrap items-center gap-x-6 gap-y-2">
          {progress ? (
            <div className="grid min-w-56 gap-1.5" role="status">
              <span className="text-sm tabular-nums text-ink-muted">
                {formatMessage("people.analyzing", {
                  done: formatCount(progress.done),
                  total: formatCount(progress.total),
                })}
              </span>
              <ProgressBar label={t("people.title")} value={(progress.done / progress.total) * 100} />
            </div>
          ) : null}
          <Checkbox
            checked={showHidden}
            label={t("people.showHidden")}
            onChange={(event) => setShowHidden(event.currentTarget.checked)}
          />
        </div>
      </PageHeader>

      {loadState === "loading" ? <LoadingState label={t("people.loading")} /> : null}
      {loadState === "error" ? <ErrorState body={t("people.loadError")} onRetry={list.reload} /> : null}
      {loadState === "ready" && people.length === 0 ? (
        <PeopleEmpty onOpenSettings={onOpenSettings} progress={progress} status={status} />
      ) : null}
      {people.length > 0 ? (
        <section aria-label={t("people.listLabel")} className="grid gap-6">
          {[named, unnamed].map((group, index) =>
            group.length > 0 ? (
              <ul
                className="grid grid-cols-[repeat(auto-fill,minmax(8.5rem,1fr))] gap-x-4 gap-y-6"
                // biome-ignore lint/suspicious/noArrayIndexKey: two fixed sections
                key={index}
              >
                {group.map((person) => (
                  <PersonTile
                    items={actions.actionsFor(person, onOpenPerson ? { onOpen: () => onOpenPerson(person.id) } : {})}
                    key={person.id}
                    onName={() => actions.requestName(person)}
                    onOpen={() => onOpenPerson?.(person.id)}
                    person={person}
                  />
                ))}
              </ul>
            ) : null,
          )}
        </section>
      ) : null}
      {actions.dialogs}
    </div>
  );
}

function PeopleEmpty({
  onOpenSettings,
  progress,
  status,
}: {
  onOpenSettings?: () => void;
  progress: { done: number; total: number } | null;
  status: PeopleStatus | null;
}) {
  if (status && !status.enabled) {
    return (
      <EmptyState
        action={
          onOpenSettings ? (
            <Button leadingIcon={<Settings2 />} onClick={onOpenSettings} variant="secondary">
              {t("people.empty.openSettings")}
            </Button>
          ) : undefined
        }
        body={t("people.empty.offBody")}
        icon={<ScanFace />}
        title={t("people.empty.off")}
      />
    );
  }
  if (progress) {
    return (
      <EmptyState
        body={t("people.empty.analyzingBody")}
        icon={<ScanFace />}
        title={formatMessage("people.empty.analyzing", {
          done: formatCount(progress.done),
          total: formatCount(progress.total),
        })}
      />
    );
  }
  const body = status && !status.analyzer_available && status.analyzed === 0 ? "people.empty.waitingDesktop" : null;
  return <EmptyState body={t(body ?? "people.empty.noneBody")} icon={<ScanFace />} title={t("people.empty.none")} />;
}

function PersonTile({
  items,
  onName,
  onOpen,
  person,
}: {
  items: MenuItem[];
  onName: () => void;
  onOpen: () => void;
  person: Person;
}) {
  const photos = formatPlural(person.photo_count, { one: "people.photos.one", other: "people.photos.other" });
  const label = person.named
    ? formatMessage("people.openNamed", { name: person.name ?? "" })
    : formatMessage("people.openUnnamed", { count: photos });

  return (
    <li className="group/person relative flex flex-col items-center gap-2 text-center">
      <ActionContextMenu items={items} label={personMenuLabel(person)}>
        <button
          aria-label={label}
          className="focus-ring rounded-full transition-transform duration-200 hover:scale-[1.03]"
          onClick={onOpen}
          type="button"
        >
          <FaceCrop
            assetId={person.cover?.asset_id}
            box={person.cover?.box}
            className={person.hidden ? "opacity-50" : undefined}
            size={112}
          />
        </button>
      </ActionContextMenu>
      <div className="grid w-full justify-items-center gap-0.5">
        {person.named ? (
          <span className="w-full truncate text-sm font-semibold text-ink">{person.name}</span>
        ) : (
          <button
            className="focus-ring rounded-xs text-sm font-medium text-accent-ink hover:underline"
            onClick={onName}
            type="button"
          >
            {t("people.addName")}
          </button>
        )}
        <span className="text-xs tabular-nums text-ink-subtle">
          {photos}
          {person.hidden ? ` · ${t("people.hiddenBadge")}` : ""}
        </span>
      </div>
      <div className="absolute right-1 top-0 opacity-0 transition-opacity duration-150 focus-within:opacity-100 group-hover/person:opacity-100 has-[[aria-expanded=true]]:opacity-100 [@media(hover:none)]:opacity-100">
        <PersonActionsMenu
          items={items}
          person={person}
          triggerClassName="bg-raised/90 text-ink shadow-xs backdrop-blur-sm hover:bg-raised"
        />
      </div>
    </li>
  );
}
