import { describe, expect, it } from "vitest";

import { localizeMonthSubtitle } from "../../lib/format";

describe("localizeMonthSubtitle", () => {
  it("shows the engine's English month in the app's language", () => {
    expect(localizeMonthSubtitle("Dec 2026")).toBe("dic 2026");
  });

  it("leaves any other subtitle alone", () => {
    expect(localizeMonthSubtitle("Página 3")).toBe("Página 3");
    expect(localizeMonthSubtitle("Carpeta")).toBe("Carpeta");
    expect(localizeMonthSubtitle(null)).toBeNull();
  });
});
