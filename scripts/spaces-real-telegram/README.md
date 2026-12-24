# Shared spaces on real Telegram: the manual pass

A maintainer runs this once, by hand, to close [Stage 40](../../docs/design/shared-spaces.md#stage-40-integration-gate)
(journeys S1, S2, S4 and S10) and to answer what [Stage 31](../../docs/design/shared-spaces.md#stage-31-real-telegram-spike-gate)
left open. It drives real engines through their HTTP API and writes a report. CI never runs it against Telegram: only
its dry mode, on the fake cloud.

## Have at hand

- **Two or three secondary Telegram accounts that never had a Bento library**, each open on a phone that can scan a QR.
  The script calls them Ana (organizes), Carlos, and Beto (optional). Never use your own account. With Beto, S4 also shows
  that a third member goes on, and leaving a space is measured.
- For each account with two-step verification, its password in a file only you can read
  (`install -m 600 /dev/null carlos.txt`, then write it with an editor).
- The Telegram application of Bento: `BENTO_TELEGRAM_API_ID` and `BENTO_TELEGRAM_API_HASH`
  ([where they come from](../../docs/dev/telegram-credentials.md)). An engine built by GitHub Actions has none inside; it
  reads them from its environment. Export both, or pass a `chmod 600` file with the two lines as `--telegram-env`.
- [Bun](https://bun.sh), `gh`, `libheif` (Linux), about 2 GB of free memory and 1 GB of disk.

**Time:** about 10 minutes of yours to sign in, then 30 to 45 minutes alone (a removed device believes it only after ten
minutes), then 5 minutes to clean up. These are estimates: it has not run on real Telegram yet. If Telegram asks for a
wait of over 15 minutes the script stops and says when to come back.

## 1. Get an engine

On Linux x64, from a run of the last day (the artifacts last one day). Use directories on disk, not `/tmp`, which is often
memory, and keep them out of the repository:

```sh
mkdir -p ~/bento-spaces-test/engine
gh run list --workflow android-journeys.yml --status success --limit 3
gh run download <run-id> --name android-journey-host-engine --dir ~/bento-spaces-test/engine
chmod +x ~/bento-spaces-test/engine/bento-sidecar
export BENTO_ENGINE_BIN_DIR=~/bento-spaces-test/engine
```

If there is no recent one, `gh workflow run web-spaces-screens.yml -f part=real-telegram-dry-run` builds it faster and
proves this script on it; its artifact is `spaces-screens-engine`. Check that the run is of the commit you want to test.
On another system, build `bento-sidecar` from `apps/engine` there.

## 2. Sign in

```sh
bun scripts/spaces-real-telegram/run.ts signin --root ~/bento-spaces-test/devices --yes-these-are-test-accounts \
  --beto --password-file carlos=$HOME/bento-spaces-test/carlos.txt
```

Leave out `--beto` with two accounts, and `--password-file` without two-step verification. For each device it prints the
path of an HTML page: open it and scan the QR in Telegram › Settings › Devices with the phone it names. The page renews
itself. Carlos scans twice, once per device. Anyone who sees the QR could sign in with it, so do not share the screen.

It refuses, and signs out, an account that has a Bento library already, the same account for two people, and another
account on Carlos's second device. It refuses a `--root` where Bento keeps your data.

## 3. Run

```sh
bun scripts/spaces-real-telegram/run.ts run --root ~/bento-spaces-test/devices --yes-these-are-test-accounts
```

Leave the computer awake and online. If something fails or you stop it (Ctrl+C), run the same command again: what passed
is not repeated. `status --root …` shows how far it got and every answer. Do not use Bento or touch the `Bento` channels
with those accounts meanwhile.

The report is in `<root>/report/`. **Read it**, then copy it to `docs/research/measurements/`, put its results in the tables
of Stage 31 and link it from Stage 40.

## 4. Clean up

```sh
bun scripts/spaces-real-telegram/run.ts cleanup --root ~/bento-spaces-test/devices
```

It deletes the test spaces with their channels and signs every device out. It needs the Telegram application too. Bento
cannot delete a vault, so it lists what to delete by hand in each account, in Archived chats: `Bento · Archivos`,
`Bento · Sync`, `Bento · Bandeja`, and the chat folder `Bento`. If a title is there twice, stop: one is not of this test. Then
delete `~/bento-spaces-test`, with the passwords and the keys of the test vaults in it.

Clean up before you throw the directory away: without it nothing can delete the spaces but Telegram itself.

## What it does

| Step | What happens |
|---|---|
| `vaults` | A vault for each person |
| `S1` | Ana creates a space, shares two pictures, cancels one link (Carlos tries it), invites and admits Carlos; pictures both ways, 20 MB from Carlos |
| `S2` | Carlos's second device is paired and fills in by itself |
| `S10` | The guest is admitted while off; Ana goes offline; the guest introduces itself alone; Ana comes back and gives the keys |
| `S4` | Ana removes Carlos; he cannot download any more; both his devices lose the space; the others go on |
| `rejoin` | In a second space: Carlos is admitted while off, taken out with a ban that is lifted at once, and asks again |
| `leave` | Three accounts only: Carlos leaves the second space |
| `delete` | Ana deletes a space while a member looks |

With two accounts `rejoin` goes before `S10`, whose guest is Carlos.

It never prints or reports a link, phone, user id, name, session, recovery code or emoji. The engines' own logs stay in
`--root`. What it cannot measure is `NOT MEASURED` in the report, with the reason.

## Dry mode

`--fake` runs the same steps on the fake Telegram cloud, without accounts or credentials. In GitHub Actions, with two and
with three accounts:

```sh
gh workflow run web-spaces-screens.yml -f part=real-telegram-dry-run
```

It proves the script, not Telegram. The fake cloud has no two-step verification for a QR, so only the unit tests cover
the password file (`cd scripts && bun test spaces-real-telegram`).
