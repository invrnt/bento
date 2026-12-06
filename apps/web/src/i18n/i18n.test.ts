import { describe, expect, it } from "vitest";
import { navItems, routeDefinitions } from "../routes/routeConfig";
import { en, hasMessage, t } from "./dictionary";
import { enMenusAlbums } from "./en/menusAlbums";
import { enMenusDrive } from "./en/menusDrive";
import { enMenusLists } from "./en/menusLists";
import { enMenusPhotos } from "./en/menusPhotos";
import { enPhotos } from "./en/photos";
import { esMenusAlbums } from "./es/menusAlbums";
import { esMenusDrive } from "./es/menusDrive";
import { esMenusLists } from "./es/menusLists";
import { esMenusPhotos } from "./es/menusPhotos";
import { esPhotos } from "./es/photos";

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

  it("keeps the context-menu copy in both languages with the same placeholders", () => {
    const placeholders = (text: string) => (text.match(/\{\w+\}/g) ?? []).sort();
    const pairs: Array<[Record<string, string>, Partial<Record<string, string>>]> = [
      [esMenusDrive, enMenusDrive],
      [esMenusPhotos, enMenusPhotos],
      [esMenusAlbums, enMenusAlbums],
      [esMenusLists, enMenusLists],
    ];
    for (const [spanish, english] of pairs) {
      expect(Object.keys(english).sort()).toEqual(Object.keys(spanish).sort());
      for (const [key, text] of Object.entries(spanish)) {
        expect(english[key], key).toBeTruthy();
        expect(placeholders(english[key] ?? ""), key).toEqual(placeholders(text));
      }
    }
  });

  it("uses the program copy for the backup choice", () => {
    expect(t("backup.choose.title", "es")).toBe("Elige qué respaldar");
    expect(t("backup.recommended", "es")).toBe("Recomendada");
    expect(t("backup.importOnce", "en")).toBe("Import a folder once");
  });
});
