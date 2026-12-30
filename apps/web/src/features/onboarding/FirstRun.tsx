import {
  ArrowLeft,
  CircleCheck,
  CloudUpload,
  Images,
  Inbox,
  MonitorSmartphone,
  MousePointerClick,
  Search,
} from "lucide-react";
import { useEffect, useRef, useState } from "react";
import type { TelegramAccount } from "../../api/account";
import type { ApiClient } from "../../api/client";
import { apiClient } from "../../api/client";
import type { QrMatrix } from "../../api/qr";
import type { ReconnectReason, VaultStatus } from "../../api/vault";
import { Badge } from "../../components/Badge";
import { BentoLoader, BrandMark } from "../../components/BrandMark";
import { Button } from "../../components/Button";
import { Callout } from "../../components/Callout";
import { Kbd } from "../../components/Kbd";
import { t } from "../../i18n/dictionary";
import { AccountAvatar } from "../account/AccountAvatar";
import { TelegramSignIn } from "../account/TelegramSignIn";
import { RecoveryKit } from "../recovery/RecoveryKit";
import { InvitationNote } from "../spaces/join/InvitationNote";
import { isLaunchAtLoginError, setDesktopPreferences } from "./desktopHost";
import { tf } from "./format";
import { chooseLocalMode, forgetLocalMode } from "./localMode";
import { HeroIcon, SetupFrame } from "./SetupFrame";
import { SmartSearchSuggestion } from "./SmartSearchSuggestion";
import { useCreateVault } from "./useCreateVault";

export type FirstRunStep = "welcome" | "telegram" | "creating" | "kit" | "done";

export type FirstRunProps = {
  client?: ApiClient;
  initialStep?: Extract<FirstRunStep, "welcome" | "telegram" | "creating">;
  /** The link of an invitation that opens when setup ends. */
  invitation?: string | null;
  loginPollIntervalMs?: number;
  /** The Telegram account already has a vault: continue with the join/recovery choice. */
  onExistingVault: () => void;
  onFinish: () => void;
  /** "Ya uso Bento en otro dispositivo". */
  onJoin: () => void;
  onLocalOnly: () => void;
  qrRefreshMs?: number;
  /** This device was attached to a cloud and lost its Telegram session: offer to reconnect instead of welcoming. */
  reconnect?: ReconnectReason;
};

const numbered: Partial<Record<FirstRunStep, number>> = { creating: 2, done: 4, kit: 3, telegram: 1 };
const totalSteps = 4;

/**
 * Bienvenida → Conecta tu Telegram → Creando tu nube → Kit de recuperación → Listo. Setup never proposes folders to
 * back up: people add them in Ajustes › Respaldo or from the file manager ("Respaldar con Bento").
 */
export function FirstRun({
  client = apiClient,
  initialStep = "welcome",
  invitation = null,
  loginPollIntervalMs,
  onExistingVault,
  onFinish,
  onJoin,
  onLocalOnly,
  qrRefreshMs,
  reconnect,
}: FirstRunProps) {
  const [step, setStep] = useState<FirstRunStep>(initialStep);
  const [account, setAccount] = useState<TelegramAccount | null>(null);
  const [vault, setVault] = useState<VaultStatus | null>(null);
  const [recoveryCode, setRecoveryCode] = useState<string | null>(null);
  const [recoveryQr, setRecoveryQr] = useState<QrMatrix | null>(null);
  const [leaving, setLeaving] = useState(false);
  const steps = numbered[step] ? { current: numbered[step]!, total: totalSteps } : undefined;

  async function keepLocal() {
    setLeaving(true);
    await chooseLocalMode(client);
    setLeaving(false);
    onLocalOnly();
  }

  function finish() {
    forgetLocalMode();
    onFinish();
  }

  if (step === "welcome" && reconnect) {
    return (
      <ReconnectStep
        leaving={leaving}
        onConnect={() => setStep("telegram")}
        onLocalOnly={() => void keepLocal()}
        reason={reconnect}
      />
    );
  }

  if (step === "welcome") {
    return (
      <WelcomeStep
        invitation={invitation}
        leaving={leaving}
        onJoin={onJoin}
        onLocalOnly={() => void keepLocal()}
        onStart={() => setStep("telegram")}
      />
    );
  }

  if (step === "telegram") {
    return (
      <SetupFrame
        description={t("firstRun.telegram.body")}
        footer={
          <Button leadingIcon={<ArrowLeft />} onClick={() => setStep("welcome")} variant="ghost">
            {t("setup.back")}
          </Button>
        }
        stepKey="telegram"
        steps={steps}
        title={t("firstRun.telegram.title")}
      >
        {invitation ? <InvitationNote link={invitation} /> : null}
        <TelegramSignIn
          client={client}
          onAuthorized={(next) => {
            setAccount(next);
            setStep("creating");
          }}
          pollIntervalMs={loginPollIntervalMs}
          qrRefreshMs={qrRefreshMs}
        />
      </SetupFrame>
    );
  }

  if (step === "creating") {
    return (
      <CreatingStep
        account={account}
        client={client}
        onCreated={(created, code, qr) => {
          setVault(created);
          setRecoveryCode(code);
          setRecoveryQr(qr);
          setStep(code ? "kit" : "done");
        }}
        onExistingVault={onExistingVault}
        steps={steps!}
      />
    );
  }

  if (step === "kit" && recoveryCode) {
    return (
      <SetupFrame description={t("firstRun.kit.body")} stepKey="kit" steps={steps} title={t("firstRun.kit.title")}>
        <RecoveryKit
          accountName={account?.display_name}
          client={client}
          code={recoveryCode}
          createdAt={vault?.created_at}
          onConfirmed={() => setStep("done")}
          onLater={() => setStep("done")}
          qr={recoveryQr}
        />
      </SetupFrame>
    );
  }

  return <DoneStep client={client} onFinish={finish} steps={{ current: totalSteps, total: totalSteps }} />;
}

function WelcomeStep({
  invitation,
  leaving,
  onJoin,
  onLocalOnly,
  onStart,
}: {
  invitation: string | null;
  leaving: boolean;
  onJoin: () => void;
  onLocalOnly: () => void;
  onStart: () => void;
}) {
  const points = [
    { body: t("firstRun.welcome.point1.body"), icon: Images, title: t("firstRun.welcome.point1.title") },
    { body: t("firstRun.welcome.point2.body"), icon: CloudUpload, title: t("firstRun.welcome.point2.title") },
    { body: t("firstRun.welcome.point3.body"), icon: MonitorSmartphone, title: t("firstRun.welcome.point3.title") },
  ];

  return (
    <SetupFrame
      aside={t("firstRun.welcome.legal")}
      description={t("firstRun.welcome.body")}
      eyebrow={t("firstRun.welcome.eyebrow")}
      hero={<BrandMark className="size-14" />}
      showLogo={false}
      stepKey="welcome"
      title={t("firstRun.welcome.title")}
      width="md"
    >
      {invitation ? <InvitationNote link={invitation} /> : null}
      <ul className="grid gap-3.5">
        {points.map(({ body, icon: Icon, title }) => (
          <li className="flex gap-3" key={title}>
            <span
              aria-hidden="true"
              className="grid size-9 shrink-0 place-items-center rounded-md bg-accent-soft text-accent-ink"
            >
              <Icon className="size-[1.125rem]" strokeWidth={1.75} />
            </span>
            <span className="grid gap-0.5">
              <span className="text-base font-medium text-ink">{title}</span>
              <span className="text-sm text-ink-muted">{body}</span>
            </span>
          </li>
        ))}
      </ul>
      <div className="mt-7 grid gap-2.5">
        <Button className="w-full" onClick={onStart} size="lg" variant="primary">
          <span className="flex min-w-0 items-center gap-2.5">
            <span className="truncate">{t("firstRun.welcome.startBackup")}</span>
            <Badge tone="shu">{t("firstRun.welcome.recommended")}</Badge>
          </span>
        </Button>
        <Button className="w-full" loading={leaving} onClick={onLocalOnly} size="lg">
          {t("firstRun.welcome.try")}
        </Button>
        <p className="text-center text-xs text-ink-muted">{t("firstRun.welcome.tryNote")}</p>
        <Button className="justify-self-center" onClick={onJoin} size="sm" variant="ghost">
          {t("firstRun.welcome.join")}
        </Button>
      </div>
    </SetupFrame>
  );
}

function ReconnectStep({
  leaving,
  onConnect,
  onLocalOnly,
  reason,
}: {
  leaving: boolean;
  onConnect: () => void;
  onLocalOnly: () => void;
  reason: ReconnectReason;
}) {
  const removed = reason === "device_removed";
  return (
    <SetupFrame
      description={t(removed ? "firstRun.reconnect.removed.body" : "firstRun.reconnect.closed.body")}
      hero={<BrandMark className="size-14" />}
      showLogo={false}
      stepKey="welcome"
      title={t(removed ? "firstRun.reconnect.removed.title" : "firstRun.reconnect.closed.title")}
      width="md"
    >
      <div className="grid gap-2.5">
        <Button className="w-full" onClick={onConnect} size="lg" variant="primary">
          {t("firstRun.reconnect.connect")}
        </Button>
        <Button className="justify-self-center" loading={leaving} onClick={onLocalOnly} size="sm" variant="ghost">
          {t("firstRun.welcome.localOnly")}
        </Button>
      </div>
    </SetupFrame>
  );
}

function CreatingStep({
  account: knownAccount,
  client,
  onCreated,
  onExistingVault,
  steps,
}: {
  account: TelegramAccount | null;
  client: ApiClient;
  onCreated: (vault: VaultStatus | null, code: string | null, qr: QrMatrix | null) => void;
  onExistingVault: () => void;
  steps: { current: number; total: number };
}) {
  const { account, failed, retry } = useCreateVault(client, knownAccount, { onCreated, onExistingVault });

  return (
    <SetupFrame
      description={failed ? t("firstRun.creating.failed") : t("firstRun.creating.body")}
      footer={
        failed ? (
          <Button className="ml-auto" onClick={retry} variant="primary">
            {t("common.retry")}
          </Button>
        ) : undefined
      }
      stepKey="creating"
      steps={steps}
      title={t("firstRun.creating.title")}
    >
      <div className="grid gap-5">
        {account ? (
          <div className="flex items-center gap-3 rounded-lg border border-line bg-subtle p-3">
            <AccountAvatar name={account.display_name} revision={account.user_id} />
            <div className="min-w-0">
              <p className="truncate font-medium text-ink">
                {tf("firstRun.creating.connectedAs", { name: account.display_name })}
              </p>
              {account.username ? <p className="truncate text-sm text-ink-muted">@{account.username}</p> : null}
            </div>
            <CircleCheck aria-hidden="true" className="ml-auto size-5 shrink-0 text-success-ink" />
          </div>
        ) : null}
        {failed ? (
          <Callout role="alert" tone="danger">
            {t("firstRun.creating.failedHint")}
          </Callout>
        ) : (
          <div aria-live="polite" className="flex items-center gap-4 py-2" role="status">
            <BentoLoader className="size-10" />
            <div className="grid gap-0.5">
              <span className="font-medium text-ink">{t("firstRun.creating.working")}</span>
              <span className="text-sm text-ink-muted">{t("firstRun.creating.detail")}</span>
            </div>
          </div>
        )}
      </div>
    </SetupFrame>
  );
}

function DoneStep({
  client,
  onFinish,
  steps,
}: {
  client: ApiClient;
  onFinish: () => void;
  steps: { current: number; total: number };
}) {
  const [loginItemFailed, setLoginItemFailed] = useState(false);
  const loginItemRequested = useRef(false);

  useEffect(() => {
    // Reaching "Listo" turns on launch at login (desktop only; changeable in Ajustes › General).
    if (loginItemRequested.current) return;
    loginItemRequested.current = true;
    setDesktopPreferences({ launchAtLogin: true }).catch((caught) => {
      if (isLaunchAtLoginError(caught)) setLoginItemFailed(true);
    });
  }, []);

  const apple = typeof navigator !== "undefined" && /Mac|iPhone|iPad/.test(navigator.userAgent);
  const tips = [
    { body: t("firstRun.done.tip.inbox.body"), icon: Inbox, title: t("firstRun.done.tip.inbox.title") },
    { body: t("firstRun.done.tip.drop.body"), icon: MousePointerClick, title: t("firstRun.done.tip.drop.title") },
    { body: null, icon: Search, title: t("firstRun.done.tip.search.title") },
  ];

  return (
    <SetupFrame
      description={t("firstRun.done.body")}
      footer={
        <Button className="ml-auto" onClick={onFinish} size="lg" variant="primary">
          {t("firstRun.done.open")}
        </Button>
      }
      hero={
        <HeroIcon tone="success">
          <CircleCheck />
        </HeroIcon>
      }
      stepKey="done"
      steps={steps}
      title={t("firstRun.done.title")}
    >
      <ul className="grid gap-3">
        {tips.map(({ body, icon: Icon, title }) => (
          <li className="flex items-start gap-3 rounded-lg border border-line bg-subtle p-3.5" key={title}>
            <span
              aria-hidden="true"
              className="grid size-9 shrink-0 place-items-center rounded-md bg-raised text-accent-ink shadow-xs ring-1 ring-line"
            >
              <Icon className="size-[1.125rem]" strokeWidth={1.75} />
            </span>
            <span className="grid gap-0.5">
              <span className="text-base font-medium text-ink">{title}</span>
              {body ? (
                <span className="text-sm text-ink-muted">{body}</span>
              ) : (
                <span className="flex items-center gap-1.5 text-sm text-ink-muted">
                  {t("firstRun.done.tip.search.body")}{" "}
                  <Kbd>{apple ? t("search.shortcutMac") : t("search.shortcut")}</Kbd>
                </span>
              )}
            </span>
          </li>
        ))}
      </ul>
      <SmartSearchSuggestion client={client} />
      {loginItemFailed ? (
        <Callout className="mt-4" role="status" tone="neutral">
          {t("firstRun.done.loginItemFailed")}
        </Callout>
      ) : null}
    </SetupFrame>
  );
}
