import { ArrowLeft, Smartphone } from "lucide-react";
import { useState } from "react";
import { Button } from "../../../components/Button";
import { Input } from "../../../components/Input";
import { t } from "../../../i18n/dictionary";
import { HeroIcon, SetupFrame } from "../../onboarding/SetupFrame";
import type { PairingProblem } from "../pairingErrors";
import { ProblemCallout } from "./ProblemCallout";

/** Enough digits for a number with its country code; the engine checks it for real. */
export function isPlausiblePhone(value: string): boolean {
  const digits = value.replace(/\D/g, "");
  return digits.length >= 6 && digits.length <= 15;
}

/** "Entrar con mi teléfono": the Telegram number whose devices should get the request. */
export function PhoneStep({
  onBack,
  onSubmit,
  onUseTelegram,
  problem,
  submitting,
}: {
  onBack: () => void;
  onSubmit: (phone: string) => void;
  onUseTelegram: () => void;
  problem: PairingProblem | null;
  submitting: boolean;
}) {
  const [phone, setPhone] = useState("");

  return (
    <SetupFrame
      description={t("join.phone.body")}
      footer={
        <>
          <Button leadingIcon={<ArrowLeft />} onClick={onBack} variant="ghost">
            {t("setup.back")}
          </Button>
          <Button onClick={onUseTelegram} variant="ghost">
            {t("join.phone.useTelegram")}
          </Button>
        </>
      }
      hero={
        <HeroIcon>
          <Smartphone />
        </HeroIcon>
      }
      stepKey="phone"
      title={t("join.phone.title")}
      width="md"
    >
      <form
        className="grid gap-4"
        onSubmit={(event) => {
          event.preventDefault();
          if (isPlausiblePhone(phone)) onSubmit(phone);
        }}
      >
        <Input
          autoComplete="tel"
          autoFocus
          hint={t("join.phone.hint")}
          inputMode="tel"
          label={t("join.phone.label")}
          onChange={(event) => setPhone(event.target.value)}
          type="tel"
          value={phone}
          wrapperClassName="max-w-sm"
        />
        <div>
          <Button disabled={!isPlausiblePhone(phone)} loading={submitting} size="lg" type="submit" variant="primary">
            {t("join.phone.submit")}
          </Button>
        </div>
        {problem ? <ProblemCallout problem={problem} /> : null}
      </form>
    </SetupFrame>
  );
}
