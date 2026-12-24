import {
  BatteryLow,
  FolderInput,
  FolderPlus,
  Gauge,
  HardDriveUpload,
  ImageDown,
  Pause,
  Star,
  Trash2,
} from "lucide-react";
import { useMemo, useState } from "react";
import type { BackupSource } from "../../api/backup";
import type { ApiClient } from "../../api/client";
import { apiClient } from "../../api/client";
import { createTakeoutApi } from "../../api/takeout";
import type { VaultStatus } from "../../api/vault";
import { Badge } from "../../components/Badge";
import { Button } from "../../components/Button";
import { Callout } from "../../components/Callout";
import { Dialog } from "../../components/Dialog";
import { Select } from "../../components/Select";
import { ErrorState, LoadingState } from "../../components/States";
import { t } from "../../i18n/dictionary";
import { hasCloudVault } from "../devices/deviceModel";
import { backupKindIcon, backupSuggestionLabel } from "../onboarding/backupSources";
import { tf } from "../onboarding/format";
import { useCurrentSpace } from "../spaces/SpaceContext";
import { TakeoutImportDialog } from "../takeout/TakeoutImportDialog";
import { BackupDestinationPicker } from "./backup/BackupDestinationPicker";
import { BackupSourceRow } from "./backup/BackupSourceRow";
import { quickAddSuggestions, speedOptions } from "./backup/backupModel";
import { FolderPickerButton } from "./backup/FolderPickerButton";
import { useBackupSettings } from "./backup/useBackupSettings";
import { SettingsCard, ToggleRow } from "./SettingsCard";

export type BackupSectionProps = {
  client?: ApiClient;
  pollIntervalMs?: number;
  vault: VaultStatus | null;
};

/** Ajustes › Respaldo: folders, pause, pause on battery, speed limit. */
export function BackupSection({ client = apiClient, pollIntervalMs = 5000, vault }: BackupSectionProps) {
  const backup = useBackupSettings(client, pollIntervalMs);
  const { currentPolicy, policy, sources } = backup;
  const spacesOn = useCurrentSpace().enabled;
  const [removing, setRemoving] = useState<BackupSource | null>(null);
  const [takeoutOpen, setTakeoutOpen] = useState(false);
  const takeoutApi = useMemo(() => createTakeoutApi(client), [client]);
  const localOnly = !hasCloudVault(vault);
  const items = sources.data?.items ?? [];
  const quickAdds = quickAddSuggestions(backup.suggestions.data?.items ?? [], items);
  const limit = currentPolicy?.bandwidth_limit_kbps ?? 0;

  return (
    <div className="grid gap-4">
      {localOnly ? <Callout tone="info">{t("backup.localNote")}</Callout> : null}

      <SettingsCard
        action={
          <div className="flex flex-wrap items-center gap-2">
            <Button leadingIcon={<ImageDown />} onClick={() => setTakeoutOpen(true)} variant="ghost">
              {t("takeout.title")}
            </Button>
            <FolderPickerButton
              icon={<FolderInput />}
              label={t("backup.importOnce")}
              onPick={(path) => void backup.importFolderOnce(path)}
              pickTitle={t("backup.importOnce.pickTitle")}
              variant="ghost"
            />
            <FolderPickerButton
              icon={<FolderPlus />}
              label={t("backup.addFolder")}
              onPick={(path) => void backup.addFolder(path)}
              pickTitle={t("backup.pickTitle")}
            />
          </div>
        }
        description={t("backup.folders.body")}
        icon={<HardDriveUpload />}
        title={t("backup.folders.title")}
      >
        {sources.isLoading && !sources.data ? <LoadingState /> : null}
        {sources.error && !sources.data ? (
          <div className="p-4">
            <ErrorState body={t("backup.loadFailed")} onRetry={() => void sources.refresh()} />
          </div>
        ) : null}
        {sources.data && !items.length ? (
          <p className="px-5 py-6 text-center text-base text-ink-muted">{t("backup.folders.empty")}</p>
        ) : null}
        {items.map((source) => (
          <BackupSourceRow
            destination={
              spacesOn ? (
                <BackupDestinationPicker client={client} onChanged={() => void sources.refresh()} source={source} />
              ) : null
            }
            key={source.id}
            onRemove={() => setRemoving(source)}
            onScan={() => void backup.scanSource(source)}
            onToggle={(enabled) => void backup.toggleSource(source, enabled)}
            source={source}
          />
        ))}
        {quickAdds.length ? (
          <div className="flex flex-wrap items-center gap-2 bg-subtle px-5 py-3">
            <span className="text-sm text-ink-muted">{t("backup.suggestions")}</span>
            {quickAdds.map((suggestion) => {
              const Icon = backupKindIcon(suggestion.kind);
              return (
                <Button
                  aria-label={
                    suggestion.recommended
                      ? `${backupSuggestionLabel(suggestion)}, ${t("backup.recommended")}`
                      : backupSuggestionLabel(suggestion)
                  }
                  key={suggestion.path}
                  leadingIcon={<Icon />}
                  onClick={() => void backup.addFolder(suggestion.path)}
                  size="sm"
                  variant="secondary"
                >
                  {backupSuggestionLabel(suggestion)}
                  {suggestion.recommended ? (
                    <Badge icon={<Star />} tone="accent">
                      {t("backup.recommended")}
                    </Badge>
                  ) : null}
                </Button>
              );
            })}
          </div>
        ) : null}
        {backup.importedName ? (
          <div className="px-5 py-3" role="status">
            <p className="text-sm text-ink-muted">{tf("backup.importOnce.started", { name: backup.importedName })}</p>
          </div>
        ) : null}
        {backup.sourceError ? (
          <div className="px-5 py-3" role="alert">
            <p className="text-sm font-medium text-danger-ink">{t(backup.sourceError)}</p>
          </div>
        ) : null}
        <p className="border-t border-line px-5 py-3 text-sm text-ink-muted">{t("backup.oneWayDesktop")}</p>
      </SettingsCard>

      <SettingsCard description={t("backup.policy.body")} icon={<Gauge />} title={t("backup.policy.title")}>
        {currentPolicy ? (
          <>
            <ToggleRow
              checked={currentPolicy.paused}
              description={t("backup.pause.body")}
              label={t("backup.pause.label")}
              onChange={(paused) => void backup.changePolicy({ paused })}
              trailing={currentPolicy.paused ? <Badge icon={<Pause />}>{t("backup.pause.badge")}</Badge> : null}
            />
            <ToggleRow
              checked={currentPolicy.pause_on_battery}
              description={t("backup.battery.body")}
              label={t("backup.battery.label")}
              onChange={(pause_on_battery) => void backup.changePolicy({ pause_on_battery })}
              trailing={
                currentPolicy.on_battery ? <Badge icon={<BatteryLow />}>{t("backup.battery.onBattery")}</Badge> : null
              }
            />
            <div className="px-5 py-4">
              <Select
                label={t("backup.speed.label")}
                onChange={(event) => void backup.changePolicy({ bandwidth_limit_kbps: Number(event.target.value) })}
                options={speedOptions(limit, currentPolicy !== null)}
                value={String(limit)}
                wrapperClassName="max-w-xs"
              />
              <p className="mt-1.5 text-xs text-ink-muted">{t("backup.speed.hint")}</p>
            </div>
          </>
        ) : policy.error ? (
          <div className="p-4">
            <ErrorState body={t("backup.policy.loadFailed")} onRetry={() => void policy.refresh()} />
          </div>
        ) : (
          <LoadingState />
        )}
        {currentPolicy?.effective_paused && !currentPolicy.paused ? (
          <div className="px-5 py-3">
            <Callout icon={<BatteryLow />} role="status" tone="warning">
              {t("backup.battery.active")}
            </Callout>
          </div>
        ) : null}
        {backup.policyFailed ? (
          <div className="px-5 py-3">
            <Callout role="alert" tone="danger">
              {t("backup.policy.failed")}
            </Callout>
          </div>
        ) : null}
      </SettingsCard>

      <Dialog
        actions={
          <>
            <Button onClick={() => setRemoving(null)} variant="ghost">
              {t("setup.cancel")}
            </Button>
            <Button
              leadingIcon={<Trash2 />}
              onClick={() => {
                const source = removing;
                setRemoving(null);
                if (source) void backup.removeSource(source);
              }}
              variant="danger"
            >
              {t("backup.remove.confirm")}
            </Button>
          </>
        }
        icon={<Trash2 />}
        onOpenChange={(open) => !open && setRemoving(null)}
        open={removing !== null}
        title={tf("backup.remove.title", { name: removing?.label ?? "" })}
        tone="danger"
      >
        <p>{t("backup.remove.body")}</p>
      </Dialog>
      <TakeoutImportDialog api={takeoutApi} onClose={() => setTakeoutOpen(false)} open={takeoutOpen} />
    </div>
  );
}
