import { CircleCheck, CloudDownload } from "lucide-react";
import type { ApiClient } from "../../../api/client";
import { Button } from "../../../components/Button";
import { t } from "../../../i18n/dictionary";
import { BootstrapMeter } from "../../onboarding/BootstrapProgress";
import { HeroIcon, SetupFrame } from "../../onboarding/SetupFrame";
import { useBootstrapStatus } from "../../onboarding/useBootstrapStatus";

/** The keys arrived: the vault downloads while the person can already open the app. */
export function BootstrapStep({
  client,
  onDone,
  pollIntervalMs,
}: {
  client: ApiClient;
  onDone: () => void;
  pollIntervalMs: number;
}) {
  const progress = useBootstrapStatus(client, pollIntervalMs);

  return (
    <SetupFrame
      description={progress.finished ? t("join.bootstrap.doneBody") : t("join.bootstrap.body")}
      footer={
        <Button className="ml-auto" onClick={onDone} variant="primary">
          {progress.finished ? t("join.bootstrap.open") : t("join.bootstrap.continue")}
        </Button>
      }
      hero={
        <HeroIcon tone={progress.finished ? "success" : "accent"}>
          {progress.finished ? <CircleCheck /> : <CloudDownload />}
        </HeroIcon>
      }
      stepKey="bootstrap"
      title={progress.finished ? t("join.bootstrap.doneTitle") : t("join.bootstrap.title")}
    >
      <BootstrapMeter progress={progress} />
    </SetupFrame>
  );
}
