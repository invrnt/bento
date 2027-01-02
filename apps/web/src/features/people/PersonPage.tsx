import { ArrowLeft, CircleMinus, UserMinus, UserRound } from "lucide-react";

import type { PeopleApi, Person } from "../../api/people";
import { faceKey, peopleApi } from "../../api/people";
import { ActionContextMenu } from "../../components/ActionContextMenu";
import { Badge } from "../../components/Badge";
import { EmptyState, ErrorState, LoadingState } from "../../components/States";
import { showToast } from "../../components/Toast";
import { t } from "../../i18n/dictionary";
import { formatMessage, formatPlural } from "../../lib/format";
import { navigateTo, replaceWith } from "../../lib/navigation";
import { currentSpaceHref } from "../../lib/spacePath";
import type { PhotoPageAction, PhotosPageProps } from "../photos/PhotosPage";
import { PhotosPage } from "../photos/PhotosPage";
import { isPet } from "./kind";
import { displayName, PersonActionsMenu, PersonCrop, personMenuLabel, usePersonActions } from "./PersonActions";
import { usePerson } from "./usePeople";

export type PersonPageProps = {
  api?: PeopleApi;
  onBack?: () => void;
  personId: string;
} & Pick<PhotosPageProps, "api" | "importApi" | "restoreFromTrash" | "shareApi"> & {
    /** The People API under another name, since `api` is the photos API as on the album page. */
    peopleApi?: PeopleApi;
  };

/** The faces (or pets) of `person` in `assetIds`, as `asset_id:idx` keys. */
export async function facesOf(api: Pick<PeopleApi, "photoFaces">, person: string, assetIds: string[]) {
  const all = await Promise.all(assetIds.map(async (id) => ({ faces: await api.photoFaces(id), id })));
  return all.flatMap(({ faces, id }) =>
    faces.filter((face) => face.person_id === person).map((face) => faceKey(id, face.idx)),
  );
}

/** One person's photos: the album page's grid with the person's name, actions and "No es {name}". */
export function PersonPage({
  onBack = backToPeople,
  peopleApi: givenPeopleApi,
  personId,
  api: photosApi,
  ...rest
}: PersonPageProps) {
  const people = givenPeopleApi ?? peopleApi;
  const { loadState, person, reload, set } = usePerson(people, personId);
  const actions = usePersonActions({
    api: people,
    onChanged: (previousId, changed) => {
      if (previousId !== personId) return;
      if (changed.id !== personId) {
        replaceWith(`/people/${encodeURIComponent(changed.id)}`);
      } else {
        set(changed);
      }
    },
  });

  if (loadState === "loading") return <LoadingState label={t("people.page.loading")} />;
  if (loadState === "error") return <ErrorState body={t("people.loadError")} onRetry={reload} />;
  if (!person) {
    return <EmptyState body={t("people.notFoundBody")} icon={<UserRound />} title={t("people.notFound")} />;
  }

  const name = displayName(person);
  const pet = isPet(person.kind);
  const items = actions.actionsFor(person);
  const notThem: PhotoPageAction = {
    icon: pet ? <CircleMinus /> : <UserMinus />,
    id: "not-this-person",
    label: person.named
      ? formatMessage("people.notThisPerson", { name })
      : t(pet ? "people.notThisPetUnnamed" : "people.notThisPersonUnnamed"),
    run: async (assetIds) => {
      const keys = await facesOf(people, person.id, assetIds);
      if (keys.length === 0) {
        showToast({ message: t(pet ? "people.removeNonePet" : "people.removeNone") });
        return;
      }
      try {
        set(await people.removeFaces(person.id, keys));
      } catch {
        showToast({ message: t("people.actionError"), tone: "danger" });
        return;
      }
      const photos = new Set(keys.map((key) => key.slice(0, key.lastIndexOf(":")))).size;
      showToast({
        action: {
          label: t("people.undo"),
          onAction: async () => {
            set(await people.restoreFaces(person.id, keys));
            reload();
          },
          undo: true,
        },
        message: formatPlural(
          photos,
          { one: "people.toast.removed.one", other: "people.toast.removed.other" },
          { name },
        ),
        tone: "success",
      });
    },
  };

  return (
    <>
      <PhotosPage
        {...rest}
        api={photosApi}
        description={
          <div className="flex flex-wrap items-center gap-2">
            <Badge size="md">
              {formatPlural(person.photo_count, { one: "people.photos.one", other: "people.photos.other" })}
            </Badge>
            {person.hidden ? <Badge size="md">{t("people.hiddenBadge")}</Badge> : null}
            <PersonActionsMenu items={items} person={person} />
          </div>
        }
        eyebrow={
          <a
            className="focus-ring -ml-1 inline-flex items-center gap-1 rounded-xs px-1 transition-colors hover:text-ink"
            href={currentSpaceHref("/people")}
            onClick={(event) => {
              event.preventDefault();
              onBack();
            }}
          >
            <ArrowLeft aria-hidden="true" className="size-3.5" />
            {t("people.back")}
          </a>
        }
        fixedFilter={`person:${person.id}`}
        key={person.id}
        pageAction={notThem}
        title={<PersonTitle items={items} onName={() => actions.requestName(person)} person={person} />}
      />
      {actions.dialogs}
    </>
  );
}

function PersonTitle({
  items,
  onName,
  person,
}: {
  items: ReturnType<ReturnType<typeof usePersonActions>["actionsFor"]>;
  onName: () => void;
  person: Person;
}) {
  return (
    <ActionContextMenu items={items} label={personMenuLabel(person)}>
      <span className="inline-flex items-center gap-3">
        <PersonCrop key={person.id} person={person} size={44} />
        {person.named ? (
          <span>{person.name}</span>
        ) : (
          <button className="focus-ring rounded-xs text-ink-muted hover:text-ink" onClick={onName} type="button">
            {t(isPet(person.kind) ? "people.askName" : "people.addName")}
          </button>
        )}
      </span>
    </ActionContextMenu>
  );
}

function backToPeople() {
  navigateTo("/people");
}
