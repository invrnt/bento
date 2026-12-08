import { MonitorSmartphone } from "lucide-react";
import { useState } from "react";
import type { ApiClient } from "../../api/client";
import { apiClient } from "../../api/client";
import type { PairingRequest } from "../../api/pairing";
import { Button } from "../../components/Button";
import { Callout } from "../../components/Callout";
import { t } from "../../i18n/dictionary";
import { deviceDisplayName } from "../devices/deviceLabels";
import { tf } from "../onboarding/format";
import { PairingRequestReviewDialog } from "./PairingRequestReviewDialog";
import { usePairingRequests } from "./usePairingRequests";

export type PairingRequestsBannerProps = {
  client?: ApiClient;
  pollIntervalMs?: number;
};

/** Non-modal notice for Sync-channel join requests ("Un dispositivo nuevo quiere unirse"). */
export function PairingRequestsBanner({ client = apiClient, pollIntervalMs = 5000 }: PairingRequestsBannerProps) {
  const { dismiss, next: request, refresh } = usePairingRequests(client, pollIntervalMs);
  const [reviewing, setReviewing] = useState<PairingRequest | null>(null);

  return (
    <>
      <div aria-live="polite" className="empty:hidden">
        {request && reviewing?.id !== request.id ? (
          <Callout
            action={
              <>
                <Button onClick={() => dismiss(request.id)} size="sm" variant="ghost">
                  {t("pairReq.later")}
                </Button>
                <Button onClick={() => setReviewing(request)} size="sm" variant="primary">
                  {t("pairReq.review")}
                </Button>
              </>
            }
            className="mb-5 animate-slide-up"
            icon={<MonitorSmartphone />}
            role="status"
            title={t("pairReq.title")}
            tone="info"
          >
            {tf("pairReq.body", { name: deviceDisplayName(request.device_name, request.platform) })}
          </Callout>
        ) : null}
      </div>
      {reviewing ? (
        <PairingRequestReviewDialog
          client={client}
          onClose={(handled) => {
            if (handled) dismiss(reviewing.id);
            setReviewing(null);
            void refresh();
          }}
          pollIntervalMs={Math.min(pollIntervalMs, 1000)}
          request={reviewing}
        />
      ) : null}
    </>
  );
}
