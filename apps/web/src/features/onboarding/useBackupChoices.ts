import { useEffect, useState } from "react";
import type { BackupSource, BackupSuggestion } from "../../api/backup";
import { addBackupSource, listBackupSources, listBackupSuggestions } from "../../api/backup";
import type { ApiClient } from "../../api/client";
import type { MessageKey } from "../../i18n/dictionary";
import { backupErrorKey, backupSuggestionLabel, folderLabel } from "./backupSources";

export type BackupChoice = {
  added: boolean;
  error: MessageKey | null;
  kind: BackupSuggestion["kind"] | null;
  label: string;
  path: string;
  recommended: boolean;
  selected: boolean;
};

/** Folders already backed up first (kept selected), then new suggestions with only the recommended ones preselected. */
export function initialBackupChoices(
  sources: Pick<BackupSource, "label" | "path">[],
  suggestions: BackupSuggestion[],
): BackupChoice[] {
  const existing = new Set(sources.map((source) => source.path));
  return [
    ...sources.map((source) => ({
      added: true,
      error: null,
      kind: null,
      label: source.label,
      path: source.path,
      recommended: false,
      selected: true,
    })),
    ...suggestions
      .filter((suggestion) => !existing.has(suggestion.path))
      .sort((a, b) => Number(Boolean(b.recommended)) - Number(Boolean(a.recommended)))
      .map((suggestion) => {
        const recommended = Boolean(suggestion.recommended);
        return {
          added: false,
          error: null,
          kind: suggestion.kind,
          label: backupSuggestionLabel(suggestion),
          path: suggestion.path,
          recommended,
          selected: recommended,
        };
      }),
  ];
}

/** Adds a typed or picked folder (trimmed), or selects it when it is already listed. Blank paths change nothing. */
export function withBackupPath(list: BackupChoice[], path: string): BackupChoice[] {
  const trimmed = path.trim();
  if (!trimmed) return list;
  if (list.some((choice) => choice.path === trimmed)) {
    return list.map((choice) => (choice.path === trimmed ? { ...choice, selected: true } : choice));
  }
  return [
    ...list,
    {
      added: false,
      error: null,
      kind: null,
      label: folderLabel(trimmed),
      path: trimmed,
      recommended: false,
      selected: true,
    },
  ];
}

export type BackupChoices = {
  addPath: (path: string) => void;
  choices: BackupChoice[] | null;
  /** Adds every selected folder not added yet; resolves `true` when all of them are now backed up. */
  save: () => Promise<boolean>;
  saving: boolean;
  setSelected: (path: string, selected: boolean) => void;
};

/** "Elige qué respaldar": existing sources + suggestions, and saving the selection as backup sources. */
export function useBackupChoices(client: ApiClient): BackupChoices {
  const [choices, setChoices] = useState<BackupChoice[] | null>(null);
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    let cancelled = false;
    void Promise.all([
      listBackupSuggestions(client).catch(() => ({ items: [] as BackupSuggestion[] })),
      listBackupSources(client).catch(() => ({ items: [] })),
    ]).then(([suggestions, sources]) => {
      if (cancelled) return;
      setChoices(initialBackupChoices(sources.items ?? [], suggestions.items ?? []));
    });
    return () => {
      cancelled = true;
    };
  }, [client]);

  function addPath(path: string) {
    if (!path.trim()) return;
    setChoices((current) => withBackupPath(current ?? [], path));
  }

  function setSelected(path: string, selected: boolean) {
    setChoices(
      (current) => current?.map((item) => (item.path === path ? { ...item, error: null, selected } : item)) ?? current,
    );
  }

  async function save(): Promise<boolean> {
    if (!choices) return false;
    setSaving(true);
    const next = await Promise.all(
      choices.map(async (choice) => {
        if (!choice.selected || choice.added) return choice;
        try {
          await addBackupSource(choice.path, choice.label, client);
          return { ...choice, added: true, error: null };
        } catch (caught) {
          return { ...choice, error: backupErrorKey(caught) };
        }
      }),
    );
    setChoices(next);
    setSaving(false);
    return next.every((choice) => !choice.selected || choice.added);
  }

  return { addPath, choices, save, saving, setSelected };
}
