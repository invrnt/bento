import { Unplug } from "lucide-react";
import { Button } from "../../../components/Button";
import { Callout } from "../../../components/Callout";
import { Input } from "../../../components/Input";
import { t } from "../../../i18n/dictionary";
import { isCompletePairingCode } from "../pairingCode";
import type { PairingProblem } from "../pairingErrors";
import { pairingProblemKeys } from "../pairingErrors";
import { enteredCodeFieldKey } from "./addDevicePhase";

/** "¿El otro equipo muestra un código?": type the code the new device shows. */
export function EnterCodeForm({
  adding,
  code,
  onCodeChange,
  onSubmit,
  problem,
}: {
  adding: boolean;
  code: string;
  onCodeChange: (value: string) => void;
  onSubmit: () => void;
  problem: PairingProblem | null;
}) {
  const fieldKey = enteredCodeFieldKey(problem);
  const fieldError = fieldKey ? t(fieldKey) : undefined;

  return (
    <form
      className="grid gap-4"
      onSubmit={(event) => {
        event.preventDefault();
        onSubmit();
      }}
    >
      <p className="text-base text-ink-muted">{t("hostPair.enter.body")}</p>
      <Input
        autoCapitalize="characters"
        autoComplete="off"
        autoFocus
        className="h-11 font-mono text-lg tracking-[0.12em]"
        error={fieldError}
        hint={t("hostPair.enter.hint")}
        label={t("hostPair.enter.label")}
        onChange={(event) => onCodeChange(event.target.value)}
        placeholder={t("join.code.placeholder")}
        spellCheck={false}
        value={code}
        wrapperClassName="max-w-sm"
      />
      <div>
        <Button disabled={!isCompletePairingCode(code)} loading={adding} type="submit" variant="primary">
          {t("hostPair.enter.submit")}
        </Button>
      </div>
      {problem === "relayUnavailable" ? (
        <Callout icon={<Unplug />} role="alert" title={t("hostPair.relay.title")} tone="warning">
          {t("hostPair.relay.body")}
        </Callout>
      ) : problem && !fieldError ? (
        <Callout role="alert" tone="danger">
          {t(pairingProblemKeys[problem])}
        </Callout>
      ) : null}
    </form>
  );
}
