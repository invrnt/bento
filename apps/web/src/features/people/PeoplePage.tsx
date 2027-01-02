import { ScanFace, Settings2 } from "lucide-react";
import type { ReactNode } from "react";
import { useId, useState } from "react";

import type { PeopleApi, PeopleStatus, Person } from "../../api/people";
import { peopleApi } from "../../api/people";
import { ActionContextMenu } from "../../components/ActionContextMenu";
import { Button } from "../../components/Button";
import { Checkbox } from "../../components/Checkbox";
import type { MenuItem } from "../../components/Menu";
import { PageHeader } from "../../components/PageHeader";
import { ProgressBar } from "../../components/ProgressBar";
import type { SegmentedControlOption } from "../../components/SegmentedControl";
import { SegmentedControl } from "../../components/SegmentedControl";
import { EmptyState, ErrorState, LoadingState } from "../../components/States";
import { t } from "../../i18n/dictionary";
import { cx } from "../../lib/cx";
import { formatCount, formatMessage, formatPlural } from "../../lib/format";
import { cropShape } from "./FaceCrop";
import { isPet } from "./kind";
import { PersonActionsMenu, PersonCrop, personMenuLabel, usePersonActions } from "./PersonActions";
import { SuggestionCard } from "./SuggestionCard";
import { usePeople } from "./usePeople";
import { useSuggestions } from "./useSuggestions";

export type PeoplePageProps = {
  api?: PeopleApi;
  onOpenPerson?: (id: string) => void;
  onOpenSettings?: () => void;
};

export type AnalysisProgress = { done: number; stage: "faces" | "pets"; total: number };

/** Photos left to analyze, faces first and then pets, or null when there is nothing to report. */
export function analysisProgress(status: PeopleStatus | null): AnalysisProgress | null {
  if (!status?.enabled || status.photos === 0) return null;
  if (status.analyzed < status.photos) return { done: status.analyzed, stage: "faces", total: status.photos };
  const looksForPets = status.pets_available || status.pets_analyzed > 0;
  if (!looksForPets || status.pets_analyzed >= status.photos) return null;
  return { done: status.pets_analyzed, stage: "pets", total: status.photos };
}

/** "Buscando caras · 30 de 40" */
export function progressText({ done, stage, total }: AnalysisProgress): string {
  return formatMessage(stage === "faces" ? "people.analyzing.faces" : "people.analyzing.pets", {
    done: formatCount(done),
    total: formatCount(total),
  });
}

type PeopleFilter = "all" | "people" | "pets";

function filterOptions(): Array<SegmentedControlOption<PeopleFilter>> {
  return [
    { label: t("people.filter.all"), value: "all" },
    { label: t("people.filter.people"), value: "people" },
    { label: t("people.filter.pets"), value: "pets" },
  ];
}

/** Named people, pets (the named ones first) and unnamed people, without the empty ones. */
function sectionsOf(people: Person[], filter: PeopleFilter) {
  const pets = people.filter((person) => isPet(person.kind));
  const humans = people.filter((person) => !isPet(person.kind));
  const sections = [
    { id: "people", items: humans.filter((person) => person.named), title: t("people.section.people") },
    {
      id: "pets",
      items: [...pets.filter((pet) => pet.named), ...pets.filter((pet) => !pet.named)],
      title: t("people.section.pets"),
    },
    { id: "unnamed", items: humans.filter((person) => !person.named), title: t("people.section.unnamed") },
  ];
  return sections.filter(
    (section) => section.items.length > 0 && (filter === "all" || (filter === "pets") === (section.id === "pets")),
  );
}

export function PeoplePage({ api = peopleApi, onOpenPerson, onOpenSettings }: PeoplePageProps) {
  const [showHidden, setShowHidden] = useState(false);
  const [chosenFilter, setFilter] = useState<PeopleFilter>("all");
  const list = usePeople(api, showHidden);
  const { loadState, people, status } = list;
  const actions = usePersonActions({
    api,
    onChanged: (previousId, person) => {
      list.replace(previousId, person);
      list.reload();
    },
  });
  const suggestions = useSuggestions(api, list.reload);
  const progress = analysisProgress(status);
  const mixed = people.some((person) => isPet(person.kind)) && people.some((person) => !isPet(person.kind));
  const filter = mixed ? chosenFilter : "all";

  return (
    <div className="grid w-full content-start gap-8">
      <PageHeader description={t("people.subtitle")} title={t("people.page.title")}>
        <div className="flex flex-wrap items-center gap-x-6 gap-y-3">
          {mixed ? (
            <SegmentedControl
              ariaLabel={t("people.filter")}
              onChange={setFilter}
              options={filterOptions()}
              value={filter}
            />
          ) : null}
          {progress && people.length > 0 ? (
            <div className="grid min-w-56 gap-1.5" role="status">
              <span className="text-sm tabular-nums text-ink-muted">{progressText(progress)}</span>
              <ProgressBar label={t("people.page.title")} value={(progress.done / progress.total) * 100} />
            </div>
          ) : null}
          <Checkbox
            checked={showHidden}
            label={t("people.showHidden")}
            onChange={(event) => setShowHidden(event.currentTarget.checked)}
          />
        </div>
      </PageHeader>

      {loadState === "loading" ? <LoadingState label={t("people.page.loading")} /> : null}
      {loadState === "error" ? <ErrorState body={t("people.loadError")} onRetry={list.reload} /> : null}
      {loadState === "ready" && people.length === 0 ? (
        <PeopleEmpty onOpenSettings={onOpenSettings} progress={progress} status={status} />
      ) : null}
      {people.length > 0 ? (
        <div className="grid gap-9">
          {filter === "people" ? null : <SuggestionCard suggestions={suggestions} />}
          {sectionsOf(people, filter).map((section) => (
            <PeopleGroup count={section.items.length} key={section.id} title={section.title}>
              {section.items.map((person) => (
                <PersonTile
                  items={actions.actionsFor(person, onOpenPerson ? { onOpen: () => onOpenPerson(person.id) } : {})}
                  key={person.id}
                  onName={() => actions.requestName(person)}
                  onOpen={() => onOpenPerson?.(person.id)}
                  person={person}
                />
              ))}
            </PeopleGroup>
          ))}
        </div>
      ) : null}
      {actions.dialogs}
    </div>
  );
}

function PeopleGroup({ children, count, title }: { children: ReactNode; count: number; title: string }) {
  const titleId = useId();
  return (
    <section aria-labelledby={titleId} className="grid gap-4">
      <h2 className="flex items-baseline gap-2 text-lg font-semibold text-ink">
        <span id={titleId}>{title}</span>{" "}
        <span className="text-sm font-medium tabular-nums text-ink-subtle">{formatCount(count)}</span>
      </h2>
      <ul className="grid grid-cols-[repeat(auto-fill,minmax(8.5rem,1fr))] gap-x-4 gap-y-6">{children}</ul>
    </section>
  );
}

function PeopleEmpty({
  onOpenSettings,
  progress,
  status,
}: {
  onOpenSettings?: () => void;
  progress: AnalysisProgress | null;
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
        action={
          <ProgressBar className="w-56" label={t("people.page.title")} value={(progress.done / progress.total) * 100} />
        }
        body={t("people.empty.analyzingBody")}
        icon={<ScanFace />}
        title={formatMessage(progress.stage === "faces" ? "people.empty.analyzing" : "people.empty.analyzingPets", {
          done: formatCount(progress.done),
          total: formatCount(progress.total),
        })}
      />
    );
  }
  const body = status && !status.analyzer_available && status.analyzed === 0 ? "people.empty.waitingDesktop" : null;
  return <EmptyState body={t(body ?? "people.empty.noneBody")} icon={<ScanFace />} title={t("people.empty.none")} />;
}

/** The crop of a tile, in CSS pixels. */
const TILE_SIZE = 112;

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
    : formatMessage(isPet(person.kind) ? "people.openUnnamedPet" : "people.openUnnamed", { count: photos });

  return (
    <li className="group/person relative flex flex-col items-center gap-2 text-center">
      <ActionContextMenu items={items} label={personMenuLabel(person)}>
        <button
          aria-label={label}
          className={cx(
            "focus-ring transition-transform duration-200 hover:scale-[1.03] motion-reduce:hover:scale-100",
            cropShape(person.kind, TILE_SIZE),
          )}
          onClick={onOpen}
          type="button"
        >
          <PersonCrop className={person.hidden ? "opacity-50" : undefined} person={person} size={TILE_SIZE} />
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
            {t(isPet(person.kind) ? "people.askName" : "people.addName")}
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
