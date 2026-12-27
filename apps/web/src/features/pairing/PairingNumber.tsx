import { t } from "../../i18n/dictionary";
import { cx } from "../../lib/cx";
import { tf } from "../onboarding/format";

const tile =
  "grid h-20 min-w-24 place-items-center rounded-2xl border border-line bg-subtle px-4 font-mono text-[2.5rem] font-semibold leading-none tabular-nums text-ink shadow-xs";

/** The two-digit number a new device shows, big, for the person to find on their other device. */
export function PairingNumber({ className, number }: { className?: string; number: number }) {
  return (
    <div className={cx("flex justify-center", className)}>
      <span
        aria-label={tf("join.number.label", { number: String(number) })}
        className={cx(tile, "h-24 min-w-32 text-[3.25rem]")}
        data-testid="pairing-number"
        role="img"
      >
        {number}
      </span>
    </div>
  );
}

/** Three numbers to tap, one of them the new device's. Order and decoys come from the API. */
export function NumberChoices({
  choices,
  disabled,
  onPick,
}: {
  choices: number[];
  disabled?: boolean;
  onPick: (number: number) => void;
}) {
  return (
    <fieldset className="flex flex-wrap justify-center gap-3" data-testid="pairing-number-choices">
      <legend className="sr-only">{t("hostPair.number.choices")}</legend>
      {choices.map((number) => (
        <button
          aria-label={tf("hostPair.number.choose", { number: String(number) })}
          className={cx(
            tile,
            "cursor-pointer transition-colors hover:border-accent hover:bg-accent-soft focus-ring disabled:cursor-not-allowed disabled:opacity-60",
          )}
          disabled={disabled}
          key={number}
          onClick={() => onPick(number)}
          type="button"
        >
          {number}
        </button>
      ))}
    </fieldset>
  );
}
