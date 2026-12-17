import { describe, expect, it } from "vitest";

import { ApiError } from "../../api/client";
import { canRetryFailedTakeout, isUnfinishedTakeout } from "../../api/takeout";
import {
  entryName,
  takeoutDone,
  takeoutErrorKey,
  takeoutPercent,
  takeoutReasonKey,
  takeoutSummary,
} from "../../features/takeout/takeoutModel";
import { t } from "../../i18n/dictionary";
import { takeoutImport } from "./fixtures";

function refused(status: number, code: string, details: Record<string, unknown> = {}) {
  return new ApiError("refused", status, { error: { code, details, message: code } });
}

describe("takeoutErrorKey", () => {
  it.each([
    ["not_a_takeout", "Estos archivos no parecen una exportación de Google Fotos."],
    ["not_absolute", "Elige los archivos desde la aplicación de escritorio."],
    ["not_found", "No se encontraron algunos de los archivos elegidos."],
    ["unreadable_zip", "Uno de los archivos .zip está dañado o incompleto. Vuelve a descargarlo desde Google Takeout."],
    ["inside_data_dir", "Los archivos están dentro de la carpeta de datos de Bento. Muévelos a otra carpeta."],
    ["too_many_entries", "La exportación es demasiado grande para importarla de una vez. Elige menos archivos .zip."],
    ["unsupported_source", "Estos archivos no se pueden abrir aquí. Elígelos desde la aplicación de escritorio."],
  ])("maps the preview reason %s", (reason, message) => {
    expect(t(takeoutErrorKey(refused(422, "validation_failed", { reason })))).toBe(message);
  });

  it("maps conflicts, network failures and anything else", () => {
    expect(takeoutErrorKey(refused(409, "conflict", { reason: "import_running" }))).toBe("takeout.error.importRunning");
    expect(takeoutErrorKey(refused(409, "conflict", { reason: "invalid_state" }))).toBe("takeout.error.invalidState");
    expect(takeoutErrorKey(refused(409, "conflict", { reason: "nothing_to_retry" }))).toBe(
      "takeout.error.nothingToRetry",
    );
    expect(takeoutErrorKey(new TypeError("Failed to fetch"))).toBe("takeout.error.network");
    expect(takeoutErrorKey(refused(422, "validation_failed", { reason: "toString" }))).toBe("takeout.error.generic");
    expect(takeoutErrorKey(refused(500, "internal"))).toBe("takeout.error.generic");
    expect(takeoutErrorKey(new Error("boom"))).toBe("takeout.error.generic");
  });
});

describe("takeout progress", () => {
  it("counts imported, duplicate, failed and skipped items against the total", () => {
    const item = takeoutImport();
    expect(takeoutDone(item)).toBe(5255);
    expect(takeoutPercent(item)).toBeCloseTo(54.65, 1);
    expect(takeoutPercent(takeoutImport({ total: 0 }))).toBe(0);
  });

  it("summarizes a finished import with Spanish thousands separators", () => {
    expect(takeoutSummary({ duplicates: 1200, failed: 3, imported: 8412 })).toBe(
      "8.412 importadas · 1.200 ya estaban en Bento · 3 con error",
    );
    expect(takeoutSummary({ duplicates: 0, failed: 0, imported: 1 })).toBe("1 importada");
    expect(takeoutSummary({ duplicates: 1, failed: 1, imported: 0 })).toBe(
      "0 importadas · 1 ya estaba en Bento · 1 con error",
    );
  });

  it("knows which statuses still need the person", () => {
    expect(["planning", "importing", "paused", "source_missing"].every((s) => isUnfinishedTakeout(s as never))).toBe(
      true,
    );
    expect(["done", "cancelled", "failed"].some((s) => isUnfinishedTakeout(s as never))).toBe(false);
  });

  it("explains why the engine paused or failed an import", () => {
    expect(takeoutReasonKey({ reason: "storage_full", status: "paused" })).toBe("takeout.reason.storage_full");
    expect(takeoutReasonKey({ reason: "storage_unavailable", status: "paused" })).toBe(
      "takeout.reason.storage_unavailable",
    );
    expect(takeoutReasonKey({ reason: null, status: "paused" })).toBeNull();
    expect(takeoutReasonKey({ reason: "not_a_takeout", status: "failed" })).toBe("takeout.error.not_a_takeout");
    expect(takeoutReasonKey({ reason: "planning_failed", status: "failed" })).toBe("takeout.error.planning_failed");
    expect(takeoutReasonKey({ reason: "storage_full", status: "importing" })).toBeNull();
  });

  it("offers to retry failed files only where the engine allows it", () => {
    for (const status of ["importing", "paused", "source_missing", "done"] as const) {
      expect(canRetryFailedTakeout({ failed: 2, status })).toBe(true);
      expect(canRetryFailedTakeout({ failed: 0, status })).toBe(false);
    }
    for (const status of ["planning", "cancelled", "failed"] as const) {
      expect(canRetryFailedTakeout({ failed: 2, status })).toBe(false);
    }
  });

  it("names the current entry by its file name", () => {
    expect(entryName("Photos from 2019/IMG_1.jpg")).toBe("IMG_1.jpg");
    expect(entryName("IMG_2.jpg")).toBe("IMG_2.jpg");
  });
});
