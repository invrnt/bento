import { RotateCcw, ScanText, Sparkles } from "lucide-react";
import type { ApiClient } from "../../api/client";
import { apiClient } from "../../api/client";
import type { SettingDefinition } from "../../api/settings";
import type { BadgeTone } from "../../components/Badge";
import { Badge } from "../../components/Badge";
import { Button } from "../../components/Button";
import { Callout } from "../../components/Callout";
import { ErrorState, LoadingState } from "../../components/States";
import type { MessageKey } from "../../i18n/dictionary";
import { t } from "../../i18n/dictionary";
import { formatBytes, formatMessage } from "../../lib/format";
import { SettingsCard, ToggleRow } from "./SettingsCard";
import { SemanticSearchPanel } from "./smart-search/SemanticSearchPanel";
import { ocrOnValue, useOcrAddon } from "./smart-search/useOcrAddon";
import type { SettingsController } from "./useSettingsController";

const ocrBadges: Record<string, { label: MessageKey; tone: BadgeTone }> = {
  disabled: { label: "smartSearch.state.off", tone: "neutral" },
  error: { label: "smartSearch.badge.error", tone: "danger" },
  failed: { label: "smartSearch.badge.error", tone: "danger" },
  pending: { label: "smartSearch.badge.working", tone: "warning" },
  ready: { label: "smartSearch.state.ready", tone: "success" },
};

export type SmartSearchSectionProps = {
  client?: ApiClient;
  controller: SettingsController;
  /** Status poll while nothing runs; `null` reads it once. */
  idlePollIntervalMs?: number | null;
  /** Status poll while the model downloads, is checked, starts or indexes. */
  pollIntervalMs?: number;
};

type SchemaField = SettingDefinition & { hidden?: boolean };

/**
 * Ajustes › Búsqueda inteligente. OCR (`ocr_provider`) and peer device indexing
 * (`index_peer_assets`) stay plain switches saved with the settings bar; search by meaning is
 * managed by `/api/smart-search` and never writes `embeddings_provider` from here.
 */
export function SmartSearchSection({
  client = apiClient,
  controller,
  idlePollIntervalMs,
  pollIntervalMs,
}: SmartSearchSectionProps) {
  if (controller.isLoading && !controller.schema) return <LoadingState />;
  if (controller.error && !controller.schema)
    return <ErrorState body={t("settings.settingsError.body")} onRetry={() => void controller.refresh()} />;

  const ocrField = controller.schema?.fields.find((field) => field.key === "ocr_provider");
  const peerField: SchemaField | undefined = controller.schema?.fields.find(
    (field) => field.key === "index_peer_assets",
  );
  const storageBackend = controller.values?.values.storage_backend?.value ?? controller.publicSettings?.storage_backend;
  const isLocalOnly = storageBackend === "local";

  return (
    <div className="grid gap-4">
      <SettingsCard description={t("smartSearch.body")} icon={<Sparkles />} title={t("smartSearch.title")}>
        {ocrField ? (
          <OcrRow client={client} controller={controller} locked={ocrField.locked || !ocrField.editable} />
        ) : null}
        <SemanticSearchPanel client={client} idlePollIntervalMs={idlePollIntervalMs} pollIntervalMs={pollIntervalMs} />
        {peerField && !peerField.hidden && !isLocalOnly ? (
          <PeerIndexingRow controller={controller} locked={peerField.locked || !peerField.editable} />
        ) : null}
      </SettingsCard>
      <Callout icon={<ScanText />} tone="neutral">
        {t("smartSearch.footnote")}
      </Callout>
    </div>
  );
}

function OcrRow({
  client,
  controller,
  locked,
}: {
  client: ApiClient;
  controller: SettingsController;
  locked: boolean;
}) {
  const saved = controller.values?.values.ocr_provider?.value;
  const draft = controller.draft.ocr_provider;
  const enabled = typeof draft === "string" ? draft !== "disabled" : false;
  const onValue = ocrOnValue(saved);
  const state = controller.publicSettings?.ocr_state;
  const badge = state ? ocrBadges[state] : undefined;
  const { addon, busy: addonBusy, install } = useOcrAddon(client, () => controller.setValue("ocr_provider", onValue));

  function onToggle(checked: boolean) {
    if (checked && addon && !addon.installed) {
      void install();
      return;
    }
    controller.setValue("ocr_provider", checked ? onValue : "disabled");
  }

  const addonStatusText =
    addon?.state === "downloading"
      ? addon.bytes_total > 0
        ? formatMessage("smartSearch.ocr.downloading", {
            done: formatBytes(addon.bytes_done),
            total: formatBytes(addon.bytes_total),
          })
        : t("smartSearch.ocr.downloadingStart")
      : addon?.state === "verifying"
        ? t("smartSearch.ocr.verifying")
        : addon?.state === "error"
          ? t("smartSearch.ocr.installError")
          : addon && !addon.installed
            ? t("smartSearch.ocr.addonHint")
            : null;

  const trailingBadge = addonBusy ? (
    <Badge dot pulse tone="warning">
      {t("smartSearch.badge.working")}
    </Badge>
  ) : addon?.state === "error" ? (
    <Badge dot tone="danger">
      {t("smartSearch.badge.error")}
    </Badge>
  ) : badge && enabled === (saved !== "disabled") ? (
    <Badge dot tone={badge.tone}>
      {t(badge.label)}
    </Badge>
  ) : null;

  return (
    <ToggleRow
      checked={enabled || addonBusy}
      description={
        <>
          {t("smartSearch.ocr.body")}
          {addonStatusText ? <span className="mt-1 block text-xs text-ink-muted">{addonStatusText}</span> : null}
          {addon?.state === "error" ? (
            <span className="mt-2 block">
              <Button leadingIcon={<RotateCcw />} onClick={() => void install()} size="sm" variant="secondary">
                {t("smartSearch.ocr.retry")}
              </Button>
            </span>
          ) : null}
          {locked ? <span className="mt-1 block text-xs">{t("smartSearch.locked")}</span> : null}
        </>
      }
      disabled={locked || addonBusy}
      label={t("smartSearch.ocr.label")}
      onChange={onToggle}
      trailing={trailingBadge}
    />
  );
}

function PeerIndexingRow({ controller, locked }: { controller: SettingsController; locked: boolean }) {
  return (
    <ToggleRow
      checked={Boolean(controller.draft.index_peer_assets)}
      description={
        <>
          {t("smartSearch.peerIndexing.body")}
          {locked ? <span className="mt-1 block text-xs">{t("smartSearch.locked")}</span> : null}
        </>
      }
      disabled={locked}
      label={t("smartSearch.peerIndexing.label")}
      onChange={(checked) => {
        if (locked) return;
        controller.setValue("index_peer_assets", checked);
      }}
    />
  );
}
