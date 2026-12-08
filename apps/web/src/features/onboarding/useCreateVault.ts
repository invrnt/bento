import { useEffect, useRef, useState } from "react";
import type { TelegramAccount } from "../../api/account";
import { getAccount } from "../../api/account";
import type { ApiClient } from "../../api/client";
import type { QrMatrix } from "../../api/qr";
import type { VaultStatus } from "../../api/vault";
import { createVault, getVault } from "../../api/vault";
import { recoveryQrFrom } from "../recovery/recoveryCode";
import { errorCode } from "./apiErrors";

export type CreateVaultCallbacks = {
  onCreated: (vault: VaultStatus | null, code: string | null, qr: QrMatrix | null) => void;
  onExistingVault: () => void;
};

export type CreateVault = {
  /** The signed-in account to greet; fetched when the caller does not know it yet. */
  account: TelegramAccount | null;
  failed: boolean;
  retry: () => void;
};

/**
 * "Creando tu nube": reuses a ready vault, hands a locked one to the unlock flow, else creates one.
 * Creating a vault is not idempotent, so it runs once per attempt.
 */
export function useCreateVault(
  client: ApiClient,
  knownAccount: TelegramAccount | null,
  { onCreated, onExistingVault }: CreateVaultCallbacks,
): CreateVault {
  const [account, setAccount] = useState(knownAccount);
  const [failed, setFailed] = useState(false);
  const [attempt, setAttempt] = useState(0);
  const startedAttempt = useRef<number | null>(null);
  const callbacks = useRef({ onCreated, onExistingVault });
  callbacks.current = { onCreated, onExistingVault };

  useEffect(() => {
    if (knownAccount) return;
    void getAccount(client)
      .then((status) => status.account && setAccount(status.account))
      .catch(() => undefined);
  }, [client, knownAccount]);

  useEffect(() => {
    // Creating a vault is not idempotent: run once per attempt.
    if (startedAttempt.current === attempt) return;
    startedAttempt.current = attempt;
    setFailed(false);
    void (async () => {
      try {
        const current = await getVault(client).catch(() => null);
        if (current?.state === "locked") return callbacks.current.onExistingVault();
        if (current?.state === "ready" || current?.state === "bootstrapping")
          return callbacks.current.onCreated(current, null, null);
        const created = await createVault(client);
        callbacks.current.onCreated(created.vault, created.recovery_code, recoveryQrFrom(created));
      } catch (caught) {
        if (errorCode(caught) === "vault_already_exists") callbacks.current.onExistingVault();
        else setFailed(true);
      }
    })();
  }, [attempt, client]);

  return { account, failed, retry: () => setAttempt((value) => value + 1) };
}
