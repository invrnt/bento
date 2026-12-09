/**
 * Host side of the Archivos / Buscar / Compartir journeys (testing/android-journeys.md 6, 8, 9).
 *
 * Runs on the development machine, bound to 127.0.0.1 (exposed to the emulator with `adb reverse`):
 *
 * - the remote fake Telegram cloud (`bento-sidecar fake-telegram-serve`, api/android-endpoints.md §9) on :8790,
 * - one headless "desktop" device (API on :8791 + worker) of the same account.
 *
 * Journey 9 needs a desktop-indexed image. The OCR engine of that desktop is the engine's mock provider returning
 * `OCR_TEXT` for every image (`OCR_PROVIDER=mock`, `BENTO_MOCK_OCR_TEXT`; RapidOCR models are not installed on CI
 * hosts); thumbnails, the OCR job, the search index, the encrypted sync to the phone and the phone's search are real.
 *
 * Usage: `bun files_host.ts --root <dir> [--fake-port N --desktop-port N]`; prints `FILES_HOST_READY {json}`.
 * `run_journeys.sh` picks free host ports and maps the phone's fixed ones onto them. Sidecar process groups are
 * listed in `<root>/pgids` for the runner; on any exit this process stops them itself.
 */

import { Host, parseHostArgs } from "../../../scripts/e2e_host";

export const OCR_TEXT = "Factura de luz noviembre 2026";
export const DEFAULT_PORTS = { fake: 8790, desktop: 8791 };

if (import.meta.main) {
  const { root, ports } = parseHostArgs(process.argv.slice(2), DEFAULT_PORTS);
  const host = new Host(root);
  await host.run(async () => {
    host.fakeCloud(ports.fake as number);
    const env = host.deviceEnv("desktop", ports.fake as number, {
      BENTO_DEVICE_NAME: "Portátil de Ana",
      OCR_PROVIDER: "mock",
      BENTO_MOCK_OCR_TEXT: OCR_TEXT,
    });
    await host.migrate(env, "desktop.log");
    host.start(["api", "--port", String(ports.desktop)], env, "desktop.log");
    host.start(["worker"], env, "desktop.log");
    await host.waitFor(`http://127.0.0.1:${ports.desktop}/api/health`, 90_000);
    return host.serve(
      `FILES_HOST_READY ${JSON.stringify({ fake: ports.fake, desktop: ports.desktop, ocr_text: OCR_TEXT })}`,
    );
  });
}
