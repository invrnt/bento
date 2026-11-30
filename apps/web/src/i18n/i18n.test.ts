import { describe, expect, it } from "vitest";

import { en, hasMessage, t } from "./dictionary";
import { enPhotos } from "./en/photos";
import { esPhotos } from "./es/photos";
import { navItems, routeDefinitions } from "../routes/routeConfig";

describe("i18n dictionary", () => {
  it("contains all route placeholder keys", () => {
    for (const route of routeDefinitions) {
      expect(hasMessage(route.titleKey)).toBe(true);
      expect(hasMessage(route.bodyKey)).toBe(true);
      expect(t(route.titleKey)).not.toHaveLength(0);
      expect(t(route.bodyKey)).not.toHaveLength(0);
    }
  });

  it("contains sidebar labels", () => {
    for (const item of navItems) {
      expect(item.label).not.toHaveLength(0);
    }
  });

  it("keeps the photo backup copy in both languages with the same placeholders", () => {
    const placeholders = (text: string) => (text.match(/\{\w+\}/g) ?? []).sort();
    expect(Object.keys(enPhotos).sort()).toEqual(Object.keys(esPhotos).sort());
    for (const [key, es] of Object.entries(esPhotos)) {
      const english = en[key as keyof typeof esPhotos];
      expect(english, key).toBeTruthy();
      expect(placeholders(english ?? ""), key).toEqual(placeholders(es));
    }
  });

  it("uses the program copy for the backup choice", () => {
    expect(t("backup.choose.title", "es")).toBe("Elige qué respaldar");
    expect(t("backup.recommended", "es")).toBe("Recomendada");
    expect(t("backup.importOnce", "en")).toBe("Import a folder once");
  });
});
