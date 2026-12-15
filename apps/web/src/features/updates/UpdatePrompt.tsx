import { Rocket } from "lucide-react";
import { createPortal } from "react-dom";

import type { UpdateState } from "../../api/settingsDesktop";
import { desktopBridge } from "../../api/settingsDesktop";
import { Button } from "../../components/Button";
import { Callout } from "../../components/Callout";
import { Dialog } from "../../components/Dialog";
import { ProgressBar } from "../../components/ProgressBar";
import { Spinner } from "../../components/Spinner";
import { t } from "../../i18n/dictionary";
import { formatBytes, formatMessage, formatPercent } from "../../lib/format";
import { managerLabelKey, toastReady } from "./updatePromptRules";
import { useUpdatePrompt } from "./useUpdatePrompt";

/** The desktop update prompt; renders nothing outside Bento Desktop. Mounted once by `AppShell`. */
export function UpdatePrompt({ currentVersion = "" }: { currentVersion?: string }) {
  if (!desktopBridge()?.updates) return null;
  return <DesktopUpdatePrompt currentVersion={currentVersion} />;
}

function DesktopUpdatePrompt({ currentVersion }: { currentVersion: string }) {
  const prompt = useUpdatePrompt(currentVersion);
  const { state } = prompt;
  const version = state.availableVersion ?? "";
  const manual = state.installMode === "manual";
  const busy = state.status === "downloading" || state.status === "installing";
  const working = prompt.installRequested && (busy || state.status === "available" || state.status === "downloaded");

  return (
    <>
      <Dialog
        actions={
          working ? (
            state.status === "downloading" ? (
              <Button onClick={prompt.later} variant="ghost">
                {t("updatePrompt.background")}
              </Button>
            ) : null
          ) : (
            <>
              <Button onClick={prompt.later} variant="ghost">
                {t("updatePrompt.later")}
              </Button>
              <Button leadingIcon={<Rocket />} onClick={prompt.install} variant="primary">
                {state.status === "error"
                  ? t("updatePrompt.retry")
                  : manual
                    ? t("updatePrompt.installManual")
                    : t("updatePrompt.install")}
              </Button>
            </>
          )
        }
        icon={<Rocket />}
        onOpenChange={(open) => {
          if (!open && state.status !== "installing") prompt.later();
        }}
        open={prompt.surface === "modal"}
        title={formatMessage("updatePrompt.title", { version })}
      >
        <p>
          {manual
            ? formatMessage("updatePrompt.bodyManual", { manager: t(managerLabelKey(state)) })
            : t("updatePrompt.body")}
        </p>
        <p className="mt-1 text-sm text-ink-muted">
          {formatMessage("updatePrompt.current", { version: state.currentVersion })}
        </p>
        <div aria-atomic="true" aria-live="polite" className="mt-4 grid gap-3 empty:hidden">
          {working ? <Progress state={state} /> : null}
          {state.status === "error" ? <Failure state={state} /> : null}
          {working && state.installKind === "deb" ? (
            <p className="text-sm text-ink-muted">{t("updatePrompt.passwordHint")}</p>
          ) : null}
        </div>
        {state.releaseNotes ? (
          <details className="mt-4">
            <summary className="focus-ring w-fit rounded-xs font-medium text-accent-ink hover:underline">
              {t("settings.update.releaseNotes")}
            </summary>
            <p className="mt-2 max-h-48 overflow-y-auto whitespace-pre-wrap text-sm">{state.releaseNotes}</p>
          </details>
        ) : null}
      </Dialog>
      {prompt.surface === "toast" && toastReady(state) ? (
        <UpdateToast onInstall={prompt.install} state={state} />
      ) : null}
    </>
  );
}

function Progress({ state }: { state: UpdateState }) {
  if (state.status === "installing" || state.status === "downloaded") {
    return (
      <p className="flex items-center gap-2 text-sm font-medium text-ink">
        <Spinner className="text-accent-ink" />
        {t("updatePrompt.installing")}
      </p>
    );
  }
  const progress = state.progress;
  const percent = Math.min(100, Math.max(0, progress?.percent ?? 0));
  return (
    <div className="grid gap-1.5">
      <p className="text-sm font-medium text-ink">
        {formatMessage("updatePrompt.downloading", { version: state.availableVersion ?? "" })}
      </p>
      <ProgressBar label={t("settings.update.progressLabel")} value={percent} />
      <div className="flex items-center justify-between gap-3 text-xs font-medium tabular-nums text-ink-muted">
        <span>
          {formatBytes(progress?.transferredBytes ?? 0)} {t("settings.update.of")}{" "}
          {formatBytes(progress?.totalBytes ?? 0)}
        </span>
        <span>{formatPercent(percent)}</span>
      </div>
    </div>
  );
}

function Failure({ state }: { state: UpdateState }) {
  const cancelled = state.error?.code === "updates_install_cancelled";
  return (
    <Callout tone={cancelled ? "neutral" : "danger"}>
      <span>{cancelled ? t("updatePrompt.cancelled") : t("updatePrompt.failed")}</span>
      {state.error?.code && !cancelled ? (
        <span className="mt-1 block font-mono text-xs">{`${t("settings.update.errorCode")} ${state.error.code}`}</span>
      ) : null}
    </Callout>
  );
}

/** Stays until the person installs: no close button, no timeout, outside the shared toast queue. */
function UpdateToast({ onInstall, state }: { onInstall: () => void; state: UpdateState }) {
  const version = state.availableVersion ?? "";
  const manual = state.installMode === "manual";
  const installing = state.status === "installing";
  const failed = state.status === "error";
  const message = failed
    ? state.error?.code === "updates_install_cancelled"
      ? t("updatePrompt.cancelled")
      : t("updatePrompt.failed")
    : installing
      ? t("updatePrompt.installing")
      : formatMessage(manual ? "updatePrompt.toastManual" : "updatePrompt.toastReady", { version });
  return createPortal(
    <section
      aria-label={t("updatePrompt.toastRegion")}
      className="pointer-events-none fixed bottom-0 right-0 z-[60] flex w-full justify-end p-3 sm:w-auto sm:p-5"
    >
      <div
        className="pointer-events-auto flex w-full max-w-md animate-slide-up items-center gap-3 rounded-lg border border-line bg-raised py-1.5 pl-3.5 pr-1.5 text-ink shadow-lg sm:w-auto sm:min-w-80"
        role={failed ? "alert" : "status"}
      >
        <span aria-hidden="true" className="flex shrink-0 text-accent-ink [&_svg]:size-[1.125rem]">
          {installing ? <Spinner /> : <Rocket />}
        </span>
        <p className="min-w-0 flex-1 py-1.5 text-base">{message}</p>
        {installing ? null : (
          <Button onClick={onInstall} size="sm" variant="primary">
            {failed
              ? t("updatePrompt.retry")
              : manual
                ? t("updatePrompt.installManual")
                : t("updatePrompt.toastInstall")}
          </Button>
        )}
      </div>
    </section>,
    document.body,
  );
}
