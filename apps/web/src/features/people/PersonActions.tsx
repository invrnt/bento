import { Ban, Eye, EyeOff, Merge, MoreHorizontal, PawPrint, PencilLine, UserPlus } from "lucide-react";
import type { FormEvent, ReactNode } from "react";
import { useMemo, useRef, useState } from "react";

import type { PeopleApi, Person } from "../../api/people";
import { Button } from "../../components/Button";
import { Callout } from "../../components/Callout";
import { Dialog } from "../../components/Dialog";
import { Input } from "../../components/Input";
import type { MenuItem } from "../../components/Menu";
import { Menu } from "../../components/Menu";
import { showToast } from "../../components/Toast";
import { t } from "../../i18n/dictionary";
import { foldText, formatMessage, formatPlural } from "../../lib/format";
import type { FaceCropProps } from "./FaceCrop";
import { FaceCrop } from "./FaceCrop";
import { isPet, sameSide } from "./kind";
import { personLabel } from "./usePeople";

/** What differs when it is a pet. */
function wordsFor({ kind }: Pick<Person, "kind">) {
  return isPet(kind)
    ? ({
        mergeConfirmTitle: "people.mergeConfirmTitlePet",
        mergeNone: "people.mergeNonePet",
        mergeTitle: "people.mergeTitlePet",
        named: "people.namedPet",
        nameTitle: "people.nameTitlePet",
        sameName: "people.sameNamePet",
      } as const)
    : ({
        mergeConfirmTitle: "people.mergeConfirmTitle",
        mergeNone: "people.mergeNone",
        mergeTitle: "people.mergeTitle",
        named: "people.named",
        nameTitle: "people.nameTitle",
        sameName: "people.sameName",
      } as const);
}

/** The one among `others` who already has the typed name (upper case and accents aside); the most seen if several. */
export function findSameName(others: readonly Person[], person: Person, typed: string): Person | null {
  const key = (name: string) => foldText(name.trim().replace(/\s+/g, " "));
  const wanted = key(typed);
  if (!wanted) return null;
  return others
    .filter((other) => other.named && other.id !== person.id && sameSide(other, person))
    .filter((other) => key(other.name ?? "") === wanted)
    .reduce<Person | null>((best, other) => (best && best.photo_count >= other.photo_count ? best : other), null);
}

export function displayName(person: Pick<Person, "kind" | "name">): string {
  return personLabel(person, t(isPet(person.kind) ? "people.unnamedPet" : "people.unnamed"));
}

export function personMenuLabel(person: Pick<Person, "kind" | "name">): string {
  return formatMessage("people.menuLabel", { name: displayName(person) });
}

/** The `…` button with a person's actions. */
export function PersonActionsMenu({
  items,
  person,
  triggerClassName,
}: {
  items: MenuItem[];
  person: Pick<Person, "kind" | "name">;
  triggerClassName?: string;
}) {
  return (
    <Menu
      items={items}
      label={personMenuLabel(person)}
      trigger={<MoreHorizontal aria-hidden="true" />}
      triggerClassName={triggerClassName}
      triggerVariant="ghost"
    />
  );
}

/** The cover crop of a person or pet. */
export function PersonCrop({ person, ...rest }: { person: Person } & Pick<FaceCropProps, "className" | "size">) {
  return <FaceCrop assetId={person.cover?.asset_id} box={person.cover?.box} kind={person.kind} {...rest} />;
}

type Pending =
  | { person: Person; type: "name" }
  | { person: Person; type: "merge" }
  | { person: Person; target: Person; type: "confirm-merge" }
  | null;

export type UsePersonActionsOptions = {
  api: Pick<PeopleApi, "listPeople" | "merge" | "unmerge" | "update">;
  /** The server's copy after a change; `previousId` differs when naming turned a group into a person. */
  onChanged?: (previousId: string, person: Person) => void;
};

export type PersonActions = {
  actionsFor: (person: Person, options?: { onOpen?: () => void }) => MenuItem[];
  dialogs: ReactNode;
  requestName: (person: Person) => void;
};

/** Name, merge and hide, shared by the people grid and a person's page. */
export function usePersonActions({ api, onChanged }: UsePersonActionsOptions): PersonActions {
  const [pending, setPending] = useState<Pending>(null);
  const [value, setValue] = useState("");
  const [query, setQuery] = useState("");
  const [choices, setChoices] = useState<Person[] | null>(null);
  const reading = useRef(0);
  const mergeButtonRef = useRef<HTMLButtonElement | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  function close() {
    if (busy) return;
    setPending(null);
    setError(null);
  }

  function openName(person: Person) {
    setPending({ person, type: "name" });
    setValue(person.name ?? "");
    setError(null);
    readChoices(person);
  }

  function openMerge(person: Person) {
    setPending({ person, type: "merge" });
    setQuery("");
    setError(null);
    readChoices(person);
  }

  /** Who `person` can be joined with. Without the list a name can still be saved. */
  function readChoices(person: Person) {
    reading.current += 1;
    const mine = reading.current;
    setChoices(null);
    api
      .listPeople()
      .then((list) => list.items.filter((item) => item.id !== person.id && sameSide(item, person)))
      .catch(() => [])
      .then((found) => {
        if (mine === reading.current) setChoices(found);
      });
  }

  async function run<T>(work: () => Promise<T>, fallback: string): Promise<T | null> {
    setBusy(true);
    setError(null);
    try {
      const result = await work();
      setBusy(false);
      return result;
    } catch (caught) {
      setBusy(false);
      setError(caught instanceof Error && caught.message ? caught.message : fallback);
      return null;
    }
  }

  const sameName = pending?.type === "name" ? findSameName(choices ?? [], pending.person, value) : null;

  function submitName(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    // Enter with a name that is taken asks first: saving would make a second one.
    if (sameName) mergeButtonRef.current?.focus();
    else void saveName();
  }

  async function saveName() {
    if (pending?.type !== "name" || busy) return;
    const name = value.trim();
    if (!name) {
      setError(t("people.nameRequired"));
      return;
    }
    const person = pending.person;
    const saved = await run(() => api.update(person.id, { name }), t("people.saveError"));
    if (!saved) return;
    setPending(null);
    onChanged?.(person.id, saved);
    if (!person.named) showToast({ message: formatMessage(wordsFor(saved).named, { name: displayName(saved) }) });
  }

  async function mergeInto(person: Person, target: Person) {
    if (busy) return;
    const merged = await run(() => api.merge(person.id, target.id), t("people.actionError"));
    if (!merged) return;
    setPending(null);
    onChanged?.(person.id, merged);
    // Two named people can be pulled apart again; a group's faces now carry the person's name.
    const undoable = person.named && target.named;
    showToast({
      action: undoable
        ? {
            label: t("people.undo"),
            onAction: async () => {
              const back = await api.unmerge(person.id);
              onChanged?.(merged.id, merged);
              onChanged?.(person.id, back);
            },
            undo: true,
          }
        : undefined,
      message: t("people.toast.merged"),
      tone: "success",
    });
  }

  async function setHidden(
    person: Person,
    hidden: boolean,
    message = formatMessage("people.toast.hidden", { name: displayName(person) }),
  ) {
    try {
      const saved = await api.update(person.id, { hidden });
      onChanged?.(person.id, saved);
      if (hidden) {
        showToast({
          action: {
            label: t("people.undo"),
            onAction: async () => onChanged?.(saved.id, await api.update(saved.id, { hidden: false })),
            undo: true,
          },
          message,
        });
      }
    } catch {
      showToast({ message: t("people.actionError"), tone: "danger" });
    }
  }

  function actionsFor(person: Person, options: { onOpen?: () => void } = {}): MenuItem[] {
    const items: MenuItem[] = [];
    if (options.onOpen) {
      items.push({ icon: <Eye />, id: "open", label: t("people.open"), onSelect: options.onOpen });
    }
    items.push(
      person.named
        ? { icon: <PencilLine />, id: "rename", label: t("people.rename"), onSelect: () => openName(person) }
        : {
            icon: isPet(person.kind) ? <PawPrint /> : <UserPlus />,
            id: "name",
            label: t("people.addName"),
            onSelect: () => openName(person),
          },
      { icon: <Merge />, id: "merge", label: t("people.merge"), onSelect: () => openMerge(person) },
      person.hidden
        ? { icon: <Eye />, id: "show", label: t("people.show"), onSelect: () => void setHidden(person, false) }
        : {
            icon: <EyeOff />,
            id: "hide",
            label: t("people.hide"),
            onSelect: () => void setHidden(person, true),
            separatorBefore: true,
          },
    );
    if (isPet(person.kind) && !person.named && !person.hidden) {
      items.push({
        icon: <Ban />,
        id: "not-a-pet",
        label: t("people.notAPet"),
        onSelect: () => void setHidden(person, true, t("people.toast.notAPet")),
      });
    }
    return items;
  }

  const shownChoices = useMemo(() => {
    const needle = foldText(query.trim());
    return (choices ?? []).filter((item) => foldText(displayName(item)).includes(needle));
  }, [choices, query]);

  const errorCallout = error ? (
    <Callout role="alert" tone="danger">
      {error}
    </Callout>
  ) : null;

  let dialogs: ReactNode = null;
  if (pending?.type === "name") {
    dialogs = (
      <Dialog
        actions={
          <>
            <Button onClick={close} variant="ghost">
              {t("drive.dialog.cancel")}
            </Button>
            {sameName ? (
              <>
                <Button disabled={busy} onClick={() => void saveName()}>
                  {t("people.sameNameSave")}
                </Button>
                <Button
                  leadingIcon={<Merge />}
                  loading={busy}
                  onClick={() => void mergeInto(pending.person, sameName)}
                  ref={mergeButtonRef}
                  variant="primary"
                >
                  {t("people.sameNameMerge")}
                </Button>
              </>
            ) : (
              <Button form="person-name-form" loading={busy} type="submit" variant="primary">
                {t("drive.dialog.save")}
              </Button>
            )}
          </>
        }
        icon={pending.person.named ? <PencilLine /> : isPet(pending.person.kind) ? <PawPrint /> : <UserPlus />}
        onOpenChange={(next) => (next ? undefined : close())}
        open
        size="sm"
        title={pending.person.named ? t("people.renameTitle") : t(wordsFor(pending.person).nameTitle)}
      >
        <form className="grid gap-3" id="person-name-form" noValidate onSubmit={submitName}>
          <div className="flex items-center gap-3">
            <PersonCrop person={pending.person} size={56} />
            <Input
              data-autofocus
              label={t("people.name")}
              maxLength={120}
              onChange={(event) => {
                setValue(event.currentTarget.value);
                if (error) setError(null);
              }}
              onFocus={(event) => event.currentTarget.select()}
              value={value}
              wrapperClassName="flex-1"
            />
          </div>
          <div role="status">
            {sameName ? (
              <div className="flex animate-fade-in items-center gap-3 rounded-lg border border-accent/20 bg-accent-soft p-3 motion-reduce:animate-none">
                <PersonCrop key={sameName.id} person={sameName} size={48} />
                <p className="min-w-0 break-words font-medium text-ink">
                  {formatMessage(wordsFor(sameName).sameName, { name: displayName(sameName) })}
                </p>
              </div>
            ) : null}
          </div>
          {errorCallout}
        </form>
      </Dialog>
    );
  } else if (pending?.type === "merge") {
    const source = pending.person;
    dialogs = (
      <Dialog
        actions={
          <Button onClick={close} variant="ghost">
            {t("drive.dialog.cancel")}
          </Button>
        }
        icon={<Merge />}
        onOpenChange={(next) => (next ? undefined : close())}
        open
        size="md"
        title={t(wordsFor(source).mergeTitle)}
      >
        <div className="grid gap-3">
          <Input
            data-autofocus
            label={t("people.mergeSearch")}
            onChange={(event) => setQuery(event.currentTarget.value)}
            value={query}
          />
          {choices && shownChoices.length === 0 ? (
            <p className="text-sm text-ink-muted">{t(wordsFor(source).mergeNone)}</p>
          ) : null}
          <ul className="grid max-h-80 grid-cols-[repeat(auto-fill,minmax(7rem,1fr))] gap-2 overflow-y-auto p-1">
            {shownChoices.map((choice) => (
              <li key={choice.id}>
                <button
                  className="focus-ring flex w-full flex-col items-center gap-1.5 rounded-md p-2 text-center hover:bg-hover"
                  onClick={() => setPending({ person: source, target: choice, type: "confirm-merge" })}
                  type="button"
                >
                  <PersonCrop person={choice} size={64} />
                  <span className="w-full truncate text-sm font-medium text-ink">{displayName(choice)}</span>
                  <span className="text-xs text-ink-subtle">
                    {formatPlural(choice.photo_count, { one: "people.photos.one", other: "people.photos.other" })}
                  </span>
                </button>
              </li>
            ))}
          </ul>
        </div>
      </Dialog>
    );
  } else if (pending?.type === "confirm-merge") {
    dialogs = (
      <Dialog
        actions={
          <>
            <Button data-autofocus onClick={close} variant="ghost">
              {t("drive.dialog.cancel")}
            </Button>
            <Button
              leadingIcon={<Merge />}
              loading={busy}
              onClick={() => void mergeInto(pending.person, pending.target)}
              variant="primary"
            >
              {t("people.mergeAction")}
            </Button>
          </>
        }
        description={formatMessage("people.merge.confirm", {
          a: displayName(pending.person),
          b: displayName(pending.target),
        })}
        icon={<Merge />}
        onOpenChange={(next) => (next ? undefined : close())}
        open
        size="sm"
        title={t(wordsFor(pending.person).mergeConfirmTitle)}
      >
        <div className="flex items-center justify-center gap-4">
          <PersonCrop person={pending.person} size={72} />
          <Merge aria-hidden="true" className="size-5 text-ink-subtle" />
          <PersonCrop person={pending.target} size={72} />
        </div>
        {errorCallout}
      </Dialog>
    );
  }

  return { actionsFor, dialogs, requestName: openName };
}
