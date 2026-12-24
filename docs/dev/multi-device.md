# Multi-device development with the fake Telegram cloud

`STORAGE_BACKEND=fake` replaces Telegram with a directory on disk that simulates Telegram with several accounts: channels, messages, documents, pinned messages, chats, channel members and sign-in. Two Bento instances that share the same directory and account behave like two devices of the same user; instances signed in to different accounts behave like different people. You can develop sync, pairing, recovery, inbox, sharing and import without a real account, network access or `FLOOD_WAIT`.

The fake is rejected when `ENVIRONMENT=production` and is never selectable in packaged release builds.

## What the fake cloud provides

- Four seeded people: `ana` “Ana Demo” (+57 300 000 0001, the default), `carlos` “Carlos Ruiz” (…0002), `beto` “Beto Gómez” (…0003) and `dani` “Dani Torres” (…0004, no photo, no contacts). `BENTO_FAKE_TELEGRAM_ACCOUNT=carlos` (a short name, username or user id) makes an instance's QR sign in to that account; without it, the QR signs in to Ana. Each instance is a separate authorization of its account (visible to that account's other instances like Telegram sessions).
- Each account has its own chats, Saved Messages, folders, and mute/archive state. Channels have members (creator, admins with rights, subscribers), invite links and join requests, checked the way Telegram checks them.
- `BENTO_SPACES_ENABLED=true` turns shared spaces on in the engine (off by default, environment only, no effect with `STORAGE_BACKEND=local`). There are no routes, CLI commands or screens for them yet ([contract](../api/shared-spaces-contract.md)).
- QR sign-in approves itself after about 2 seconds. Set `BENTO_FAKE_TELEGRAM_MANUAL_LOGIN=1` to approve by hand instead:

  ```sh
  curl -X POST -H 'X-Bento-Client: web' http://127.0.0.1:8000/api/dev/fake-telegram/approve-login
  ```

  It approves every pending QR with the phone of the account that asked for it.

- Phone sign-in accepts the code `12345`; a seeded number signs in to that person's account. With `BENTO_FAKE_TELEGRAM_2FA=1` the account also asks for the password `bento-demo`.
- Saved Messages, a chat with Carlos and the Familia group with a few generated media items, for the import and share flows.

## Run two instances

Prerequisites: the engine binaries and the web dependencies (`make engine-build`, which builds
`apps/engine/target/debug/bento-sidecar`, and `npm --prefix apps/web ci`). Run every command from the repository root.
Environment variables take precedence over the root `.env`.

Export these in every terminal below (they are shared by both instances):

```sh
export STORAGE_BACKEND=fake
export ENVIRONMENT=local
export BENTO_FAKE_TELEGRAM_DIR="$PWD/data/dev/fake-telegram"
export PATH="$PWD/apps/engine/target/debug:$PATH"
```

**Device A** (API on port 8000, UI on 5173), one terminal per process. `bento-sidecar api` serves the API and runs
the worker loops in the same process:

```sh
export DATA_DIR="$PWD/data/dev/device-a" API_PORT=8000
bento-sidecar api --migrate
```

```sh
VITE_API_BASE_URL=http://127.0.0.1:8000/api npm --prefix apps/web run dev -- --port 5173 --strictPort
```

**Device B** (API on port 8001, UI on 5174), the same with its own data directory:

```sh
export DATA_DIR="$PWD/data/dev/device-b" API_PORT=8001 WEB_PORT=5174
bento-sidecar api --migrate
```

```sh
VITE_API_BASE_URL=http://127.0.0.1:8001/api npm --prefix apps/web run dev -- --port 5174 --strictPort
```

Each instance needs its own `DATA_DIR` (database, cache and key store) and its own API port; only `BENTO_FAKE_TELEGRAM_DIR` is shared. In headless mode each instance generates its device wrapping key in `<DATA_DIR>/secure/wrapping.key` unless you set `BENTO_DEVICE_WRAPPING_KEY`; never export the same wrapping key for both.

> **Browser origin.** Each API accepts cross-origin requests only from its own UI, `http://127.0.0.1:$WEB_PORT` and `http://localhost:$WEB_PORT` (default 5173). That is why device B’s API runs with `WEB_PORT=5174`.

### Pairing through a local relay

Without `BENTO_RELAY_URL`, pairing uses the Sync-channel fallback (**Pedir acceso a mis otros dispositivos**). To exercise the relay path, run it locally and give both instances its URL:

```sh
npm --prefix apps/relay run dev               # http://127.0.0.1:8787
export BENTO_RELAY_URL=ws://127.0.0.1:8787    # in every engine terminal
```

To test the web link, also run the site preview (`npm --prefix apps/site run preview`) and set `BENTO_PUBLIC_SITE_URL=http://127.0.0.1:8788`.

### Using the desktop shell as one device

Unpackaged desktop runs forward `STORAGE_BACKEND=fake` when started with `BENTO_DEV_STORAGE_BACKEND=fake`, so one of the two devices can be the Electron app (`npm --prefix apps/desktop start`). Make sure the same `BENTO_FAKE_TELEGRAM_DIR` reaches its sidecar.

### Scripted: both devices in one command

`scripts/smoke/two_devices.ts` starts the same processes (`bento-sidecar migrate`, then `bento-sidecar api` with the worker in-process) for devices `a` and `b` under `data/dev/smoke/`, with a shared fake cloud and a local relay double (`scripts/lib/relay-double.ts`), and prints each device’s API URL and the matching Vite command (`--web` starts the Vite servers too):

```sh
bun scripts/smoke/two_devices.ts                  # fresh devices: try onboarding and pairing
bun scripts/smoke/two_devices.ts --setup paired   # a has a vault and samples, b is paired
bun scripts/smoke/two_devices.ts --web --reset    # start over and run both UIs (5173, 5174)
```

Options: `--devices 3` adds device `c` (API 8002, UI 5175), `--no-relay` forces the Sync-channel fallback, `--relay-url ws://127.0.0.1:8787` uses `wrangler dev`, `--manual-login` keeps the second device’s own QR from approving itself. Ctrl+C stops everything; state survives until `--reset`. While it runs, another terminal can simulate Telegram trouble or a forwarded file:

```sh
bun scripts/smoke/two_devices.ts fault flood_wait 90   # Activity explains waits longer than 60 s
bun scripts/smoke/two_devices.ts fault network 30      # Telegram unreachable
bun scripts/smoke/two_devices.ts fault clear
bun scripts/smoke/two_devices.ts inbox ~/Pictures/foto.jpg
```

### Scripted: two people

`scripts/smoke/two_people.ts` (`make two-people`) starts one instance per person, `ana` and `carlos`, under `data/dev/smoke-people/<person>/laptop`, on one shared fake cloud and without a relay. Each instance runs with `BENTO_FAKE_TELEGRAM_ACCOUNT=<person>`; the script prints each person's account, API URL and Vite command:

```sh
bun scripts/smoke/two_people.ts                     # ana (API 8000) and carlos (8001), signed out
bun scripts/smoke/two_people.ts --setup vaults      # each signs in and creates a personal vault
bun scripts/smoke/two_people.ts --people 4 --web    # also beto and dani, with their UIs
bun scripts/smoke/two_people.ts people              # accounts and the channels each is in
```

Other options: `--setup signed-in`, `--reset`, `--api-port`, `--web-port`; `fault` works as in `two_devices.ts`. To run two people by hand, follow the steps above and add `export BENTO_FAKE_TELEGRAM_ACCOUNT=carlos` to device B's terminals.

## A journey to try

1. On A: **Empezar** → the QR approves itself → Bento creates the vault and shows the recovery code.
2. Upload a few files on A.
3. On A: Ajustes › Dispositivos › **Añadir dispositivo**. On B: **Ya uso Bento en otro dispositivo** → type the code → compare the emojis → **Añadir** on A. B downloads the library.
4. Rename, move and delete on one device; watch the other converge.
5. Remove B from A: A rotates the keys and shows a new recovery code.
6. Wipe `data/dev/device-b`, start B again and recover it with **No tengo el otro dispositivo** and the new code.
7. Inspect what “Telegram” stored under `data/dev/fake-telegram`: only ciphertext, random part names and the plaintext vault header.

## Reset

Stop every process and delete `data/dev/` (it is inside the git-ignored `data/` directory).

## Automated tests

The fake cloud has its own contract and multi-session tests in `apps/engine/crates/bento-adapters/tests/t3_fake_telegram_a`
(and `_b`). The critical journeys 20–29 of [critical-journeys.md](../testing/critical-journeys.md) run end to end in
`apps/engine/crates/bento-cli/tests/e2e_journeys.rs` and `e2e_fallback.rs`: a real `bento-sidecar` process per
device (API with the in-process worker), one shared fake cloud and the relay double, driven over HTTP only. They are
slow, so `cargo test` skips them (`#[ignore]`); run them with:

```sh
cargo test --manifest-path apps/engine/Cargo.toml -p bento-cli --test e2e_journeys --test e2e_fallback -- --ignored
```

In the harness (`crates/bento-cli/tests/e2e_support`), `world.device("a", …)` is a device of Ana;
`world.person_device("carlos", "laptop")` is a device named `carlos-laptop` that signs in to Carlos's account (names
that are not seeded are added to the cloud). Each device writes its engine log to `<root>/logs/api.log`.
`e2e_two_people.rs` (two people signing in to their own accounts), `e2e_spaces.rs` and `spaces_journeys.rs` (shared
spaces; see [which test covers each journey](../testing/critical-journeys.md#shared-space-journeys)) run by default.
