/**
 * Host side of the shared-space journeys (testing/android-journeys.md S12, S12b).
 *
 * Runs on the development machine, bound to 127.0.0.1 (exposed to the emulator with `adb reverse`):
 *
 * - the remote fake Telegram cloud (`bento-sidecar fake-telegram-serve`, api/android-endpoints.md §9), whose seeded
 *   people are Ana, Carlos, Beto and Dani,
 * - one headless "desktop" device (API + worker) of Ana with shared spaces on. The phone is Carlos's.
 *
 * Usage: `bun spaces_host.ts --root <dir> [--fake-port N --desktop-port N]`; prints `SPACES_HOST_READY {json}`.
 * `run_journeys.sh` picks free host ports and maps the phone's fixed ones onto them. Sidecar process groups are
 * listed in `<root>/pgids` for the runner; on any exit this process stops them itself.
 */

import { Host, parseHostArgs } from "../../../scripts/e2e_host";

export const DEFAULT_PORTS = { fake: 8790, desktop: 8791 };

if (import.meta.main) {
  const { root, ports } = parseHostArgs(process.argv.slice(2), DEFAULT_PORTS);
  const host = new Host(root);
  await host.run(async () => {
    host.fakeCloud(ports.fake as number);
    const env = host.deviceEnv("desktop", ports.fake as number, {
      BENTO_DEVICE_NAME: "Portátil de Ana",
      BENTO_SPACES_ENABLED: "true",
      OCR_PROVIDER: "disabled",
    });
    await host.migrate(env, "desktop.log");
    host.start(["api", "--port", String(ports.desktop)], env, "desktop.log");
    host.start(["worker"], env, "desktop.log");
    await host.waitFor(`http://127.0.0.1:${ports.desktop}/api/health`, 90_000);
    return host.serve(`SPACES_HOST_READY ${JSON.stringify({ fake: ports.fake, desktop: ports.desktop })}`);
  });
}
