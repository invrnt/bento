import { ScanFace, Trash2 } from "lucide-react";
import { useState } from "react";

import type { PeopleApi, PeopleStatus } from "../../api/people";
import { peopleApi } from "../../api/people";
import { Button } from "../../components/Button";
import { Callout } from "../../components/Callout";
import { Dialog } from "../../components/Dialog";
import { ProgressBar } from "../../components/ProgressBar";
import { showToast } from "../../components/Toast";
import { t } from "../../i18n/dictionary";
import { formatCount, formatMessage, formatPlural } from "../../lib/format";
import { analysisProgress, progressText } from "../people/PeoplePage";
import { usePeopleStatus } from "../people/usePeople";
import { SettingsCard, ToggleRow } from "./SettingsCard";

/** "Listo · 61 caras y 24 apariciones de mascotas en 40 fotos": both count what was found, not who. */
function readyText(status: PeopleStatus): string {
  const faces = formatPlural(
    status.faces,
    { one: "settings.people.faces.one", other: "settings.people.faces.other" },
    { count: formatCount(status.faces) },
  );
  const photos = formatPlural(
    status.analyzed,
    { one: "people.photos.one", other: "people.photos.other" },
    { count: formatCount(status.analyzed) },
  );
  if (status.pets === 0) return formatMessage("settings.people.state.ready", { faces, photos });
  const pets = formatPlural(
    status.pets,
    { one: "settings.people.pets.one", other: "settings.people.pets.other" },
    { count: formatCount(status.pets) },
  );
  return formatMessage("settings.people.state.readyPets", { faces, pets, photos });
}

/** Ajustes › Personas y mascotas: the device's switch, how far the analysis got, and deleting what was found. */
export function PeopleSection({ api = peopleApi }: { api?: PeopleApi }) {
  const { reload, set, status } = usePeopleStatus(api);
  const [busy, setBusy] = useState(false);
  const [confirming, setConfirming] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const progress = analysisProgress(status);

  async function toggle(enabled: boolean) {
    setBusy(true);
    setError(null);
    try {
      set(await api.setEnabled(enabled));
    } catch {
      setError(t("settings.people.error"));
    } finally {
      setBusy(false);
    }
  }

  async function deleteAll() {
    setBusy(true);
    try {
      await api.deleteAll();
      setConfirming(false);
      showToast({ message: t("settings.people.deleted"), tone: "success" });
      reload();
    } catch {
      setError(t("settings.people.error"));
      setConfirming(false);
    } finally {
      setBusy(false);
    }
  }

  let state: string | null = null;
  if (status && !status.enabled) state = t("settings.people.state.off");
  else if (status && !status.analyzer_available && status.photos > status.analyzed) {
    state = t("settings.people.state.downloading");
  } else if (progress) {
    state = progressText(progress);
  } else if (status) {
    state = readyText(status);
  }

  return (
    <div className="grid gap-4">
      <SettingsCard description={t("settings.people.body")} icon={<ScanFace />} title={t("settings.people.title")}>
        <ToggleRow
          checked={status?.enabled ?? true}
          description={state ?? undefined}
          disabled={busy || !status}
          label={t("settings.people.label")}
          onChange={(checked) => void toggle(checked)}
        />
        {progress && status?.enabled ? (
          <div className="px-5 py-3">
            <ProgressBar label={t("settings.people.title")} value={(progress.done / progress.total) * 100} />
          </div>
        ) : null}
        <div className="flex flex-wrap items-center justify-between gap-3 px-5 py-3">
          <span className="text-sm text-ink-muted">{t("settings.people.delete.confirm")}</span>
          <Button
            disabled={busy || !status}
            leadingIcon={<Trash2 />}
            onClick={() => setConfirming(true)}
            size="sm"
            variant="danger-ghost"
          >
            {t("settings.people.delete")}
          </Button>
        </div>
      </SettingsCard>
      {error ? (
        <Callout role="alert" tone="danger">
          {error}
        </Callout>
      ) : null}
      {confirming ? (
        <Dialog
          actions={
            <>
              <Button data-autofocus disabled={busy} onClick={() => setConfirming(false)} variant="ghost">
                {t("drive.dialog.cancel")}
              </Button>
              <Button leadingIcon={<Trash2 />} loading={busy} onClick={() => void deleteAll()} variant="danger">
                {t("settings.people.delete")}
              </Button>
            </>
          }
          description={t("settings.people.delete.confirm")}
          icon={<Trash2 />}
          onOpenChange={(next) => (next || busy ? undefined : setConfirming(false))}
          open
          size="sm"
          title={t("settings.people.delete.title")}
          tone="danger"
        >
          {null}
        </Dialog>
      ) : null}
    </div>
  );
}
