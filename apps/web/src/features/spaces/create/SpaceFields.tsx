import { useId } from "react";
import type { SpaceColor } from "../../../api/spaces";
import { spaceColors } from "../../../api/spaces";
import { Input } from "../../../components/Input";
import type { MessageKey } from "../../../i18n/dictionary";
import { t } from "../../../i18n/dictionary";
import { cx } from "../../../lib/cx";
import { SpaceTile } from "../SpaceTile";

/** `SPACE_NAME_MAX_CHARS` of the engine. */
const nameMaxLength = 40;

const colorKeys: Record<SpaceColor, MessageKey> = {
  amber: "createSpace.color.amber",
  green: "createSpace.color.green",
  indigo: "createSpace.color.indigo",
  shu: "createSpace.color.shu",
};

/** The name and the color of a space, to create it or to change them. */
export function SpaceFields({
  color,
  disabled = false,
  error,
  name,
  onColor,
  onName,
}: {
  color: SpaceColor;
  disabled?: boolean;
  error?: string;
  name: string;
  onColor: (color: SpaceColor) => void;
  onName: (name: string) => void;
}) {
  const group = useId();
  return (
    <div className="grid gap-4">
      <Input
        autoComplete="off"
        data-autofocus
        disabled={disabled}
        error={error}
        label={t("createSpace.name")}
        maxLength={nameMaxLength}
        onChange={(event) => onName(event.target.value)}
        value={name}
      />
      <fieldset className="grid gap-1.5" disabled={disabled}>
        <legend className="mb-1.5 text-sm font-medium text-ink">{t("createSpace.color")}</legend>
        <div className="flex flex-wrap gap-2">
          {spaceColors.map((option) => (
            <label
              className={cx(
                "focus-ring-within flex cursor-pointer items-center gap-2 rounded-md border py-1.5 pl-1.5 pr-3 text-sm text-ink transition-colors duration-150",
                option === color ? "border-accent bg-accent-soft font-medium" : "border-line bg-raised hover:bg-subtle",
                disabled && "cursor-default opacity-60",
              )}
              key={option}
            >
              <input
                checked={option === color}
                className="sr-only"
                name={group}
                onChange={() => onColor(option)}
                type="radio"
                value={option}
              />
              <SpaceTile color={option} name={name} />
              {t(colorKeys[option])}
            </label>
          ))}
        </div>
      </fieldset>
    </div>
  );
}
