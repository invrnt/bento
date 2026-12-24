import { CloudDownload, KeyRound } from "lucide-react";
import { useState } from "react";
import type { Space } from "../../api/spaces";
import { Button } from "../../components/Button";
import { Callout } from "../../components/Callout";
import { ProgressBar } from "../../components/ProgressBar";
import { t } from "../../i18n/dictionary";
import { formatCount, formatMessage } from "../../lib/format";
import { isDownloading, isMissingKeys, spaceName } from "./spaceModel";

/** What the space on screen is waiting for, above its content: its first download, or the keys to change it. */
export function SpaceNotice({
  notReady,
  onRetry,
  space,
}: {
  /** An action was just refused with `space_not_ready`. */
  notReady: boolean;
  onRetry: () => Promise<void>;
  space: Space;
}) {
  const [retrying, setRetrying] = useState(false);
  const name = spaceName(space);

  async function retry() {
    setRetrying(true);
    try {
      await onRetry();
    } finally {
      setRetrying(false);
    }
  }

  return (
    <>
      {isDownloading(space) ? <SpaceBootstrapBanner space={space} /> : null}
      {notReady || isMissingKeys(space) ? (
        <Callout
          action={
            <Button loading={retrying} onClick={() => void retry()} size="sm" variant="secondary">
              {t("common.retry")}
            </Button>
          }
          className="mb-5"
          icon={<KeyRound />}
          role="status"
          title={formatMessage("spaces.notReady.title", { name })}
          tone="warning"
        >
          {t("spaces.notReady.body")}
        </Callout>
      ) : null}
    </>
  );
}

function SpaceBootstrapBanner({ space }: { space: Space }) {
  const { done, total } = space.bootstrap ?? { done: 0, total: 0 };
  const title = formatMessage("spaces.bootstrap.title", { name: spaceName(space) });
  return (
    <Callout className="mb-5" icon={<CloudDownload />} role="status" title={title} tone="info">
      <div className="grid gap-2 sm:min-w-80">
        <span className="tabular-nums">
          {total > 0
            ? formatMessage("bootstrap.progress", { done: formatCount(done), total: formatCount(total) })
            : t("bootstrap.starting")}
        </span>
        <ProgressBar label={title} value={total > 0 ? Math.min(100, (done / total) * 100) : 4} />
      </div>
    </Callout>
  );
}
