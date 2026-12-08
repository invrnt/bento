import { useState } from "react";
import type { BackupPolicy, BackupSource } from "../../../api/backup";
import {
  addBackupSource,
  getBackupPolicy,
  importOnce,
  listBackupSources,
  listBackupSuggestions,
  removeBackupSource,
  scanBackupSource,
  updateBackupPolicy,
  updateBackupSource,
} from "../../../api/backup";
import type { ApiClient } from "../../../api/client";
import type { MessageKey } from "../../../i18n/dictionary";
import { usePolledResource } from "../../../lib/usePolledResource";
import { backupErrorKey, folderLabel } from "../../onboarding/backupSources";

export type BackupPolicyPatch = Partial<Pick<BackupPolicy, "bandwidth_limit_kbps" | "pause_on_battery" | "paused">>;

/** Ajustes › Respaldo data: folders (polled), suggestions, the policy with optimistic edits, and folder actions. */
export function useBackupSettings(client: ApiClient, pollIntervalMs: number) {
  const sources = usePolledResource(() => listBackupSources(client), pollIntervalMs);
  const suggestions = usePolledResource(() => listBackupSuggestions(client), null);
  const policy = usePolledResource(() => getBackupPolicy(client), null);
  const [policyOverride, setPolicyOverride] = useState<BackupPolicy | null>(null);
  const [policyFailed, setPolicyFailed] = useState(false);
  const [sourceError, setSourceError] = useState<MessageKey | null>(null);
  const [importedName, setImportedName] = useState<string | null>(null);
  const currentPolicy = policyOverride ?? policy.data;

  async function changePolicy(patch: BackupPolicyPatch) {
    setPolicyFailed(false);
    if (currentPolicy) setPolicyOverride({ ...currentPolicy, ...patch });
    try {
      setPolicyOverride(await updateBackupPolicy(patch, client));
    } catch {
      setPolicyOverride(null);
      setPolicyFailed(true);
    }
  }

  async function addFolder(path: string) {
    setSourceError(null);
    try {
      await addBackupSource(path, folderLabel(path), client);
      await sources.refresh();
    } catch (caught) {
      setSourceError(backupErrorKey(caught));
    }
  }

  async function importFolderOnce(path: string) {
    setSourceError(null);
    setImportedName(null);
    try {
      await importOnce(path, client);
      setImportedName(folderLabel(path));
      await sources.refresh();
    } catch (caught) {
      setSourceError(backupErrorKey(caught));
    }
  }

  async function runSourceAction(action: () => Promise<unknown>) {
    setSourceError(null);
    try {
      await action();
      await sources.refresh();
    } catch {
      setSourceError("backup.error.action");
    }
  }

  return {
    addFolder,
    changePolicy,
    currentPolicy,
    importedName,
    importFolderOnce,
    policy,
    policyFailed,
    removeSource: (source: BackupSource) => runSourceAction(() => removeBackupSource(source.id, client)),
    scanSource: (source: BackupSource) => runSourceAction(() => scanBackupSource(source.id, client)),
    sourceError,
    sources,
    suggestions,
    toggleSource: (source: BackupSource, enabled: boolean) =>
      runSourceAction(() => updateBackupSource(source.id, { enabled }, client)),
  };
}
