import { Check, Copy, FileDown, Printer, ShieldAlert } from "lucide-react";
import { useId, useState } from "react";
import type { ApiClient } from "../../api/client";
import { apiClient } from "../../api/client";
import type { QrMatrix } from "../../api/qr";
import type { VaultStatus } from "../../api/vault";
import { confirmRecoveryKit } from "../../api/vault";
import { Button } from "../../components/Button";
import { Callout } from "../../components/Callout";
import { t } from "../../i18n/dictionary";
import { copyText } from "../../lib/clipboard";
import { errorCode } from "../onboarding/apiErrors";
import { canSavePdf, savePageAsPdf } from "../onboarding/desktopHost";
import { tf } from "../onboarding/format";
import { useSpaces } from "../spaces/spacesStore";
import { RecoveryCodeForm } from "./RecoveryCodeForm";
import { RecoveryKitSheet } from "./RecoveryKitSheet";
import { firstMismatchedGroup, formatRecoveryCode, matchesRecoveryCode, recoveryGroups } from "./recoveryCode";

export type RecoveryKitProps = {
  accountName?: string | null;
  client?: ApiClient;
  code: string;
  createdAt?: string | null;
  onConfirmed: (vault: VaultStatus | null) => void;
  /** Offer "Más tarde"; omit when saving the kit is mandatory. */
  onLater?: () => void;
  /** QR of `bento-recovery:<code>` for the printed kit, when the API provides one. */
  qr?: QrMatrix | null;
};

type Notice = "copied" | "copyFailed" | "pdfSaved" | "pdfFailed" | null;

const mismatchCodes = new Set(["recovery_code_invalid", "recovery_code_mismatch", "validation_failed"]);

/**
 * Shows a fresh recovery code and lets the person copy/print/save it. Confirming hides the code and asks for all of
 * it back, typed from wherever it was saved, so a kit copied with a mistake is caught now and not on the day it is
 * needed.
 */
export function RecoveryKit({
  accountName,
  client = apiClient,
  code,
  createdAt,
  onConfirmed,
  onLater,
  qr = null,
}: RecoveryKitProps) {
  const [checking, setChecking] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<Notice>(null);
  const [confirming, setConfirming] = useState(false);
  const [saving, setSaving] = useState(false);
  const [savedName, setSavedName] = useState<string | null>(null);
  const desktopPdf = canSavePdf();
  const spacesOn = useSpaces().data?.enabled === true;
  const codeLabelId = useId();
  const groups = recoveryGroups(code);

  async function copy() {
    setNotice((await copyText(formatRecoveryCode(code))) ? "copied" : "copyFailed");
  }

  async function save() {
    if (!desktopPdf) {
      window.print();
      return;
    }
    setSaving(true);
    try {
      const result = await savePageAsPdf(t("recovery.pdfName"));
      if (result?.saved) {
        setSavedName(result.fileName ?? null);
        setNotice("pdfSaved");
      }
    } catch (caught) {
      // A second click while the save dialog is open is not an error worth showing.
      if (!String(caught instanceof Error ? caught.message : caught).includes("pdf_save_in_progress"))
        setNotice("pdfFailed");
    } finally {
      setSaving(false);
    }
  }

  async function confirm(typed: string) {
    if (!matchesRecoveryCode(code, typed)) {
      const group = firstMismatchedGroup(code, typed);
      setError(group ? tf("recovery.confirm.mismatchGroup", { group: String(group) }) : t("recovery.confirm.mismatch"));
      return;
    }
    setConfirming(true);
    setError(null);
    try {
      const vault = await confirmRecoveryKit(formatRecoveryCode(typed), client);
      onConfirmed(vault);
    } catch (caught) {
      setError(
        mismatchCodes.has(errorCode(caught) ?? "") ? t("recovery.confirm.mismatch") : t("recovery.confirm.failed"),
      );
    } finally {
      setConfirming(false);
    }
  }

  const later = onLater ? (
    <Button onClick={onLater} variant="ghost">
      {t("recovery.later")}
    </Button>
  ) : null;

  if (checking)
    return (
      <div className="grid gap-5">
        <p className="text-sm text-ink-muted">{t("recovery.confirm.intro")}</p>
        <RecoveryCodeForm
          busy={confirming}
          error={error}
          extraActions={
            <>
              <Button
                onClick={() => {
                  setChecking(false);
                  setError(null);
                }}
                variant="ghost"
              >
                {t("recovery.confirm.back")}
              </Button>
              {later}
            </>
          }
          hint={t("recovery.confirm.hint")}
          onChange={() => setError(null)}
          onSubmit={(typed) => void confirm(typed)}
          submitLabel={t("recovery.confirm.submit")}
        />
        <RecoveryKitSheet accountName={accountName} code={code} createdAt={createdAt} qr={qr} />
      </div>
    );

  return (
    <div className="grid gap-5">
      <div>
        <p className="mb-2 text-sm font-medium text-ink" id={codeLabelId}>
          {t("recovery.code.label")}
        </p>
        {/* biome-ignore lint/a11y/useSemanticElements: ARIA role on a styled/virtualized div; the native element would change layout, default styles or virtualization */}
        <div
          aria-labelledby={codeLabelId}
          className="grid grid-cols-3 gap-2 rounded-xl border border-line bg-sunken p-2.5"
          data-testid="recovery-code"
          role="group"
        >
          {groups.map((group, index) => (
            <span
              className="rounded-md bg-raised px-2 py-2 text-center font-mono text-md font-medium tracking-[0.14em] text-ink shadow-xs ring-1 ring-line sm:text-lg"
              // biome-ignore lint/suspicious/noArrayIndexKey: static list without a stable id; items are never reordered
              key={`${group}-${index}`}
            >
              {group}
            </span>
          ))}
        </div>
        <div className="mt-3 flex flex-wrap items-center gap-2">
          <Button leadingIcon={notice === "copied" ? <Check /> : <Copy />} onClick={() => void copy()} size="sm">
            {notice === "copied" ? t("recovery.copied") : t("recovery.copy")}
          </Button>
          <Button
            leadingIcon={desktopPdf ? <FileDown /> : <Printer />}
            loading={saving}
            onClick={() => void save()}
            size="sm"
          >
            {desktopPdf ? t("recovery.savePdf") : t("recovery.print")}
          </Button>
          <span aria-live="polite" className="text-sm text-ink-muted" role="status">
            {notice === "pdfSaved"
              ? savedName
                ? tf("recovery.pdfSavedAs", { name: savedName })
                : t("recovery.pdfSaved")
              : null}
            {notice === "pdfFailed" ? t("recovery.pdfFailed") : null}
            {notice === "copyFailed" ? t("recovery.copyFailed") : null}
          </span>
        </div>
      </div>

      <Callout icon={<ShieldAlert />} tone="warning">
        {t("recovery.keepSafe")}
      </Callout>
      {spacesOn ? <p className="text-sm text-ink-muted">{t("spaces.recovery.kit")}</p> : null}

      <div className="flex flex-wrap items-center gap-2">
        <Button onClick={() => setChecking(true)} variant="primary">
          {t("recovery.confirm.saved")}
        </Button>
        {later}
      </div>

      <RecoveryKitSheet accountName={accountName} code={code} createdAt={createdAt} qr={qr} />
    </div>
  );
}
