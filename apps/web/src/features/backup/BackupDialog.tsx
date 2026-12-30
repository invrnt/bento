import { CircleCheck } from "lucide-react";
import { useEffect, useState } from "react";
import type { TelegramAccount } from "../../api/account";
import { getAccount } from "../../api/account";
import type { ApiClient } from "../../api/client";
import { apiClient } from "../../api/client";
import type { VaultStatus } from "../../api/vault";
import { Button } from "../../components/Button";
import { Callout } from "../../components/Callout";
import { Dialog } from "../../components/Dialog";
import { Spinner } from "../../components/Spinner";
import { t } from "../../i18n/dictionary";
import { TelegramSignIn } from "../account/TelegramSignIn";
import { useCreateVault } from "../onboarding/useCreateVault";

type Step = { kind: "checking" } | { kind: "signin" } | { kind: "creating"; account: TelegramAccount | null };

export type BackupDialogProps = {
  client?: ApiClient;
  loginPollIntervalMs?: number;
  /** The backup is on: the library starts uploading in the background. */
  onConnected: (vault: VaultStatus | null) => void;
  /** The Telegram account already has a Bento cloud: this device joins it (approval or recovery kit). */
  onExistingVault: () => void;
  onOpenChange: (open: boolean) => void;
  open: boolean;
  qrRefreshMs?: number;
};

/**
 * "Activar respaldo" in one step: scan the QR (or use the phone number) and the vault is created right away. Nothing
 * on this device is moved or deleted: the engine publishes the library and uploads every local file in the
 * background. The recovery kit is left for later (Activity keeps asking until it is saved).
 */
export function BackupDialog({
  client = apiClient,
  loginPollIntervalMs,
  onConnected,
  onExistingVault,
  onOpenChange,
  open,
  qrRefreshMs,
}: BackupDialogProps) {
  const [step, setStep] = useState<Step>({ kind: "checking" });

  useEffect(() => {
    if (!open) return;
    let cancelled = false;
    setStep({ kind: "checking" });
    void getAccount(client)
      .then((status) => {
        if (cancelled) return;
        setStep(
          status.step === "authorized" ? { account: status.account ?? null, kind: "creating" } : { kind: "signin" },
        );
      })
      .catch(() => !cancelled && setStep({ kind: "signin" }));
    return () => {
      cancelled = true;
    };
  }, [client, open]);

  const creating = step.kind === "creating";

  return (
    <Dialog
      description={creating ? t("backup.dialog.creatingBody") : t("backup.dialog.body")}
      onOpenChange={(next) => {
        // Creating the cloud is one request that cannot be taken back halfway: the dialog waits for it.
        if (!next && creating) return;
        onOpenChange(next);
      }}
      open={open}
      size="lg"
      title={creating ? t("backup.dialog.creatingTitle") : t("backup.dialog.title")}
    >
      {step.kind === "checking" ? (
        <div className="grid min-h-40 place-items-center">
          <Spinner />
        </div>
      ) : null}
      {step.kind === "signin" ? (
        <div className="grid gap-5">
          <TelegramSignIn
            client={client}
            onAuthorized={(account) => setStep({ account, kind: "creating" })}
            pollIntervalMs={loginPollIntervalMs}
            qrRefreshMs={qrRefreshMs}
          />
          <ul className="grid gap-1.5 rounded-lg bg-subtle px-4 py-3 text-sm text-ink">
            {[t("backup.dialog.point1"), t("backup.dialog.point2"), t("backup.dialog.point3")].map((point) => (
              <li className="flex gap-2" key={point}>
                <CircleCheck aria-hidden="true" className="mt-0.5 size-4 shrink-0 text-success" />
                {point}
              </li>
            ))}
          </ul>
        </div>
      ) : null}
      {step.kind === "creating" ? (
        <CreatingCloud
          account={step.account}
          client={client}
          onCreated={onConnected}
          onExistingVault={onExistingVault}
        />
      ) : null}
    </Dialog>
  );
}

function CreatingCloud({
  account: knownAccount,
  client,
  onCreated,
  onExistingVault,
}: {
  account: TelegramAccount | null;
  client: ApiClient;
  onCreated: (vault: VaultStatus | null) => void;
  onExistingVault: () => void;
}) {
  const { failed, retry } = useCreateVault(client, knownAccount, {
    onCreated: (vault) => onCreated(vault),
    onExistingVault,
  });

  if (failed) {
    return (
      <Callout
        action={
          <Button onClick={retry} size="sm">
            {t("common.retry")}
          </Button>
        }
        role="alert"
        tone="danger"
      >
        {t("firstRun.creating.failed")} {t("firstRun.creating.failedHint")}
      </Callout>
    );
  }

  return (
    <p aria-live="polite" className="flex items-center gap-2.5 py-6 text-base text-ink-muted" role="status">
      <Spinner className="text-accent-ink" />
      {t("firstRun.creating.working")}
    </p>
  );
}
