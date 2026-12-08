import type { CalloutTone } from "../../../components/Callout";
import { Callout } from "../../../components/Callout";

export function Notice({
  body,
  title,
  tone,
}: {
  body: string;
  title: string;
  tone: Extract<CalloutTone, "danger" | "info" | "success" | "warning">;
}) {
  return (
    <Callout role={tone === "danger" ? "alert" : "status"} title={title} tone={tone}>
      {body}
    </Callout>
  );
}
