import { LogOut, Settings2, Trash2, Wrench } from "lucide-react";
import { useState } from "react";
import type { Space } from "../../../api/spaces";
import { spacesApi } from "../../../api/spaces";
import { Button } from "../../../components/Button";
import { Card } from "../../../components/Card";
import { showToast } from "../../../components/Toast";
import { t } from "../../../i18n/dictionary";
import { formatMessage } from "../../../lib/format";
import { SettingsCard, ToggleRow } from "../../settings/SettingsCard";
import { spaceName } from "../spaceModel";

/** What each person decides about the space on this device and, for the organizer, repairing its access. */
export function SpaceSettings({
  onChanged,
  onRepair,
  space,
}: {
  onChanged: () => Promise<void>;
  onRepair: () => void;
  space: Space;
}) {
  // What was just chosen, until the engine says the same.
  const [chosen, setChosen] = useState<boolean | null>(null);

  async function changeNotify(notify: boolean) {
    setChosen(notify);
    try {
      await spacesApi.update(space.id, { notify });
      await onChanged();
    } catch {
      showToast({ message: t("people.notify.failed"), tone: "danger" });
    }
    setChosen(null);
  }

  return (
    <SettingsCard icon={<Settings2 />} title={t("people.settings.title")}>
      <ToggleRow
        checked={chosen ?? space.notify}
        description={t("people.notify.body")}
        disabled={chosen !== null}
        label={t("people.notify")}
        onChange={(value) => void changeNotify(value)}
      />
      {space.role === "owner" ? (
        <div className="flex flex-wrap items-center justify-between gap-3 px-5 py-4">
          <div className="min-w-0">
            <p className="text-base font-medium text-ink">{t("people.repair")}</p>
            <p className="text-sm text-ink-muted" role="status">
              {space.repairing
                ? t("people.repairing")
                : formatMessage("people.repair.body", { space: spaceName(space) })}
            </p>
          </div>
          <Button leadingIcon={<Wrench />} loading={space.repairing} onClick={onRepair} size="sm">
            {t("people.repair.confirm")}
          </Button>
        </div>
      ) : null}
    </SettingsCard>
  );
}

/** The way out: leaving, or for the organizer deleting the space for everyone. */
export function SpaceExit({ onDelete, onLeave, space }: { onDelete: () => void; onLeave: () => void; space: Space }) {
  const organizer = space.role === "owner";
  const names = { space: spaceName(space) };
  return (
    <Card className="flex flex-wrap items-center justify-between gap-3">
      <p className="text-sm text-ink-muted">{t(organizer ? "people.delete.hint" : "people.leave.hint")}</p>
      <Button
        leadingIcon={organizer ? <Trash2 /> : <LogOut />}
        onClick={organizer ? onDelete : onLeave}
        variant="danger-ghost"
      >
        {formatMessage(organizer ? "people.delete" : "people.leave", names)}
      </Button>
    </Card>
  );
}
