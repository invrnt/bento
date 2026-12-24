import { Eye, HardDriveUpload, Lock } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import type { BackupSource } from "../../../api/backup";
import { listBackupSources, updateBackupSource } from "../../../api/backup";
import type { ApiClient } from "../../../api/client";
import { clientForSpace } from "../../../api/client";
import { personalSpaceId } from "../../../api/spaces";
import { Button } from "../../../components/Button";
import { Callout } from "../../../components/Callout";
import { Checkbox } from "../../../components/Checkbox";
import { Dialog } from "../../../components/Dialog";
import { showToast } from "../../../components/Toast";
import { t } from "../../../i18n/dictionary";
import { useBusyFocus } from "../../../lib/focus";
import { formatCount, formatDay, formatMessage, formatPlural } from "../../../lib/format";
import { errorCode } from "../../onboarding/apiErrors";

/** Which files the change counts for. A folder imported once goes whole, and says so elsewhere. */
function scopeText(source: BackupSource, targetId: string): string | null {
  if (source.one_shot) return null;
  if (source.error === "space_ended") {
    // The start point stays when its space ended: what came since then was meant to be saved, and goes too.
    return source.since_ms == null
      ? t("spaceBackup.dialog.endedAll")
      : formatMessage("spaceBackup.dialog.endedSince", { date: formatDay(new Date(source.since_ms).toISOString()) });
  }
  // The same space again, for the files an ended one left behind: nothing changes for the rest.
  return (source.space_id ?? personalSpaceId) === targetId ? null : t("spaceBackup.dialog.onward");
}

/** The engine answers with the folder as it is, also when nothing was changed. */
function isApplied(saved: BackupSource, targetId: string): boolean {
  return (
    (saved.space_id ?? personalSpaceId) === targetId &&
    saved.error !== "space_ended" &&
    (saved.space_ended_files ?? 0) === 0
  );
}

/**
 * Confirms where a backup folder saves from now on: who will see it and what goes. The folder is read again first, since
 * the files left behind by an ended space, all of which go to the chosen one, may have changed since the list was drawn.
 */
export function BackupDestinationDialog({
  client,
  onChanged,
  onClose,
  source,
  target,
}: {
  client: ApiClient;
  onChanged: () => void;
  onClose: () => void;
  source: BackupSource;
  target: { id: string; name: string };
}) {
  const [fresh, setFresh] = useState<BackupSource | null>(null);
  const [checkFailed, setCheckFailed] = useState(false);
  const [includeBefore, setIncludeBefore] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const open = useRef(true);
  const { buttonRef, statusRef } = useBusyFocus(saving);
  const personal = target.id === personalSpaceId;
  const names = { folder: source.label, space: target.name };

  const check = useCallback(async () => {
    setCheckFailed(false);
    try {
      const { items } = await listBackupSources(client);
      const found = items.find((item) => item.id === source.id);
      if (!open.current) return;
      if (found) setFresh(found);
      else setCheckFailed(true);
    } catch {
      if (open.current) setCheckFailed(true);
    }
  }, [client, source.id]);

  useEffect(() => {
    open.current = true;
    void check();
    return () => {
      open.current = false;
    };
  }, [check]);

  const waiting = fresh?.space_ended_files ?? 0;
  const ended = fresh?.error === "space_ended";
  const canIncludeBefore = personal && !source.one_shot && fresh?.since_ms != null;

  async function save() {
    if (!fresh || saving) return;
    setSaving(true);
    setError(null);
    try {
      // Nothing but the destination: `space_id` is a choice of the person, never sent along with another change.
      const saved = await updateBackupSource(
        source.id,
        { space_id: target.id, ...(canIncludeBefore && includeBefore ? { since_ms: null } : {}) },
        clientForSpace(target.id, client),
      );
      if (!isApplied(saved, target.id)) {
        // The folder changed meanwhile, for example another space ended: show how it is now and let them choose again.
        onChanged();
        if (!open.current) {
          showToast({ message: t("spaceBackup.error.notApplied"), tone: "danger" });
          return;
        }
        setFresh(saved);
        setError(t("spaceBackup.error.notApplied"));
        setSaving(false);
        return;
      }
      const onlyNew = saved.since_ms != null && !ended && waiting === 0;
      showToast({
        message: formatMessage(onlyNew ? "spaceBackup.done.newOnly" : "spaceBackup.done", names),
        tone: "success",
      });
      onChanged();
      if (open.current) onClose();
    } catch (caught) {
      const code = errorCode(caught);
      const message =
        code === "space_not_found"
          ? t("spaceBackup.error.spaceGone")
          : code === "space_not_ready"
            ? formatMessage("spaceBackup.error.notReady", { space: target.name })
            : t("spaceBackup.error.generic");
      if (!open.current) {
        showToast({ message, tone: "danger" });
        return;
      }
      setError(message);
      setSaving(false);
    }
  }

  // Once it is sent, closing would look like cancelling.
  function close() {
    if (!saving) onClose();
  }

  const scope = fresh && !includeBefore ? scopeText(fresh, target.id) : null;

  return (
    <Dialog
      actions={
        <>
          <Button data-autofocus disabled={saving} onClick={close} variant="ghost">
            {t("spaceBackup.cancel")}
          </Button>
          <Button disabled={!fresh} loading={saving} onClick={() => void save()} ref={buttonRef} variant="primary">
            {formatMessage("spaceBackup.confirm", { space: target.name })}
          </Button>
        </>
      }
      icon={<HardDriveUpload />}
      onOpenChange={(next) => !next && close()}
      open
      title={formatMessage("spaceBackup.dialog.title", names)}
    >
      <div className="grid gap-3">
        <Callout icon={personal ? <Lock /> : <Eye />} tone={personal ? "neutral" : "warning"}>
          {personal
            ? t("spaceBackup.dialog.onlyYou")
            : formatMessage("spaceBackup.dialog.visible", { space: target.name })}
        </Callout>
        <p>{formatMessage(source.one_shot ? "spaceBackup.dialog.newOneShot" : "spaceBackup.dialog.newOnly", names)}</p>
        <p>{t("spaceBackup.dialog.fixed")}</p>
        <div aria-live="polite" className="grid gap-3">
          {scope ? <p className={ended ? "font-medium text-ink" : undefined}>{scope}</p> : null}
          {!fresh && !checkFailed ? <p>{t("spaceBackup.dialog.checking")}</p> : null}
          {waiting > 0 ? (
            <p className="font-medium text-ink">
              {formatPlural(
                waiting,
                { one: "spaceBackup.dialog.waiting.one", other: "spaceBackup.dialog.waiting.other" },
                { count: formatCount(waiting), space: target.name },
              )}
            </p>
          ) : null}
        </div>
        {canIncludeBefore ? (
          <Checkbox
            checked={includeBefore}
            description={t("spaceBackup.dialog.beforeHint")}
            disabled={saving}
            label={t("spaceBackup.dialog.before")}
            onChange={(event) => setIncludeBefore(event.target.checked)}
          />
        ) : null}
        <div aria-live="polite">
          {saving ? (
            <p className="text-ink outline-none" ref={statusRef} tabIndex={-1}>
              {t("spaceBackup.dialog.preparing")}
            </p>
          ) : null}
        </div>
        {checkFailed ? (
          <Callout
            action={
              <Button onClick={() => void check()} size="sm" variant="secondary">
                {t("common.retry")}
              </Button>
            }
            role="alert"
            tone="danger"
          >
            {t("spaceBackup.error.checkFailed")}
          </Callout>
        ) : null}
        {error ? (
          <Callout role="alert" tone="danger">
            {error}
          </Callout>
        ) : null}
      </div>
    </Dialog>
  );
}
