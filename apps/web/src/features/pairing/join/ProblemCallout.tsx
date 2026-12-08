import type { ReactNode } from "react";
import { Callout } from "../../../components/Callout";
import { t } from "../../../i18n/dictionary";
import type { PairingProblem } from "../pairingErrors";
import { pairingProblemKeys } from "../pairingErrors";

export function ProblemCallout({ action, problem }: { action?: ReactNode; problem: PairingProblem }) {
  return (
    <Callout action={action} role="alert" tone={problem === "relayUnavailable" ? "warning" : "danger"}>
      {t(pairingProblemKeys[problem])}
    </Callout>
  );
}
