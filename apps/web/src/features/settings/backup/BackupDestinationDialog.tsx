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
import { formatCount, formatMessage, formatPlural } from "../../../lib/format";
import { errorCode } from "../../onboarding/apiErrors";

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
      showToast({
        message: formatMessage(saved.since_ms == null ? "spaceBackup.done" : "spaceBackup.done.newOnly", names),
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

  return (
    <Dialog
      actions={
        <>
          <Button data-autofocus onClick={onClose} variant="ghost">
            {t("spaceBackup.cancel")}
          </Button>
          <Button disabled={!fresh} loading={saving} onClick={() => void save()} variant="primary">
            {formatMessage("spaceBackup.confirm", { space: target.name })}
          </Button>
        </>
      }
      icon={<HardDriveUpload />}
      onOpenChange={(next) => !next && onClose()}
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
        <p>
          {t("spaceBackup.dialog.fixed")}
          {source.one_shot || includeBefore ? null : ` ${t("spaceBackup.dialog.onward")}`}
        </p>
        <div aria-live="polite">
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
