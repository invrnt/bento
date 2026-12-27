import { BarChart3 } from "lucide-react";
import { useEffect, useState } from "react";

import type { TelemetryStatus } from "../../api/telemetry";
import { forgetTelemetry, getTelemetry, resetTelemetry, setTelemetryLevel } from "../../api/telemetry";
import { Button } from "../../components/Button";
import { Dialog } from "../../components/Dialog";
import { defaultLocale, t } from "../../i18n/dictionary";
import { tf } from "../onboarding/format";
import { SettingsCard, ToggleRow } from "./SettingsCard";

const DETAILS_URL: Record<string, string> = {
  en: "https://github.com/invrnt/bento/blob/main/docs/user/en/telemetry.md",
  es: "https://github.com/invrnt/bento/blob/main/docs/user/es/telemetria.md",
};

type Api = {
  forget: typeof forgetTelemetry;
  get: typeof getTelemetry;
  reset: typeof resetTelemetry;
  setLevel: typeof setTelemetryLevel;
};

const defaultApi: Api = {
  forget: () => forgetTelemetry(),
  get: () => getTelemetry(),
  reset: () => resetTelemetry(),
  setLevel: (level) => setTelemetryLevel(level),
};

type Notice = "forgetDone" | "resetDone" | "failed" | null;

const NOTICE_KEYS = {
  failed: "telemetry.failed",
  forgetDone: "telemetry.forgetDone",
  resetDone: "telemetry.resetDone",
} as const;

/** Ajustes › General › Estadísticas de uso: the switch, what was sent, a new pseudonym and deletion. */
export function TelemetryCard({ api = defaultApi }: { api?: Api }) {
  const [status, setStatus] = useState<TelemetryStatus | null>(null);
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState<Notice>(null);
  const [showing, setShowing] = useState(false);

  useEffect(() => {
    let active = true;
    void api
      .get()
      .then((value) => active && setStatus(value))
      .catch(() => active && setNotice("failed"));
    return () => {
      active = false;
    };
  }, [api]);

  async function run(action: () => Promise<TelemetryStatus>, done: Notice = null) {
    setBusy(true);
    setNotice(null);
    try {
      setStatus(await action());
      setNotice(done);
    } catch {
      setNotice("failed");
    } finally {
      setBusy(false);
    }
  }

  const locked = status?.locked ?? false;
  const lockedText = locked && status ? lockedNotice(status.source) : null;
  const batches = status ? [...status.pending, ...status.sent.map((sent) => sent.batch)] : [];

  return (
    <SettingsCard
      description={
        <>
          {t("telemetry.body")}{" "}
          <a
            className="font-medium text-accent-ink underline-offset-2 hover:underline"
            href={DETAILS_URL[defaultLocale] ?? DETAILS_URL.en}
            rel="noreferrer"
            target="_blank"
          >
            {t("telemetry.details")}
          </a>
        </>
      }
      footer={
        <div className="flex flex-wrap items-center gap-2">
          <Button disabled={!status} onClick={() => setShowing(true)} size="sm">
            {t("telemetry.show")}
          </Button>
          <Button disabled={!status || busy || locked} onClick={() => void run(api.reset, "resetDone")} size="sm">
            {t("telemetry.reset")}
          </Button>
          <Button
            disabled={!status || busy}
            onClick={() => void run(api.forget, "forgetDone")}
            size="sm"
            variant="danger-ghost"
          >
            {t("telemetry.forget")}
          </Button>
          <p aria-live="polite" className="min-h-5 basis-full text-xs text-ink-muted" role="status">
            {notice ? t(NOTICE_KEYS[notice]) : null}
          </p>
        </div>
      }
      icon={<BarChart3 />}
      title={t("telemetry.title")}
    >
      <ToggleRow
        checked={status?.level === "minimal"}
        description={lockedText ?? t("telemetry.toggleBody")}
        disabled={!status || busy || locked}
        label={t("telemetry.toggle")}
        onChange={(value) => void run(() => api.setLevel(value ? "minimal" : "off"))}
      />
      <Dialog
        actions={
          <Button onClick={() => setShowing(false)} variant="primary">
            {t("telemetry.close")}
          </Button>
        }
        description={t("telemetry.dialogBody")}
        onOpenChange={setShowing}
        open={showing}
        size="lg"
        title={t("telemetry.dialogTitle")}
      >
        {status?.install ? (
          <p className="mb-2 break-all font-mono text-xs text-ink-muted">
            {tf("telemetry.pseudonym", { install: status.install })}
          </p>
        ) : null}
        {batches.length ? (
          <pre className="max-h-96 overflow-auto rounded-md bg-sunken p-3 font-mono text-xs text-ink">
            {JSON.stringify(batches, null, 2)}
          </pre>
        ) : (
          <p className="text-sm text-ink-muted">{t("telemetry.dialogEmpty")}</p>
        )}
      </Dialog>
    </SettingsCard>
  );
}

function lockedNotice(source: TelemetryStatus["source"]): string | null {
  switch (source) {
    case "do_not_track":
      return t("telemetry.locked.do_not_track");
    case "environment":
      return t("telemetry.locked.environment");
    case "automation":
      return t("telemetry.locked.automation");
    default:
      return null;
  }
}
