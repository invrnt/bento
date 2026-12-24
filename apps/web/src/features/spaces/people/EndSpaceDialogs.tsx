import { LogOut, Trash2 } from "lucide-react";
import { useId, useState } from "react";
import type { Space } from "../../../api/spaces";
import { spacesApi } from "../../../api/spaces";
import { Button } from "../../../components/Button";
import { Callout } from "../../../components/Callout";
import { Dialog } from "../../../components/Dialog";
import { Input } from "../../../components/Input";
import { t } from "../../../i18n/dictionary";
import { useBusyFocus } from "../../../lib/focus";
import { formatMessage, formatPlural } from "../../../lib/format";
import { apiErrorBody, errorCode } from "../../onboarding/apiErrors";
import { spaceName } from "../spaceModel";
import { ConfirmDialog } from "./ConfirmDialog";
import { spaceErrorText } from "./spaceErrors";
import { useMounted } from "./useMounted";

type EndSpaceDialogProps = {
  onClose: () => void;
  /** It was asked for: read the spaces again. */
  onDone: () => Promise<void>;
  space: Space;
};

type Unsent = { changes: number; uploads: number };

/** What `409 space_uploads_pending` says this device has not sent. */
function unsent(error: unknown): Unsent | null {
  const body = apiErrorBody(error);
  if (body?.code !== "space_uploads_pending") return null;
  const count = (value: unknown) => (typeof value === "number" ? value : 0);
  return { changes: count(body.details?.changes), uploads: count(body.details?.uploads) };
}

/** "¿Salir de Familia?"; when something was not sent, a second question before it is lost. */
export function LeaveSpaceDialog({ onClose, onDone, space }: EndSpaceDialogProps) {
  const [pending, setPending] = useState<Unsent | null>(null);
  const names = { space: spaceName(space) };
  const errorText = (error: unknown) => spaceErrorText(error, names.space);

  if (pending) {
    return (
      <ConfirmDialog
        cancelLabel={t("people.leave.pending.wait")}
        confirmLabel={t("people.leave.pending.discard")}
        errorText={errorText}
        icon={<LogOut />}
        key="pending"
        onClose={onClose}
        onConfirm={async () => {
          await spacesApi.leave(space.id, { discard_pending: true });
          await onDone();
        }}
        title={formatMessage("people.leave.pending.title", names)}
      >
        <div className="grid gap-2 text-ink" role="alert">
          {pending.uploads > 0 ? (
            <p>
              {formatPlural(pending.uploads, {
                one: "people.leave.pending.files.one",
                other: "people.leave.pending.files.other",
              })}
            </p>
          ) : null}
          {pending.changes > 0 || pending.uploads === 0 ? <p>{t("people.leave.pending.changes")}</p> : null}
        </div>
      </ConfirmDialog>
    );
  }

  return (
    <ConfirmDialog
      confirmLabel={t("people.leave.confirm")}
      errorText={errorText}
      icon={<LogOut />}
      key="ask"
      onClose={onClose}
      onConfirm={async () => {
        try {
          await spacesApi.leave(space.id);
        } catch (error) {
          const left = unsent(error);
          if (!left) throw error;
          setPending(left);
          return false;
        }
        await onDone();
      }}
      title={formatMessage("people.leave.title", names)}
    >
      <p className="text-ink">{formatMessage("people.leave.body", names)}</p>
      <p className="font-medium text-ink">{t("people.leave.final")}</p>
    </ConfirmDialog>
  );
}

/** "Eliminar Familia para todos": the person types the name of the space. */
export function DeleteSpaceDialog({ onClose, onDone, space }: EndSpaceDialogProps) {
  const formId = useId();
  const mounted = useMounted();
  const [typed, setTyped] = useState("");
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const { buttonRef, statusRef } = useBusyFocus(busy);
  const name = spaceName(space);
  const names = { space: name };

  async function confirm() {
    setBusy(true);
    setProblem(null);
    try {
      await spacesApi.delete(space.id, typed.trim());
      await onDone();
      if (mounted.current) onClose();
    } catch (error) {
      setProblem(spaceErrorText(error, name));
      setBusy(false);
      // Somebody may have renamed it from another device.
      if (errorCode(error) === "space_confirm_mismatch") void onDone();
    }
  }

  return (
    <Dialog
      actions={
        <>
          <Button disabled={busy} onClick={onClose}>
            {t("setup.cancel")}
          </Button>
          <Button
            disabled={typed.trim() !== name}
            form={formId}
            loading={busy}
            ref={buttonRef}
            type="submit"
            variant="danger"
          >
            {t("people.delete.confirm")}
          </Button>
        </>
      }
      icon={<Trash2 />}
      onOpenChange={(open) => !open && !busy && onClose()}
      open
      title={formatMessage("people.delete.title", names)}
      tone="danger"
    >
      <form
        className="grid gap-4"
        id={formId}
        onSubmit={(event) => {
          event.preventDefault();
          if (!busy && typed.trim() === name) void confirm();
        }}
      >
        <p className="text-ink">
          {formatPlural(space.members_count, { one: "people.delete.body.one", other: "people.delete.body.other" })}
        </p>
        <Input
          autoComplete="off"
          data-autofocus
          label={formatMessage("people.delete.type", names)}
          onChange={(event) => setTyped(event.target.value)}
          spellCheck={false}
          value={typed}
        />
        <p className="text-sm text-ink-muted outline-none empty:hidden" ref={statusRef} role="status" tabIndex={-1}>
          {busy ? t("people.working") : null}
        </p>
        {problem ? (
          <Callout role="alert" tone="danger">
            {problem}
          </Callout>
        ) : null}
      </form>
    </Dialog>
  );
}
