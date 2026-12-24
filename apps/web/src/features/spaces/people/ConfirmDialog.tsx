import type { ReactNode } from "react";
import { useState } from "react";
import { Button } from "../../../components/Button";
import { Callout } from "../../../components/Callout";
import { Dialog } from "../../../components/Dialog";
import { t } from "../../../i18n/dictionary";
import { useBusyFocus } from "../../../lib/focus";
import { useMounted } from "./useMounted";

/** "¿Quitar a Carlos de Familia?": what will happen, the way back (focused) and the action. */
export function ConfirmDialog({
  cancelLabel = t("setup.cancel"),
  children,
  confirmLabel,
  errorText,
  icon,
  onClose,
  onConfirm,
  title,
  tone = "danger",
}: {
  cancelLabel?: string;
  children: ReactNode;
  confirmLabel: string;
  errorText: (error: unknown) => string;
  icon: ReactNode;
  onClose: () => void;
  /** The dialog closes when it ends, unless it answers false, and shows why when it fails. */
  onConfirm: () => Promise<unknown>;
  title: string;
  tone?: "danger" | "default";
}) {
  const mounted = useMounted();
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const { buttonRef, statusRef } = useBusyFocus(busy);

  async function confirm() {
    setBusy(true);
    setProblem(null);
    try {
      if ((await onConfirm()) !== false && mounted.current) onClose();
    } catch (error) {
      setProblem(errorText(error));
      setBusy(false);
    }
  }

  return (
    <Dialog
      actions={
        <>
          <Button data-autofocus disabled={busy} onClick={onClose} variant={tone === "danger" ? "secondary" : "ghost"}>
            {cancelLabel}
          </Button>
          <Button
            loading={busy}
            onClick={() => void confirm()}
            ref={buttonRef}
            variant={tone === "danger" ? "danger" : "primary"}
          >
            {confirmLabel}
          </Button>
        </>
      }
      icon={icon}
      // While it is being done, closing would look like it was cancelled.
      onOpenChange={(open) => !open && !busy && onClose()}
      open
      title={title}
      tone={tone}
    >
      <div className="grid gap-3">
        {children}
        <p className="text-sm text-ink-muted outline-none empty:hidden" ref={statusRef} role="status" tabIndex={-1}>
          {busy ? t("people.working") : null}
        </p>
        {problem ? (
          <Callout role="alert" tone="danger">
            {problem}
          </Callout>
        ) : null}
      </div>
    </Dialog>
  );
}
