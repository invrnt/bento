/**
 * Host side of the multi-device trust journeys (testing/android-journeys.md).
 *
 * Runs, on the development machine, everything the emulator's Bento shares a cloud with:
 *
 * - the remote fake Telegram cloud (`bento-sidecar fake-telegram-serve`, api/android-endpoints.md §9),
 * - the pairing relay double (`scripts/lib/relay-double.ts`, mirrors `apps/relay`),
 * - two headless "desktop" devices (`bento-sidecar api` + `worker` each) pointed at that cloud and relay.
 *
 * Everything binds 127.0.0.1 on the ports given (`--fake-port`, `--relay-port`, `--desktop-port`, `--desktop2-port`);
 * `run_journeys.sh` picks free ones and maps the phone's fixed loopback ports onto them with `adb reverse`. Usage:
 * `bun trust_host.ts --root <dir> [--…-port N]`; prints `TRUST_HOST_READY {json}` when all services answer, then
 * runs until interrupted. Each sidecar's process group is listed in `<root>/pgids` so the runner can still stop them
 * if this process dies; on any exit this process stops them itself.
 */

import { startRelayDouble } from "../../../../../scripts/lib/relay-double";
import { Host, parseHostArgs } from "../../../scripts/e2e_host";

export const DEFAULT_PORTS = { fake: 8790, relay: 8788, desktop: 8791, desktop2: 8792 };
export const DEVICE_NAMES: Record<string, string> = { desktop: "Portátil de Ana", desktop2: "Mac de Ana" };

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
        OCR_PROVIDER: "disabled",
      });
      await host.migrate(env, `${name}.log`);
      host.start(["api", "--port", String(port)], env, `${name}.log`);
      host.start(["worker"], env, `${name}.log`);
    }
    for (const port of Object.values(hosts)) await host.waitFor(`http://127.0.0.1:${port}/api/health`, 60_000);
    return host.serve(`TRUST_HOST_READY ${JSON.stringify({ fake: ports.fake, relay: ports.relay, hosts })}`);
  });
}
