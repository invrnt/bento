import { useState } from "react";
import type { BackupSource } from "../../../api/backup";
import type { ApiClient } from "../../../api/client";
import { apiClient } from "../../../api/client";
import { personalSpaceId } from "../../../api/spaces";
import { Callout } from "../../../components/Callout";
import { Select } from "../../../components/Select";
import { t } from "../../../i18n/dictionary";
import { formatCount, formatMessage, formatPlural } from "../../../lib/format";
import { useCurrentSpace } from "../../spaces/SpaceContext";
import { spaceName } from "../../spaces/spaceModel";
import { spacesStore } from "../../spaces/spacesStore";
import { BackupDestinationDialog } from "./BackupDestinationDialog";

export type BackupDestinationPickerProps = {
  client?: ApiClient;
  /** The source was saved with another destination: read the list again. */
  onChanged: () => void;
  source: BackupSource;
};

/**
 * `Guardar en: Mi espacio ▾` of a backup folder. Choosing only opens the confirmation; the folder changes there. While
 * files of an ended space wait for a choice nothing is preselected, so that any space can be chosen, the current one too.
 */
export function BackupDestinationPicker({ client = apiClient, onChanged, source }: BackupDestinationPickerProps) {
  const { sharedSpaces } = useCurrentSpace();
  const [chosen, setChosen] = useState<{ id: string; name: string } | null>(null);

  // An older engine does not say it: everything goes to the personal space.
  const currentId = source.space_id ?? personalSpaceId;
  const waiting = source.space_ended_files ?? 0;
  const ended = source.error === "space_ended";
  const mustChoose = ended || waiting > 0;
  // Ended spaces keep their name while they are listed.
  const current =
    sharedSpaces.find((space) => space.id === currentId) ??
    spacesStore.getSnapshot().data?.spaces.find((space) => space.id === currentId);
  const isPersonal = currentId === personalSpaceId;
  const currentName = isPersonal ? t("spaces.personal") : current ? spaceName(current) : null;

  const options = [
    { label: t("spaces.personal"), value: personalSpaceId },
    ...sharedSpaces
      .filter((space) => !space.leaving && !space.deleting)
      .map((space) => ({ label: spaceName(space), value: space.id })),
  ];
  const listed = options.some((option) => option.value === currentId);

  // Nothing to choose from, and a folder imported once has no "from now on".
  if (!mustChoose && isPersonal && (options.length === 1 || source.one_shot)) return null;

  return (
    <div className="mt-1 grid justify-items-start gap-2">
      <div className="flex max-w-full flex-wrap items-center gap-2">
        <span aria-hidden="true" className="text-sm text-ink-muted">
          {t("spaceBackup.label")}
        </span>
        <Select
          className="h-8 text-sm"
          hideLabel
          label={formatMessage("spaceBackup.labelFor", { folder: source.label })}
          onChange={(event) => {
            const option = options.find((candidate) => candidate.value === event.target.value);
            if (option) setChosen({ id: option.value, name: option.label });
          }}
          options={
            mustChoose || !listed
              ? [{ label: (!mustChoose && currentName) || t("spaceBackup.choose"), value: "" }, ...options]
              : options
          }
          value={mustChoose || !listed ? "" : currentId}
          wrapperClassName="w-56 max-w-full"
        />
      </div>
      {ended ? (
        <Callout role="status" tone="warning">
          {current ? formatMessage("spaceBackup.ended.named", { space: spaceName(current) }) : t("spaceBackup.ended")}
        </Callout>
      ) : waiting > 0 ? (
        <Callout role="status" tone="warning">
          {formatPlural(
            waiting,
            { one: "spaceBackup.waiting.one", other: "spaceBackup.waiting.other" },
            { count: formatCount(waiting), space: currentName ?? t("spaces.unnamed") },
          )}
        </Callout>
      ) : source.error === "space_not_ready" ? (
        <p className="text-sm text-ink-muted">
          {formatMessage("spaceBackup.waitingKeys", { space: currentName ?? t("spaces.unnamed") })}
        </p>
      ) : isPersonal ? null : (
        <p className="text-sm text-ink-muted">
          {formatMessage("spaceBackup.visible", { space: currentName ?? t("spaces.unnamed") })}
        </p>
      )}
      {chosen ? (
        <BackupDestinationDialog
          client={client}
          onChanged={onChanged}
          onClose={() => setChosen(null)}
          source={source}
          target={chosen}
        />
      ) : null}
    </div>
  );
}
