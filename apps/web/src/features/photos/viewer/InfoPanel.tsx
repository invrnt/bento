import {
  CalendarClock,
  Camera,
  ExternalLink,
  FileImage,
  History,
  MapPin,
  Pencil,
  Smartphone,
  UserRound,
  X,
} from "lucide-react";
import type { ReactNode } from "react";
import type { Asset } from "../../../api/photos";
import { IconButton } from "../../../components/IconButton";
import { t } from "../../../i18n/dictionary";
import { cx } from "../../../lib/cx";
import { formatBytes, formatMessage, formatNumber } from "../../../lib/format";
import { addedByText } from "../../spaces/addedBy";
import { estimatedSourceKey, formatCaptureDate, isEstimatedCapture } from "./formatCaptureDate";

export type InfoPanelProps = {
  asset: Asset;
  className?: string;
  id?: string;
  onClose: () => void;
  onEditDate?: () => void;
  /** The people in the photo (People reads them from the engine; the rest of the panel needs no request). */
  people?: ReactNode;
};

/** Side panel of the photo viewer (toggled with `i`). Only metadata already in the index, plus `people`. */
export function InfoPanel({ asset, className, id, onClose, onEditDate, people }: InfoPanelProps) {
  const captured = formatCaptureDate(asset);
  const estimated = isEstimatedCapture(asset);
  const addedBy = addedByText(asset.added_by, asset.created_at);
  const devices = sourceDevices(asset, addedBy !== null);
  const camera = cameraLine(asset);
  const exposure = exposureLine(asset);
  const coordinates = coordinatesOf(asset);
  const fileFacts = [dimensionsLine(asset), formatBytes(asset.size_bytes), durationLine(asset.duration_ms)]
    .filter(Boolean)
    .join(" · ");

  return (
    <aside
      aria-label={t("viewer.info.title")}
      className={cx("flex flex-col overflow-y-auto border-white/10 bg-media-raised text-white", className)}
      id={id}
    >
      <div className="flex items-center justify-between gap-2 px-5 pb-2 pt-4">
        <h3 className="text-md font-semibold">{t("viewer.info.title")}</h3>
        <IconButton icon={<X />} label={t("common.close")} onClick={onClose} variant="overlay" />
      </div>
      <dl className="grid gap-4 px-5 pb-6 pt-2 text-sm">
        {captured ? (
          <Row icon={<CalendarClock />} label={t("viewer.info.date")}>
            <span className="tabular-nums">{captured}</span>
            {estimated ? (
              <button
                className="focus-ring mt-1 block rounded-xs text-left text-white/60 underline-offset-2 hover:text-white hover:underline disabled:no-underline"
                disabled={!onEditDate}
                onClick={onEditDate}
                type="button"
              >
                {formatMessage("viewer.info.estimatedDate", { source: t(estimatedSourceKey(asset.taken_source)) })}
              </button>
            ) : onEditDate ? (
              <button
                className="focus-ring mt-1 inline-flex items-center gap-1 rounded-xs text-white/60 hover:text-white"
                onClick={onEditDate}
                type="button"
              >
                <Pencil aria-hidden="true" className="size-3" />
                {t("viewer.editDate.title")}
              </button>
            ) : null}
          </Row>
        ) : null}

        {people}

        <Row icon={<FileImage />} label={t("viewer.info.file")}>
          <span className="break-all">{asset.filename}</span>
          {fileFacts ? <span className="mt-0.5 block tabular-nums text-white/60">{fileFacts}</span> : null}
        </Row>

        {camera || exposure ? (
          <Row icon={<Camera />} label={t("viewer.info.camera")}>
            {camera ? <span>{camera}</span> : null}
            {exposure ? <span className="mt-0.5 block tabular-nums text-white/60">{exposure}</span> : null}
          </Row>
        ) : null}

        {coordinates ? (
          <Row icon={<MapPin />} label={t("viewer.info.location")}>
            <span className="tabular-nums">{`${coordinates.lat.toFixed(5)}, ${coordinates.lon.toFixed(5)}`}</span>
            <a
              className="focus-ring mt-1 inline-flex items-center gap-1 rounded-xs text-white/70 hover:text-white hover:underline"
              href={openStreetMapUrl(coordinates.lat, coordinates.lon)}
              rel="noopener noreferrer"
              target="_blank"
            >
              {t("viewer.info.openInMaps")}
              <ExternalLink aria-hidden="true" className="size-3" />
            </a>
          </Row>
        ) : null}

        {devices.length > 0 ? (
          <Row icon={<Smartphone />} label={t("viewer.info.source")}>
            {devices.map((device) => (
              <span className="block" key={device}>
                {formatMessage("viewer.info.addedFrom", { device })}
              </span>
            ))}
          </Row>
        ) : null}

        {addedBy ? (
          <Row icon={<UserRound />} label={t("spaces.addedBy.label")}>
            {addedBy}
          </Row>
        ) : null}

        {asset.previous_version_id ? (
          <Row icon={<History />} label={t("viewer.info.version")}>
            <span>{t("viewer.info.editedVersion")}</span>
          </Row>
        ) : null}
      </dl>
    </aside>
  );
}

function Row({ children, icon, label }: { children: ReactNode; icon: ReactNode; label: string }) {
  return (
    <div className="flex gap-3">
      <span aria-hidden="true" className="mt-0.5 text-white/50 [&_svg]:size-4">
        {icon}
      </span>
      <div className="min-w-0 flex-1">
        <dt className="sr-only">{label}</dt>
        <dd>{children}</dd>
      </div>
    </div>
  );
}

/** Someone else's device has no name here: who added it says enough. */
function sourceDevices(asset: Asset, authored: boolean): string[] {
  const names = (asset.sources ?? []).flatMap(
    (source) => source.device_name?.trim() || (authored ? [] : t("viewer.info.unknownDevice")),
  );
  return Array.from(new Set(names));
}

function cameraLine(asset: Asset): string | null {
  const make = asset.exif?.camera_make?.trim() ?? "";
  const model = asset.exif?.camera_model?.trim() ?? "";
  if (!make && !model) {
    return null;
  }
  // "Google" + "Pixel 8" -> "Google Pixel 8"; "Apple" + "Apple iPhone 15" -> "Apple iPhone 15".
  return model.toLowerCase().startsWith(make.toLowerCase()) ? model || make : `${make} ${model}`.trim();
}

function exposureLine(asset: Asset): string | null {
  const exif = asset.exif;
  if (!exif) {
    return null;
  }
  const parts = [
    exif.f_number ? `ƒ/${formatNumber(exif.f_number)}` : null,
    exif.exposure_display ?? null,
    exif.focal_length_mm ? `${formatNumber(Math.round(exif.focal_length_mm))} mm` : null,
    exif.iso ? `ISO ${exif.iso}` : null,
  ].filter(Boolean);
  return parts.length > 0 ? parts.join(" · ") : null;
}

function coordinatesOf(asset: Asset): { lat: number; lon: number } | null {
  const lat = asset.exif?.latitude;
  const lon = asset.exif?.longitude;
  if (typeof lat !== "number" || typeof lon !== "number" || !Number.isFinite(lat) || !Number.isFinite(lon)) {
    return null;
  }
  return { lat, lon };
}

/** Opened only when the person clicks "Abrir en Mapas"; nothing is sent before that (D5). */
function openStreetMapUrl(lat: number, lon: number): string {
  const latText = lat.toFixed(6);
  const lonText = lon.toFixed(6);
  return `https://www.openstreetmap.org/?mlat=${latText}&mlon=${lonText}#map=16/${latText}/${lonText}`;
}

function dimensionsLine(asset: Asset): string | null {
  if (!asset.width || !asset.height) {
    return null;
  }
  const quarterTurn = Math.abs(asset.rotation ?? 0) % 180 === 90;
  const [width, height] = quarterTurn ? [asset.height, asset.width] : [asset.width, asset.height];
  return `${formatNumber(width)} × ${formatNumber(height)}`;
}

function durationLine(durationMs: number | null | undefined): string | null {
  if (!durationMs || durationMs <= 0) {
    return null;
  }
  const totalSeconds = Math.round(durationMs / 1000);
  const hours = Math.floor(totalSeconds / 3600);
  const minutes = Math.floor((totalSeconds % 3600) / 60);
  const seconds = String(totalSeconds % 60).padStart(2, "0");
  return hours > 0 ? `${hours}:${String(minutes).padStart(2, "0")}:${seconds}` : `${minutes}:${seconds}`;
}
