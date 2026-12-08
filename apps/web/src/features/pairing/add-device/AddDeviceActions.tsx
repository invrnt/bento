import { ArrowLeft, RotateCw } from "lucide-react";
import { Button } from "../../../components/Button";
import { t } from "../../../i18n/dictionary";
import type { AddDevicePhase } from "./addDevicePhase";

/** The dialog buttons for each phase of adding a device. */
export function AddDeviceActions({
  acting,
  onApprove,
  onClose,
  onReject,
  onRetry,
  onShowOwnCode,
  phase,
  typed,
}: {
  acting: "approve" | "reject" | null;
  onApprove: () => void;
  onClose: () => void;
  onReject: () => void;
  onRetry: () => void;
  onShowOwnCode: () => void;
  phase: AddDevicePhase;
  /** The code came from the other device: retrying asks for it again instead of generating one. */
  typed: boolean;
}) {
  switch (phase) {
    case "enter-code":
      return (
        <>
          <Button leadingIcon={<ArrowLeft />} onClick={onShowOwnCode} variant="ghost">
            {t("hostPair.enter.back")}
          </Button>
          <Button onClick={onClose} variant="ghost">
            {t("hostPair.cancel")}
          </Button>
        </>
      );
    case "approve":
      return (
        <>
          <Button disabled={acting !== null} loading={acting === "reject"} onClick={onReject}>
            {t("hostPair.approve.reject")}
          </Button>
          <Button
            data-autofocus
            disabled={acting !== null}
            loading={acting === "approve"}
            onClick={onApprove}
            variant="primary"
          >
            {t("hostPair.approve.accept")}
          </Button>
        </>
      );
    case "completed":
    case "rejected":
      return (
        <Button data-autofocus onClick={onClose} variant="primary">
          {t("hostPair.done")}
        </Button>
      );
    case "expired":
    case "failed":
    case "start-failed":
    case "relay-unavailable":
      return (
        <>
          <Button onClick={onClose} variant="ghost">
            {t("common.close")}
          </Button>
          <Button data-autofocus leadingIcon={<RotateCw />} onClick={onRetry} variant="primary">
            {phase === "expired" && !typed ? t("hostPair.newCode") : t("common.retry")}
          </Button>
        </>
      );
    default:
      return (
        <Button onClick={onClose} variant="ghost">
          {t("hostPair.cancel")}
        </Button>
      );
  }
}
