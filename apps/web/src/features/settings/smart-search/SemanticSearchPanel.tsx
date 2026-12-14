import {
  ChevronDown,
  Download,
  FastForward,
  Image as ImageIcon,
  Pause,
  Play,
  RefreshCw,
  RotateCcw,
  Trash2,
  X,
} from "lucide-react";
import type { RefObject } from "react";
import { useEffect, useId, useRef, useState } from "react";
import type { ApiClient } from "../../../api/client";
import { apiClient } from "../../../api/client";
import { Badge } from "../../../components/Badge";
import { Button } from "../../../components/Button";
import { Callout } from "../../../components/Callout";
import { Checkbox, CheckboxBox } from "../../../components/Checkbox";
import { Dialog } from "../../../components/Dialog";
import { t } from "../../../i18n/dictionary";
import { cx } from "../../../lib/cx";
import { formatBytes, formatMessage } from "../../../lib/format";
import { ActivationSheet } from "./ActivationSheet";
import {
  actionErrorMessage,
  cancellableStates,
  describeSmartSearch,
  describeUpdate,
  removableStates,
  useThrottledAnnouncement,
} from "./model";
import { SmartSearchProgress, SmartSearchUpdateProgress } from "./SmartSearchProgress";
import { formatPace, useTransferPace } from "./transferPace";
import { useSmartSearchMutations, useSmartSearchStatus } from "./useSmartSearch";

export type SemanticSearchPanelProps = {
  client?: ApiClient;
  idlePollIntervalMs?: number | null;
  pollIntervalMs?: number;
};

/**
 * "Buscar por significado" as a managed capability: one switch that opens the confirmation sheet,
 * then every state of the download, check, start and indexing with its actions.
 */
export function SemanticSearchPanel({
  client = apiClient,
  idlePollIntervalMs,
  pollIntervalMs,
}: SemanticSearchPanelProps) {
  const live = useSmartSearchStatus(client, { idlePollIntervalMs, pollIntervalMs });
  const actions = useSmartSearchMutations(client, live);
  const announcement = useThrottledAnnouncement(live.status);
  const [sheetOpen, setSheetOpen] = useState(false);
  const [removeOpen, setRemoveOpen] = useState(false);
  const [switchOpen, setSwitchOpen] = useState(false);
  const [imagesActivateOpen, setImagesActivateOpen] = useState(false);
  const [imagesRemoveOpen, setImagesRemoveOpen] = useState(false);
  const [manageOpen, setManageOpen] = useState(false);
  const [removeAcknowledged, setRemoveAcknowledged] = useState(false);
  const [imagesRemoveAcknowledged, setImagesRemoveAcknowledged] = useState(false);
  const [focusAfter, setFocusAfter] = useState<RefObject<HTMLElement | null> | null>(null);
  const switchRef = useRef<HTMLInputElement | null>(null);
  const imagesSwitchRef = useRef<HTMLInputElement | null>(null);
  const primaryRef = useRef<HTMLButtonElement | null>(null);
  const cancelRef = useRef<HTMLButtonElement | null>(null);
  const removeRef = useRef<HTMLButtonElement | null>(null);
  const switchNowRef = useRef<HTMLButtonElement | null>(null);
  const descriptionId = useId();
  const manageId = useId();
  const imagesDescriptionId = useId();

  const status = live.status;
  const state = status?.state ?? "off";
  const locked = Boolean(status?.locked);
  const busy = actions.pending !== null;
  const view = status ? describeSmartSearch(status) : null;
  const modelSize = formatBytes(status?.model?.size_bytes);
  const updating = status ? describeUpdate(status) !== null : false;
  const canSwitchNow = Boolean(status?.can_use_now) && !locked;
  const images = status?.images ?? null;
  const imagesAvailable = Boolean(images) && (state === "starting" || state === "indexing" || state === "ready");
  const imagesState = images?.state ?? "off";
  const imagesSize = formatBytes(images?.size_bytes);
  const imagesStarted = imagesState === "downloading" && (images?.bytes_done ?? 0) > 0;
  const imagesPace = formatPace(
    useTransferPace(images, images?.bytes_done ?? 0, images?.bytes_total ?? 0, imagesStarted),
  );
  const imagesFree = status?.free_bytes;
  const imagesShortOnSpace =
    images != null && typeof imagesFree === "number" && imagesFree < Math.ceil(images.size_bytes * 1.1);

  // An action can remove its own button (cancel → off, remove → off). Once the answer is on screen,
  // keep keyboard focus on the trigger when it survived, or move it to the switch.
  // biome-ignore lint/correctness/useExhaustiveDependencies: status is a deliberate re-run trigger; the effect does not read it
  useEffect(() => {
    if (!focusAfter || actions.pending) return;
    setFocusAfter(null);
    const active = typeof document === "undefined" ? null : document.activeElement;
    if (active && active !== document.body && active.isConnected) return;
    (focusAfter.current ?? switchRef.current)?.focus();
  }, [actions.pending, focusAfter, status]);

  // Every confirmation starts unticked, so an earlier tick never carries over.
  useEffect(() => {
    if (removeOpen) setRemoveAcknowledged(false);
  }, [removeOpen]);
  useEffect(() => {
    if (imagesRemoveOpen) setImagesRemoveAcknowledged(false);
  }, [imagesRemoveOpen]);

  function run(action: () => Promise<unknown>, trigger: RefObject<HTMLElement | null>) {
    if (busy) return;
    setFocusAfter(trigger);
    void action();
  }

  function onSwitch(checked: boolean) {
    if (locked || busy || !status) return;
    if (checked && state === "off") {
      actions.clearError();
      setSheetOpen(true);
      return;
    }
    if (checked) return;
    if (removableStates.has(state)) setRemoveOpen(true);
    else if (cancellableStates.has(state)) run(actions.cancel, switchRef);
  }

  async function confirmActivation() {
    const next = await actions.activate();
    if (next) setSheetOpen(false);
  }

  function confirmSwitchNow() {
    setSwitchOpen(false);
    run(actions.switchNow, switchNowRef);
  }

  function confirmRemove() {
    if (!removeAcknowledged) return;
    setRemoveOpen(false);
    run(actions.remove, removeRef);
  }

  function onImagesSwitch(checked: boolean) {
    if (locked || busy || !images) return;
    if (checked && (imagesState === "off" || imagesState === "error")) {
      actions.clearError();
      setImagesActivateOpen(true);
      return;
    }
    if (checked) return;
    if (imagesState === "ready") setImagesRemoveOpen(true);
    else run(actions.removeImages, imagesSwitchRef);
  }

  async function confirmActivateImages() {
    const next = await actions.activateImages();
    if (next) setImagesActivateOpen(false);
  }

  function confirmRemoveImages() {
    if (!imagesRemoveAcknowledged) return;
    setImagesRemoveOpen(false);
    run(actions.removeImages, imagesSwitchRef);
  }

  const primary =
    state === "downloading"
      ? { icon: <Pause />, label: t("smartSearch.action.pause"), onClick: () => run(actions.pause, primaryRef) }
      : state === "paused"
        ? { icon: <Play />, label: t("smartSearch.action.resume"), onClick: () => run(actions.resume, primaryRef) }
        : state === "error"
          ? { icon: <RotateCcw />, label: t("smartSearch.action.retry"), onClick: () => run(actions.retry, primaryRef) }
          : null;
  const showActions =
    Boolean(status) &&
    !locked &&
    (primary !== null || cancellableStates.has(state) || (state === "downloading" && Boolean(status?.waiting_network)));
  // Removing the model is tucked behind a closed disclosure and a confirmation with an explicit
  // acknowledgement, so it takes intent to reach and is very hard to do by accident.
  const showManage = Boolean(status) && !locked && removableStates.has(state);
  const actionError = actions.error && actions.error.action !== "activate" ? actions.error.error : null;

  return (
    <div className="grid gap-3 px-5 py-4" data-testid="semantic-search">
      {/* biome-ignore lint/a11y/noLabelWithoutControl: the label wraps CheckboxBox, which renders the native input */}
      <label className={cx("flex items-start gap-4", locked || !status ? "cursor-not-allowed" : "cursor-pointer")}>
        <span className="grid min-w-0 flex-1 gap-0.5">
          <span className="flex flex-wrap items-center gap-2 text-base font-medium text-ink">
            {t("smartSearch.semantic.label")}
            {view ? (
              <Badge dot pulse={view.badge.pulse} tone={view.badge.tone}>
                {view.badge.label}
              </Badge>
            ) : null}
          </span>
          <span className="text-sm text-ink-muted" id={descriptionId}>
            {t("smartSearch.semantic.body")}
            {locked ? <span className="mt-1 block text-xs">{t("smartSearch.locked")}</span> : null}
          </span>
        </span>
        <CheckboxBox
          aria-busy={busy || undefined}
          aria-describedby={descriptionId}
          aria-label={t("smartSearch.semantic.label")}
          boxClassName="mt-1"
          checked={state !== "off"}
          disabled={locked || !status}
          onChange={(event) => onSwitch(event.target.checked)}
          ref={switchRef}
        />
      </label>

      {status && state !== "off" && state !== "ready" ? <SmartSearchProgress status={status} /> : null}
      {status?.state === "ready" && status.model ? (
        <p className="text-sm text-ink-muted">
          {formatMessage("smartSearch.ready.detail", { modelName: status.model.display_name, size: modelSize })}
        </p>
      ) : null}

      {status && removableStates.has(state) ? <SmartSearchUpdateProgress status={status} /> : null}

      {status?.state === "ready" && status.update_available && !updating && !locked ? (
        <Callout
          action={
            <Button
              aria-busy={actions.pending === "update" || undefined}
              leadingIcon={<RefreshCw />}
              onClick={() => run(actions.update, switchRef)}
              size="sm"
            >
              {t("smartSearch.action.update")}
            </Button>
          }
          tone="info"
        >
          {formatMessage("smartSearch.update.available", { size: formatBytes(status.update_available.size_bytes) })}
        </Callout>
      ) : null}

      {canSwitchNow ? (
        <Callout
          action={
            <Button
              aria-busy={actions.pending === "switchNow" || undefined}
              leadingIcon={<FastForward />}
              onClick={() => !busy && setSwitchOpen(true)}
              ref={switchNowRef}
              size="sm"
            >
              {t("smartSearch.action.useNow")}
            </Button>
          }
          tone="info"
        >
          {t("smartSearch.useNow.hint")}
        </Callout>
      ) : null}

      {showActions ? (
        <div className="flex flex-wrap gap-2">
          {primary ? (
            // One element for pause, resume and retry so focus stays put when the state flips.
            <Button
              aria-busy={busy || undefined}
              leadingIcon={primary.icon}
              onClick={primary.onClick}
              ref={primaryRef}
              size="sm"
            >
              {primary.label}
            </Button>
          ) : null}
          {state === "downloading" && status?.waiting_network ? (
            <Button
              aria-busy={actions.pending === "retry" || undefined}
              leadingIcon={<RotateCcw />}
              onClick={() => run(actions.retry, primaryRef)}
              size="sm"
              variant="ghost"
            >
              {t("smartSearch.action.retryNow")}
            </Button>
          ) : null}
          {cancellableStates.has(state) ? (
            <Button
              aria-busy={actions.pending === "cancel" || undefined}
              leadingIcon={<X />}
              onClick={() => run(actions.cancel, cancelRef)}
              ref={cancelRef}
              size="sm"
              variant="ghost"
            >
              {t("smartSearch.action.cancel")}
            </Button>
          ) : null}
        </div>
      ) : null}

      {imagesAvailable && images ? (
        <div className="mt-1 grid gap-2.5 border-t border-line/70 pt-3" data-testid="semantic-search-images">
          {/* biome-ignore lint/a11y/noLabelWithoutControl: the label wraps CheckboxBox, which renders the native input */}
          <label className={cx("flex items-start gap-4", locked ? "cursor-not-allowed" : "cursor-pointer")}>
            <span className="grid min-w-0 flex-1 gap-0.5">
              <span className="flex flex-wrap items-center gap-2 text-sm font-medium text-ink">
                <ImageIcon aria-hidden="true" className="h-4 w-4 text-ink-muted" />
                {t("smartSearch.images.label")}
                {imagesState === "ready" ? (
                  <Badge dot tone="success">
                    {t("smartSearch.state.ready")}
                  </Badge>
                ) : imagesState === "downloading" || imagesState === "verifying" ? (
                  <Badge dot pulse tone="warning">
                    {t("smartSearch.badge.working")}
                  </Badge>
                ) : imagesState === "error" ? (
                  <Badge dot tone="danger">
                    {t("smartSearch.badge.error")}
                  </Badge>
                ) : null}
              </span>
              <span className="text-sm text-ink-muted" id={imagesDescriptionId}>
                {imagesState === "ready"
                  ? formatMessage("smartSearch.images.ready", { size: imagesSize })
                  : formatMessage("smartSearch.images.body", { size: imagesSize })}
              </span>
            </span>
            <CheckboxBox
              aria-busy={actions.pending === "activateImages" || actions.pending === "removeImages" || undefined}
              aria-describedby={imagesDescriptionId}
              aria-label={t("smartSearch.images.label")}
              boxClassName="mt-0.5"
              checked={imagesState !== "off"}
              disabled={locked || busy}
              onChange={(event) => onImagesSwitch(event.target.checked)}
              ref={imagesSwitchRef}
            />
          </label>

          {imagesState === "downloading" || imagesState === "verifying" ? (
            <div className="grid gap-1.5">
              <div className="flex items-center justify-between gap-2 text-xs text-ink-muted">
                <span>
                  {imagesState === "verifying"
                    ? t("smartSearch.state.verifying")
                    : imagesStarted
                      ? formatMessage("smartSearch.state.downloading", {
                          done: formatBytes(images.bytes_done),
                          total: formatBytes(images.bytes_total),
                        })
                      : t("smartSearch.state.downloadStarting")}
                </span>
                {imagesStarted && images.bytes_total > 0 ? (
                  <span>
                    {formatMessage("smartSearch.progress.percent", {
                      percent: Math.min(100, Math.round((images.bytes_done * 100) / images.bytes_total)),
                    })}
                  </span>
                ) : null}
              </div>
              <div
                aria-label={t("smartSearch.progress.download")}
                aria-valuemax={images.bytes_total > 0 ? images.bytes_total : undefined}
                aria-valuemin={0}
                aria-valuenow={imagesState === "verifying" ? images.bytes_total : images.bytes_done}
                className="h-1.5 w-full overflow-hidden rounded-full bg-surface-muted"
                role="progressbar"
              >
                <div
                  className="h-full rounded-full bg-accent transition-[width] duration-200"
                  style={{
                    width:
                      imagesState === "verifying"
                        ? "100%"
                        : images.bytes_total > 0
                          ? `${Math.min(100, Math.round((images.bytes_done * 100) / images.bytes_total))}%`
                          : "15%",
                  }}
                />
              </div>
              {imagesStarted && imagesPace ? (
                <p className="text-xs text-ink-muted tabular-nums" data-testid="smart-search-images-pace">
                  {imagesPace}
                </p>
              ) : null}
            </div>
          ) : null}

          {imagesState === "error" && !locked ? (
            <div className="flex flex-wrap items-center gap-2">
              <span className="text-xs text-danger">
                {images.error_code === "checksum"
                  ? t("smartSearch.state.error.checksum")
                  : images.error_code === "space"
                    ? t("smartSearch.state.error.space")
                    : t("smartSearch.state.error.download")}
              </span>
              <Button
                aria-busy={actions.pending === "activateImages" || undefined}
                leadingIcon={<RotateCcw />}
                onClick={() => run(actions.activateImages, imagesSwitchRef)}
                size="sm"
                variant="secondary"
              >
                {t("smartSearch.action.retry")}
              </Button>
            </div>
          ) : null}
        </div>
      ) : null}

      {showManage ? (
        <div className="mt-1 border-t border-line/70 pt-2" data-testid="semantic-search-manage">
          <button
            aria-controls={manageId}
            aria-expanded={manageOpen}
            className="focus-ring inline-flex items-center gap-1 rounded-xs text-xs font-medium text-ink-muted hover:text-ink"
            onClick={() => setManageOpen((open) => !open)}
            type="button"
          >
            <ChevronDown
              aria-hidden="true"
              className={cx("size-3.5 transition-transform duration-150", manageOpen ? "rotate-0" : "-rotate-90")}
            />
            {t("smartSearch.manage.toggle")}
          </button>
          {manageOpen ? (
            <div className="mt-2 grid justify-items-start gap-2" id={manageId}>
              <p className="text-xs text-ink-muted">{t("smartSearch.manage.body")}</p>
              <Button
                aria-busy={actions.pending === "remove" || undefined}
                leadingIcon={<Trash2 />}
                onClick={() => !busy && setRemoveOpen(true)}
                ref={removeRef}
                size="sm"
                variant="danger-ghost"
              >
                {formatMessage("smartSearch.action.remove", { size: modelSize })}
              </Button>
            </div>
          ) : null}
        </div>
      ) : null}

      {actionError ? (
        <Callout role="alert" tone="danger">
          {actionErrorMessage(actionError)}
        </Callout>
      ) : null}
      {!status && live.error ? (
        <Callout
          action={
            <Button leadingIcon={<RefreshCw />} onClick={() => void live.refresh()} size="sm">
              {t("common.retry")}
            </Button>
          }
          role="alert"
          tone="danger"
        >
          {t("smartSearch.error.status")}
        </Callout>
      ) : null}

      <p aria-atomic="true" aria-live="polite" className="sr-only" data-testid="smart-search-announcer" role="status">
        {announcement}
      </p>

      <ActivationSheet
        client={client}
        error={actions.error?.action === "activate" ? actions.error.error : null}
        onConfirm={() => void confirmActivation()}
        onOpenChange={(open) => {
          setSheetOpen(open);
          if (!open) actions.clearError();
        }}
        open={sheetOpen}
        pending={actions.pending === "activate"}
        status={status}
      />

      <Dialog
        actions={
          <>
            <Button data-autofocus onClick={() => setSwitchOpen(false)} variant="ghost">
              {t("smartSearch.useNow.keep")}
            </Button>
            <Button leadingIcon={<FastForward />} onClick={confirmSwitchNow} variant="primary">
              {t("smartSearch.useNow.confirm")}
            </Button>
          </>
        }
        icon={<FastForward />}
        onOpenChange={setSwitchOpen}
        open={switchOpen && canSwitchNow}
        title={t("smartSearch.useNow.title")}
      >
        <p>{t("smartSearch.useNow.body")}</p>
      </Dialog>

      <Dialog
        actions={
          <>
            <Button data-autofocus onClick={() => setRemoveOpen(false)} variant="ghost">
              {t("smartSearch.remove.keep")}
            </Button>
            <Button disabled={!removeAcknowledged} leadingIcon={<Trash2 />} onClick={confirmRemove} variant="danger">
              {t("smartSearch.remove.action")}
            </Button>
          </>
        }
        icon={<Trash2 />}
        onOpenChange={setRemoveOpen}
        open={removeOpen}
        title={formatMessage("smartSearch.action.remove", { size: modelSize })}
        tone="danger"
      >
        <div className="grid gap-3">
          <p>{t("smartSearch.remove.confirm")}</p>
          <Checkbox
            checked={removeAcknowledged}
            label={formatMessage("smartSearch.remove.acknowledge", { size: modelSize })}
            onChange={(event) => setRemoveAcknowledged(event.target.checked)}
          />
        </div>
      </Dialog>

      <Dialog
        actions={
          <>
            <Button data-autofocus onClick={() => setImagesActivateOpen(false)} variant="ghost">
              {t("smartSearch.activate.cancel")}
            </Button>
            <Button
              aria-busy={actions.pending === "activateImages" || undefined}
              disabled={imagesShortOnSpace || actions.pending === "activateImages"}
              leadingIcon={<Download />}
              onClick={() => void confirmActivateImages()}
              variant="primary"
            >
              {t("smartSearch.activate.confirm")}
            </Button>
          </>
        }
        icon={<ImageIcon />}
        onOpenChange={(open) => {
          setImagesActivateOpen(open);
          if (!open) actions.clearError();
        }}
        open={imagesActivateOpen && Boolean(images)}
        title={t("smartSearch.images.activate.title")}
      >
        {images ? (
          <div className="grid gap-3">
            <p>
              {formatMessage("smartSearch.images.activate.body", {
                host: images.download_host || status?.model?.download_host || "huggingface.co",
                size: imagesSize,
              })}
            </p>
            {imagesShortOnSpace && typeof imagesFree === "number" ? (
              <Callout role="alert" tone="danger">
                {formatMessage("smartSearch.activate.space", {
                  free: formatBytes(imagesFree),
                  size: imagesSize,
                })}
              </Callout>
            ) : null}
          </div>
        ) : null}
      </Dialog>

      <Dialog
        actions={
          <>
            <Button data-autofocus onClick={() => setImagesRemoveOpen(false)} variant="ghost">
              {t("smartSearch.remove.keep")}
            </Button>
            <Button
              disabled={!imagesRemoveAcknowledged}
              leadingIcon={<Trash2 />}
              onClick={confirmRemoveImages}
              variant="danger"
            >
              {t("smartSearch.remove.action")}
            </Button>
          </>
        }
        icon={<Trash2 />}
        onOpenChange={setImagesRemoveOpen}
        open={imagesRemoveOpen && Boolean(images)}
        title={formatMessage("smartSearch.images.remove.title", { size: imagesSize })}
        tone="danger"
      >
        <div className="grid gap-3">
          <p>{t("smartSearch.images.remove.confirm")}</p>
          <Checkbox
            checked={imagesRemoveAcknowledged}
            label={formatMessage("smartSearch.images.remove.acknowledge", { size: imagesSize })}
            onChange={(event) => setImagesRemoveAcknowledged(event.target.checked)}
          />
        </div>
      </Dialog>
    </div>
  );
}
