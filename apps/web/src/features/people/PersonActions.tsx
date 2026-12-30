import { Eye, EyeOff, Merge, MoreHorizontal, PencilLine, UserPlus } from "lucide-react";
import type { FormEvent, ReactNode } from "react";
import { useMemo, useState } from "react";

import type { PeopleApi, Person } from "../../api/people";
import { Button } from "../../components/Button";
import { Callout } from "../../components/Callout";
import { Dialog } from "../../components/Dialog";
import { Input } from "../../components/Input";
import type { MenuItem } from "../../components/Menu";
import { Menu } from "../../components/Menu";
import { showToast } from "../../components/Toast";
import { t } from "../../i18n/dictionary";
import { formatMessage, formatPlural } from "../../lib/format";
import { FaceCrop } from "./FaceCrop";
import { personLabel } from "./usePeople";

export function displayName(person: Pick<Person, "name">): string {
  return personLabel(person, t("people.unnamed"));
}

export function personMenuLabel(person: Pick<Person, "name">): string {
  return formatMessage("people.menuLabel", { name: displayName(person) });
}

/** The `…` button with a person's actions. */
export function PersonActionsMenu({
  items,
  person,
  triggerClassName,
}: {
  items: MenuItem[];
  person: Pick<Person, "name">;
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
  }

  function openMerge(person: Person) {
    setPending({ person, type: "merge" });
    setQuery("");
    setChoices(null);
    setError(null);
    api
      .listPeople()
      .then((list) => setChoices(list.items.filter((item) => item.id !== person.id)))
      .catch(() => setChoices([]));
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

  async function submitName(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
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
    if (!person.named) showToast({ message: formatMessage("people.named", { name: displayName(saved) }) });
  }

  async function confirmMerge() {
    if (pending?.type !== "confirm-merge" || busy) return;
    const { person, target } = pending;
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

  async function setHidden(person: Person, hidden: boolean) {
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
          message: formatMessage("people.toast.hidden", { name: displayName(person) }),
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
        : { icon: <UserPlus />, id: "name", label: t("people.addName"), onSelect: () => openName(person) },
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
    return items;
  }

  const shownChoices = useMemo(() => {
    const needle = query.trim().toLocaleLowerCase();
    return (choices ?? []).filter((item) => !needle || displayName(item).toLocaleLowerCase().includes(needle));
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
            <Button form="person-name-form" loading={busy} type="submit" variant="primary">
              {t("drive.dialog.save")}
            </Button>
          </>
        }
        icon={pending.person.named ? <PencilLine /> : <UserPlus />}
        onOpenChange={(next) => (next ? undefined : close())}
        open
        size="sm"
        title={pending.person.named ? t("people.renameTitle") : t("people.nameTitle")}
      >
        <form className="grid gap-3" id="person-name-form" noValidate onSubmit={(event) => void submitName(event)}>
          <div className="flex items-center gap-3">
            <FaceCrop assetId={pending.person.cover?.asset_id} box={pending.person.cover?.box} size={56} />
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
        title={t("people.mergeTitle")}
      >
        <div className="grid gap-3">
          <Input
            data-autofocus
            label={t("people.mergeSearch")}
            onChange={(event) => setQuery(event.currentTarget.value)}
            value={query}
          />
          {choices && shownChoices.length === 0 ? (
            <p className="text-sm text-ink-muted">{t("people.mergeNone")}</p>
          ) : null}
          <ul className="grid max-h-80 grid-cols-[repeat(auto-fill,minmax(7rem,1fr))] gap-2 overflow-y-auto p-1">
            {shownChoices.map((choice) => (
              <li key={choice.id}>
                <button
                  className="focus-ring flex w-full flex-col items-center gap-1.5 rounded-md p-2 text-center hover:bg-hover"
                  onClick={() => setPending({ person: source, target: choice, type: "confirm-merge" })}
                  type="button"
                >
                  <FaceCrop assetId={choice.cover?.asset_id} box={choice.cover?.box} size={64} />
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
            <Button leadingIcon={<Merge />} loading={busy} onClick={() => void confirmMerge()} variant="primary">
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
        title={t("people.mergeConfirmTitle")}
      >
        <div className="flex items-center justify-center gap-4">
          <FaceCrop assetId={pending.person.cover?.asset_id} box={pending.person.cover?.box} size={72} />
          <Merge aria-hidden="true" className="size-5 text-ink-subtle" />
          <FaceCrop assetId={pending.target.cover?.asset_id} box={pending.target.cover?.box} size={72} />
        </div>
        {errorCallout}
      </Dialog>
    );
  }

  return { actionsFor, dialogs, requestName: openName };
}
