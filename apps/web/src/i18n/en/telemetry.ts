import type { esTelemetry } from "../es/telemetry";

// English copy for usage statistics; keep parity with ../es/telemetry.ts.
export const enTelemetry: Record<keyof typeof esTelemetry, string> = {
  "telemetry.title": "Usage statistics",
  "telemetry.body":
    "Each day Bento sends how many times you used each feature and, each week, size ranges of your library and spaces. They carry a random pseudonym and never include files, names, searches or your Telegram account.",
  "telemetry.toggle": "Send usage statistics",
  "telemetry.toggleBody": "They help us decide what to improve. You can turn them off at any time.",
  "telemetry.locked.do_not_track": "Off because DO_NOT_TRACK is set on this computer.",
  "telemetry.locked.environment": "Set by the BENTO_TELEMETRY variable on this computer.",
  "telemetry.locked.automation": "This development or test build sends no statistics.",
  "telemetry.details": "What is sent, field by field",
  "telemetry.show": "See what is sent",
  "telemetry.reset": "New pseudonym",
  "telemetry.forget": "Delete my sent data",
  "telemetry.forgetDone": "We asked for what was sent to be deleted. You start again with a new pseudonym.",
  "telemetry.resetDone": "The next delivery will use a new pseudonym.",
  "telemetry.failed": "That did not work. Try again.",
  "telemetry.dialogTitle": "What Bento sent",
  "telemetry.dialogBody": "Deliveries from the last 30 days and the ones waiting, exactly as they leave this computer.",
  "telemetry.dialogEmpty": "Nothing has been sent yet.",
  "telemetry.close": "Close",
  "telemetry.pseudonym": "Pseudonym: {install}",
};
