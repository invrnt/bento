import { useSyncExternalStore } from "react";
import type { VaultStatus } from "../../api/vault";
import { reconnectReason } from "../../api/vault";

/**
 * "Probar sin cuenta": the library lives only on this device until the person turns on the Telegram backup. The
 * backup is always recommended, so the sidebar keeps a card and Photos/Drive show a banner that can be snoozed.
 */

/** Vault states with no cloud copy of the library. A device that lost its session reconnects instead. */
export function needsBackup(vault: Pick<VaultStatus, "reason" | "state"> | null | undefined): boolean {
  if (!vault) return false;
  if (vault.state === "local_only" || vault.state === "no_vault") return true;
  return vault.state === "signed_out" && reconnectReason(vault) === null;
}

/* ------------------------------------------------------------------------------------------------
 * Dialog store: any screen can open "Activar respaldo"; App mounts the one dialog.
 * --------------------------------------------------------------------------------------------- */

type BackupState = { open: boolean; revision: number };

const listeners = new Set<() => void>();
let state: BackupState = { open: false, revision: 0 };

function emit(next: BackupState) {
  state = next;
  for (const listener of listeners) listener();
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

export function openBackupDialog(): void {
  if (!state.open) emit({ ...state, open: true });
}

export function closeBackupDialog(): void {
  if (state.open) emit({ ...state, open: false });
}

/** The backup turned on (or the vault changed): every nudge reads the vault again. */
export function backupChanged(): void {
  emit({ open: false, revision: state.revision + 1 });
}

export function useBackupDialog(): BackupState {
  return useSyncExternalStore(subscribe, () => state);
}

/* ------------------------------------------------------------------------------------------------
 * Banner snooze: "Ahora no" hides the banner for a week; the sidebar card always stays.
 * --------------------------------------------------------------------------------------------- */

const snoozeKey = "bento:backup-banner-snoozed-until";
export const BANNER_SNOOZE_MS = 7 * 24 * 60 * 60 * 1000;

export function isBannerSnoozed(now: number = Date.now()): boolean {
  try {
    const until = Number(window.localStorage.getItem(snoozeKey));
    return Number.isFinite(until) && until > now;
  } catch {
    return false;
  }
}

export function snoozeBanner(now: number = Date.now()): void {
  try {
    window.localStorage.setItem(snoozeKey, String(now + BANNER_SNOOZE_MS));
  } catch {
    // Without storage the banner hides for this session only (the caller keeps it hidden).
  }
}
