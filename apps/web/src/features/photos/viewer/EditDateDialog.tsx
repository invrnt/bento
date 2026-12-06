import { CalendarClock } from "lucide-react";
import type { FormEvent } from "react";
import { useEffect, useId, useState } from "react";
import type { Asset, PhotosApi } from "../../../api/photos";
import { photosApi } from "../../../api/photos";
import { Button } from "../../../components/Button";
import { Dialog } from "../../../components/Dialog";
import { Input } from "../../../components/Input";
import { SegmentedControl } from "../../../components/SegmentedControl";
import { Select } from "../../../components/Select";
import { t } from "../../../i18n/dictionary";
import { formatMessage, formatNumber, formatPlural } from "../../../lib/format";
import type { ShiftDirection, TimeUnit } from "./formatCaptureDate";
import {
  composeTakenLocal,
  formatUtcOffset,
  shiftDeltaMinutes,
  toDateTimeInputs,
  utcOffsetOptions,
} from "./formatCaptureDate";

const offsetOptions = utcOffsetOptions().map((offset) => ({
  label: formatUtcOffset(offset) ?? "GMT",
  value: String(offset),
}));

type FieldsState = { date: string; offsetMin: number; time: string };

function DateTimeZoneFields({
  disabled,
  onChange,
  value,
}: {
  disabled?: boolean;
  onChange: (next: FieldsState) => void;
  value: FieldsState;
}) {
  return (
    <div className="grid gap-3 sm:grid-cols-[1fr_auto_auto]">
      <Input
        data-autofocus
        disabled={disabled}
        label={t("viewer.editDate.date")}
        onChange={(event) => onChange({ ...value, date: event.target.value })}
        required
        type="date"
        value={value.date}
      />
      <Input
        disabled={disabled}
        label={t("viewer.editDate.time")}
        onChange={(event) => onChange({ ...value, time: event.target.value })}
        required
        type="time"
        value={value.time}
      />
      <Select
        disabled={disabled}
        label={t("viewer.editDate.zone")}
        onChange={(event) => onChange({ ...value, offsetMin: Number(event.target.value) })}
        options={offsetOptions}
        value={String(value.offsetMin)}
      />
    </div>
  );
}

export type EditDateDialogProps = {
  api?: Pick<PhotosApi, "editDate">;
  asset: Asset;
  onOpenChange: (open: boolean) => void;
  /** Called with the updated asset after `PATCH /photos/{id}/date`. */
  onSaved: (asset: Asset) => void;
  open: boolean;
};

/** "Editar fecha y hora" for one photo: date, time and UTC offset. Never touches the original file. */
export function EditDateDialog({ api = photosApi, asset, onOpenChange, onSaved, open }: EditDateDialogProps) {
  const formId = useId();
  const [fields, setFields] = useState<FieldsState>(() => toDateTimeInputs(asset));
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    if (open) {
      setFields(toDateTimeInputs(asset));
      setError(null);
    }
  }, [asset, open]);

  async function submit(event: FormEvent) {
    event.preventDefault();
    const takenLocal = composeTakenLocal(fields.date, fields.time);
    if (!takenLocal) {
      setError(t("viewer.editDate.invalid"));
      return;
    }

    setSaving(true);
    setError(null);
    try {
      const updated = await api.editDate(asset.id, { offset_min: fields.offsetMin, taken_local: takenLocal });
      onSaved(updated);
      onOpenChange(false);
    } catch {
      setError(t("viewer.editDate.error"));
    } finally {
      setSaving(false);
    }
  }

  return (
    <Dialog
      actions={
        <>
          <Button onClick={() => onOpenChange(false)} variant="ghost">
            {t("viewer.editDate.cancel")}
          </Button>
          <Button form={formId} loading={saving} type="submit">
            {t("viewer.editDate.save")}
          </Button>
        </>
      }
      description={t("viewer.editDate.hint")}
      icon={<CalendarClock />}
      onOpenChange={onOpenChange}
      open={open}
      title={t("viewer.editDate.title")}
    >
      <form className="grid gap-3" id={formId} noValidate onSubmit={(event) => void submit(event)}>
        <DateTimeZoneFields disabled={saving} onChange={setFields} value={fields} />
        {error ? (
          <p className="text-sm text-danger-ink" role="alert">
            {error}
          </p>
        ) : null}
      </form>
    </Dialog>
  );
}

type BulkMode = "shift" | "set";

export type BulkEditDateDialogProps = {
  api?: Pick<PhotosApi, "bulkAction">;
  /** Explicit ids when there is no server selection. */
  assetIds?: string[];
  /** Number of selected items, used in the copy ("Mover 12 fotos 3 h antes"). */
  count: number;
  /** Called with the number of assets changed. */
  onDone?: (changed: number) => void;
  onOpenChange: (open: boolean) => void;
  open: boolean;
  /** `POST /photos/selection` token; takes precedence over `assetIds`. */
  selectionId?: string | null;
};

/** Human delta for the shift summary: "3 h antes", "2 días después". */
export function formatShiftDelta(amount: number, unit: TimeUnit, direction: ShiftDirection): string {
  const count = Math.abs(amount);
  if (unit === "hours") {
    return formatMessage(
      direction === "earlier" ? "viewer.editDate.deltaHoursEarlier" : "viewer.editDate.deltaHoursLater",
      {
        count: formatNumber(count),
      },
    );
  }
  return formatPlural(
    count,
    direction === "earlier"
      ? { one: "viewer.editDate.deltaDaysEarlierOne", other: "viewer.editDate.deltaDaysEarlierOther" }
      : { one: "viewer.editDate.deltaDaysLaterOne", other: "viewer.editDate.deltaDaysLaterOther" },
  );
}

/**
 * Multi-select "Editar fecha y hora": shift every item by ± hours/days (keeps their spacing) or
 * put them all on the same date. Uses `POST /photos/bulk` with `shift_date` / `set_date`.
 */
export function BulkEditDateDialog({
  api = photosApi,
  assetIds,
  count,
  onDone,
  onOpenChange,
  open,
  selectionId,
}: BulkEditDateDialogProps) {
  const formId = useId();
  const [mode, setMode] = useState<BulkMode>("shift");
  const [amount, setAmount] = useState("1");
  const [unit, setUnit] = useState<TimeUnit>("hours");
  const [direction, setDirection] = useState<ShiftDirection>("earlier");
  const [fields, setFields] = useState<FieldsState>(() => toDateTimeInputs({}));
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    if (open) {
      setError(null);
    }
  }, [open]);

  const parsedAmount = Number(amount);
  const amountValid = Number.isInteger(parsedAmount) && parsedAmount > 0;
  const shiftSummary = formatMessage("viewer.editDate.shift", {
    count: formatNumber(count),
    delta: formatShiftDelta(amountValid ? parsedAmount : 0, unit, direction),
  });

  async function submit(event: FormEvent) {
    event.preventDefault();
    const target = selectionId ? { selection_id: selectionId } : { asset_ids: assetIds ?? [] };

    let request: Parameters<PhotosApi["bulkAction"]>[0];
    if (mode === "shift") {
      if (!amountValid) {
        setError(t("viewer.editDate.invalid"));
        return;
      }
      request = { ...target, action: "shift_date", delta_minutes: shiftDeltaMinutes(parsedAmount, unit, direction) };
    } else {
      const takenLocal = composeTakenLocal(fields.date, fields.time);
      if (!takenLocal) {
        setError(t("viewer.editDate.invalid"));
        return;
      }
      request = { ...target, action: "set_date", offset_min: fields.offsetMin, taken_local: takenLocal };
    }

    setSaving(true);
    setError(null);
    try {
      const response = await api.bulkAction(request);
      onDone?.(response.count);
      onOpenChange(false);
    } catch {
      setError(t("viewer.editDate.error"));
    } finally {
      setSaving(false);
    }
  }

  return (
    <Dialog
      actions={
        <>
          <Button onClick={() => onOpenChange(false)} variant="ghost">
            {t("viewer.editDate.cancel")}
          </Button>
          <Button disabled={count === 0} form={formId} loading={saving} type="submit">
            {mode === "shift" ? shiftSummary : t("viewer.editDate.apply")}
          </Button>
        </>
      }
      description={t("viewer.editDate.hint")}
      icon={<CalendarClock />}
      onOpenChange={onOpenChange}
      open={open}
      title={t("viewer.editDate.title")}
    >
      <form className="grid gap-4" id={formId} noValidate onSubmit={(event) => void submit(event)}>
        <SegmentedControl<BulkMode>
          ariaLabel={t("viewer.editDate.mode")}
          onChange={setMode}
          options={[
            { label: t("viewer.editDate.modeShift"), value: "shift" },
            { label: t("viewer.editDate.modeSet"), value: "set" },
          ]}
          stretch
          value={mode}
        />
        {mode === "shift" ? (
          <div className="grid gap-3 sm:grid-cols-3">
            <Input
              data-autofocus
              disabled={saving}
              inputMode="numeric"
              label={t("viewer.editDate.amount")}
              min={1}
              onChange={(event) => setAmount(event.target.value)}
              step={1}
              type="number"
              value={amount}
            />
            <Select
              disabled={saving}
              label={t("viewer.editDate.unit")}
              onChange={(event) => setUnit(event.target.value as TimeUnit)}
              options={[
                { label: t("viewer.editDate.unitHours"), value: "hours" },
                { label: t("viewer.editDate.unitDays"), value: "days" },
              ]}
              value={unit}
            />
            <Select
              disabled={saving}
              label={t("viewer.editDate.direction")}
              onChange={(event) => setDirection(event.target.value as ShiftDirection)}
              options={[
                { label: t("viewer.editDate.earlier"), value: "earlier" },
                { label: t("viewer.editDate.later"), value: "later" },
              ]}
              value={direction}
            />
            <p aria-live="polite" className="text-sm text-ink-muted sm:col-span-3">
              {shiftSummary}
            </p>
          </div>
        ) : (
          <DateTimeZoneFields disabled={saving} onChange={setFields} value={fields} />
        )}
        {error ? (
          <p className="text-sm text-danger-ink" role="alert">
            {error}
          </p>
        ) : null}
      </form>
    </Dialog>
  );
}
