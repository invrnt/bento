import { Smartphone } from "lucide-react";
import { describe, expect, it } from "vitest";
import { deviceDisplayName, platformIcon, platformLabel } from "../../features/devices/deviceLabels";
import { t } from "../../i18n/dictionary";

describe("device labels", () => {
  it("names a phone by its platform instead of an unknown device", () => {
    expect(platformLabel("android")).toBe("Android");
    expect(platformIcon("Android")).toBe(Smartphone);
    expect(deviceDisplayName("Pixel", "android")).toBe("Pixel · Android");
  });

  it("falls back to a neutral label for platforms it does not know", () => {
    expect(platformLabel("plan9")).toBe(t("devices.platform.other"));
  });
});
