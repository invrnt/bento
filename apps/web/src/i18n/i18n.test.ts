import { describe, expect, it } from "vitest";
import { navItems, routeDefinitions } from "../routes/routeConfig";
import { esBase, hasMessage, t } from "./dictionary";
import { enBase } from "./en/base";
import { enDriveFilters } from "./en/driveFilters";
import { enDriveNav } from "./en/driveNav";
import { enDrivePane } from "./en/drivePane";
import { enDriveQuick } from "./en/driveQuick";
import { enDriveRename } from "./en/driveRename";
import { enDriveTable } from "./en/driveTable";
import { enDriveToolbar } from "./en/driveToolbar";
import { enEveryday } from "./en/everyday";
import { enMenusAlbums } from "./en/menusAlbums";
import { enMenusDrive } from "./en/menusDrive";
import { enMenusLists } from "./en/menusLists";
import { enMenusPhotos } from "./en/menusPhotos";
import { enOnboarding } from "./en/onboarding";
import { enPhotos } from "./en/photos";
import { enShortcuts } from "./en/shortcuts";
import { enSpacesBackup } from "./en/spacesBackup";
import { enSpacesCore } from "./en/spacesCore";
import { enSpacesJoin } from "./en/spacesJoin";
import { enSpacesNews } from "./en/spacesNews";
import { enSpacesPeople } from "./en/spacesPeople";
import { enSpacesTransfers } from "./en/spacesTransfers";
import { enTakeout } from "./en/takeout";
import { enWork } from "./en/work";
import { esDriveFilters } from "./es/driveFilters";
import { esDriveNav } from "./es/driveNav";
import { esDrivePane } from "./es/drivePane";
import { esDriveQuick } from "./es/driveQuick";
import { esDriveRename } from "./es/driveRename";
import { esDriveTable } from "./es/driveTable";
import { esDriveToolbar } from "./es/driveToolbar";
import { esEveryday } from "./es/everyday";
import { esMenusAlbums } from "./es/menusAlbums";
import { esMenusDrive } from "./es/menusDrive";
import { esMenusLists } from "./es/menusLists";
import { esMenusPhotos } from "./es/menusPhotos";
import { esOnboarding } from "./es/onboarding";
import { esPhotos } from "./es/photos";
import { esShortcuts } from "./es/shortcuts";
import { esSpacesBackup } from "./es/spacesBackup";
import { esSpacesCore } from "./es/spacesCore";
import { esSpacesJoin } from "./es/spacesJoin";
import { esSpacesNews } from "./es/spacesNews";
import { esSpacesPeople } from "./es/spacesPeople";
import { esSpacesTransfers } from "./es/spacesTransfers";
import { esTakeout } from "./es/takeout";
import { esWork } from "./es/work";

const groups: Array<[string, Record<string, string>, Record<string, string>]> = [
  ["base", esBase, enBase],
  ["onboarding", esOnboarding, enOnboarding],
  ["everyday", esEveryday, enEveryday],
  ["photos", esPhotos, enPhotos],
  ["menusDrive", esMenusDrive, enMenusDrive],
  ["menusPhotos", esMenusPhotos, enMenusPhotos],
  ["menusAlbums", esMenusAlbums, enMenusAlbums],
  ["menusLists", esMenusLists, enMenusLists],
  ["driveNav", esDriveNav, enDriveNav],
  ["driveToolbar", esDriveToolbar, enDriveToolbar],
  ["driveFilters", esDriveFilters, enDriveFilters],
  ["driveTable", esDriveTable, enDriveTable],
  ["drivePane", esDrivePane, enDrivePane],
  ["driveQuick", esDriveQuick, enDriveQuick],
  ["driveRename", esDriveRename, enDriveRename],
  ["shortcuts", esShortcuts, enShortcuts],
  ["work", esWork, enWork],
  ["takeout", esTakeout, enTakeout],
  ["spacesCore", esSpacesCore, enSpacesCore],
  ["spacesPeople", esSpacesPeople, enSpacesPeople],
  ["spacesJoin", esSpacesJoin, enSpacesJoin],
  ["spacesTransfers", esSpacesTransfers, enSpacesTransfers],
  ["spacesNews", esSpacesNews, enSpacesNews],
  ["spacesBackup", esSpacesBackup, enSpacesBackup],
];

const placeholders = (text: string) => (text.match(/\{\w+\}/g) ?? []).sort();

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

  it.each(groups)("keeps the %s group in both languages with the same placeholders", (_name, spanish, english) => {
    expect(Object.keys(english).sort()).toEqual(Object.keys(spanish).sort());
    for (const [key, text] of Object.entries(spanish)) {
      expect(english[key], key).toBeTruthy();
      expect(placeholders(english[key] ?? ""), key).toEqual(placeholders(text));
    }
  });

  it("uses the program copy for the backup choice", () => {
    expect(t("backup.choose.title", "es")).toBe("Elige qué respaldar");
    expect(t("backup.recommended", "es")).toBe("Recomendada");
    expect(t("backup.importOnce", "en")).toBe("Import a folder once");
  });
});
