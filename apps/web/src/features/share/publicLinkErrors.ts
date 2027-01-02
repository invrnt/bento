import { ApiError } from "../../api/client";
import type { MessageKey } from "../../i18n/dictionary";
import { t } from "../../i18n/dictionary";

const CODE_MESSAGES: Record<string, MessageKey> = {
  public_link_daily_limit: "publicLink.error.daily_limit",
  public_link_original_unsupported: "publicLink.error.unsupported",
  public_link_photos_only: "publicLink.error.unsupported",
  public_link_storage_full: "publicLink.error.storage_full",
  public_link_too_large: "publicLink.error.too_large",
  public_link_too_many_items: "publicLink.error.too_many_items",
  public_link_unavailable: "publicLink.error.unavailable",
  public_link_video_too_long: "publicLink.error.video_too_long",
  public_link_video_unsupported: "publicLink.error.video_unsupported",
};

function errorCode(error: unknown): string | null {
  if (!(error instanceof ApiError) || typeof error.details !== "object" || error.details === null) {
    return null;
  }
  const body = (error.details as { error?: { code?: unknown } }).error;
  return typeof body?.code === "string" ? body.code : null;
}

/** Plain-language message for a failed public link (daily limit, too large, service down). */
export function publicLinkErrorMessage(error: unknown): string {
  const code = errorCode(error);
  const key = code ? CODE_MESSAGES[code] : undefined;
  if (key) return t(key);
  if (!(error instanceof ApiError)) return t("publicLink.error.unavailable");
  return t("publicLink.error.generic");
}
