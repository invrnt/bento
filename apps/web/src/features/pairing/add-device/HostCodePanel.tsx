import { Check, Copy, Keyboard, Link2, Timer } from "lucide-react";
import { useState } from "react";
import type { Pairing } from "../../../api/pairing";
import { StatusDot } from "../../../components/Badge";
import { Button } from "../../../components/Button";
import { Callout } from "../../../components/Callout";
import { IconButton } from "../../../components/IconButton";
import { QrCode } from "../../../components/QrCode";
import { t } from "../../../i18n/dictionary";
import { copyText } from "../../../lib/clipboard";
import { formatClock, tf } from "../../onboarding/format";

/** The code this device shows: QR, code and link to copy, the countdown, and the switch to typing a code. */
export function HostCodePanel({
  onEnterOtherCode,
  pairing,
  secondsLeft,
}: {
  onEnterOtherCode: () => void;
  pairing: Pairing;
  secondsLeft: number;
}) {
  const [copied, setCopied] = useState<"code" | "link" | null>(null);
  const link = pairing.web_link ?? pairing.link ?? null;

  async function copy(kind: "code" | "link", value: string) {
    if (await copyText(value)) setCopied(kind);
  }

  return (
    <>
      <div className="grid gap-6 sm:grid-cols-[13.5rem_minmax(0,1fr)] sm:items-center">
        <div className="mx-auto w-full max-w-[13.5rem] rounded-xl border border-line bg-white p-1.5 shadow-xs">
          {pairing.qr ? <QrCode label={t("hostPair.qr.label")} matrix={pairing.qr} /> : null}
        </div>
        <div className="grid min-w-0 gap-4">
          {pairing.code ? (
            <div>
              <p className="text-sm font-medium text-ink-muted">{t("hostPair.code.label")}</p>
              <div className="mt-1 flex items-center gap-1.5">
                <span className="font-mono text-2xl font-semibold tracking-[0.1em] text-ink" data-testid="host-code">
                  {pairing.code}
                </span>
                <IconButton
                  icon={copied === "code" ? <Check /> : <Copy />}
                  label={copied === "code" ? t("hostPair.copied") : t("hostPair.code.copy")}
                  onClick={() => void copy("code", pairing.code!)}
                />
              </div>
            </div>
          ) : null}
          {link ? (
            <div className="min-w-0">
              <p className="text-sm font-medium text-ink-muted">{t("hostPair.link.label")}</p>
              <div className="mt-1 flex min-w-0 items-center gap-1.5">
                <code className="min-w-0 truncate rounded-xs bg-sunken px-1.5 py-1 text-xs text-ink">{link}</code>
                <IconButton
                  icon={copied === "link" ? <Check /> : <Link2 />}
                  label={copied === "link" ? t("hostPair.copied") : t("hostPair.link.copy")}
                  onClick={() => void copy("link", link)}
                />
              </div>
            </div>
          ) : null}
          <p className="flex items-center gap-2 text-sm tabular-nums text-ink-muted">
            <Timer aria-hidden="true" className="size-4 shrink-0" />
            {tf("hostPair.expiresIn", { time: formatClock(secondsLeft) })}
          </p>
        </div>
      </div>
      <Callout tone="neutral">{t("hostPair.instructions")}</Callout>
      <div className="flex flex-wrap items-center justify-between gap-3">
        <p className="flex items-center gap-2.5 text-base text-ink" role="status">
          <StatusDot className="size-2" pulse tone="accent" />
          {pairing.state === "connected" ? t("hostPair.connecting") : t("hostPair.waiting")}
        </p>
        {pairing.state === "waiting" ? (
          <Button leadingIcon={<Keyboard />} onClick={onEnterOtherCode} size="sm" variant="ghost">
            {t("hostPair.enter.switch")}
          </Button>
        ) : null}
      </div>
    </>
  );
}
