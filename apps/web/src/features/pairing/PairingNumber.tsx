import { t } from "../../i18n/dictionary";
import { cx } from "../../lib/cx";
import { tf } from "../onboarding/format";

const tile =
  "grid h-20 min-w-24 place-items-center rounded-2xl border border-line bg-subtle px-4 font-mono text-[2.5rem] font-semibold leading-none tabular-nums text-ink shadow-xs";

/** The two-digit number a new device shows, big, for the person to type on their other device. */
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

/**
 * The new device's number, typed: guessing it blind works once in ninety, where picking among a few would not.
 * Only two digits; approving waits for both.
 */
export function NumberEntry({
  disabled,
  onChange,
  onSubmit,
  value,
}: {
  disabled?: boolean;
  onChange: (value: string) => void;
  onSubmit: () => void;
  value: string;
}) {
  return (
    <form
      className="flex justify-center"
      onSubmit={(event) => {
        event.preventDefault();
        if (value.length === 2) onSubmit();
      }}
    >
      <label className="sr-only" htmlFor="pairing-number-entry">
        {t("hostPair.number.field")}
      </label>
      <input
        autoComplete="off"
        className={cx(
          tile,
          "w-32 text-center placeholder:text-ink-subtle/50 focus-ring disabled:cursor-not-allowed disabled:opacity-60",
        )}
        data-autofocus
        data-testid="pairing-number-entry"
        disabled={disabled}
        id="pairing-number-entry"
        inputMode="numeric"
        maxLength={2}
        onChange={(event) => onChange(event.target.value.replace(/\D/g, "").slice(0, 2))}
        pattern="[0-9]*"
        placeholder="··"
        spellCheck={false}
        type="text"
        value={value}
      />
    </form>
  );
}
