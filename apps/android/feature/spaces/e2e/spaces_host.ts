/**
 * Host side of the shared-space journeys (testing/android-journeys.md, "Shared-space journeys").
 *
 * Runs on the development machine, bound to 127.0.0.1 (exposed to the emulator with `adb reverse`):
 *
 * - the remote fake Telegram cloud (`bento-sidecar fake-telegram-serve`, api/android-endpoints.md §9), whose seeded
 *   people are Ana, Carlos, Beto and Dani,
 * - the pairing relay double (`scripts/lib/relay-double.ts`), for the phone that joins Carlos's own cloud,
 * - two headless "desktop" devices (API + worker) with shared spaces on: `desktop` is Ana's and `desktop2` is Carlos's,
 *   who only signs in to it in the journeys that need it. The phone is Carlos's.
 *
 * Usage: `bun spaces_host.ts --root <dir> [--{fake,relay,desktop,desktop2}-port N]`; prints `SPACES_HOST_READY {json}`.
 * `run_journeys.sh` picks free host ports and maps the phone's fixed ones onto them. Sidecar process groups are
 * listed in `<root>/pgids` for the runner; on any exit this process stops them itself.
 */

import { startRelayDouble } from "../../../../../scripts/lib/relay-double";
import { Host, parseHostArgs } from "../../../scripts/e2e_host";

export const DEFAULT_PORTS = { fake: 8790, relay: 8788, desktop: 8791, desktop2: 8792 };
const DEVICE_NAMES: Record<string, string> = { desktop: "Portátil de Ana", desktop2: "Portátil de Carlos" };

if (import.meta.main) {
  const { root, ports } = parseHostArgs(process.argv.slice(2), DEFAULT_PORTS);
  const host = new Host(root);
  await host.run(async () => {
    host.fakeCloud(ports.fake as number);
    const relay = await startRelayDouble({ port: ports.relay });
    const hosts = { desktop: ports.desktop as number, desktop2: ports.desktop2 as number };
    for (const [name, port] of Object.entries(hosts)) {
      const env = host.deviceEnv(name, ports.fake as number, {
        BENTO_RELAY_URL: relay.url,
        BENTO_DEVICE_NAME: DEVICE_NAMES[name] as string,
        BENTO_SPACES_ENABLED: "true",
        OCR_PROVIDER: "disabled",
      });
      await host.migrate(env, `${name}.log`);
      host.start(["api", "--port", String(port)], env, `${name}.log`);
      host.start(["worker"], env, `${name}.log`);
    }
    for (const port of Object.values(hosts)) await host.waitFor(`http://127.0.0.1:${port}/api/health`, 90_000);
    return host.serve(`SPACES_HOST_READY ${JSON.stringify({ fake: ports.fake, relay: ports.relay, hosts })}`);
  });
}
