# Settings, data, backups and recovery

**English** · [Español](settings-recovery.md)

## Settings

Settings is organized into six sections:

- **General:** language, open at sign-in, stay in the background, theme (light, dark or system) and updates.
- **Account and cloud:** Telegram account (sign out), cloud usage and recovery kit (verify or generate a new code).
- **Devices:** the device list, including “this device,” rename, remove and add.
- **Backup:** folders, pause, pause on battery and speed limit.
- **Smart search:** text recognition and search by meaning, each with its own switch.
- **Advanced:** storage (local or Telegram), data location, performance, part size, relay, export diagnostics and reset section.

In Advanced settings, each field says whether it requires restarting processing, services or the app. **Save changes**
validates the full draft; **Save and restart** applies the smallest necessary change and confirms the new revision. If
the health check fails, Bento automatically restores the last valid revision.

Secrets are never returned to the renderer or API in plain text. The Telegram session, cloud keys and device identity
are encrypted in `secure/` inside the data directory, using a device key protected by `safeStorage` and the system
secure store. Exporting settings and copying diagnostics excludes secrets.

Related user guides: [Add a device](../user/en/add-a-device.md), [Recovery kit](../user/en/recovery-kit.md),
[Automatic backup](../user/en/automatic-backup.md) and [Trash and storage on your computer](../user/en/trash-and-storage.md).

## Locations and logs

Exact locations depend on the system and user. Use **Settings → Advanced → Open logs** rather than guessing paths. The
main log is `desktop.jsonl` in Electron’s log directory; it rotates after about 5 MiB and keeps one previous
generation. Launch tokens, passwords and known secrets are redacted.

Installed binaries and resources are read-only. The SQLite database, cache, encrypted store and configuration live
under the user/data directories. Bento must never write configuration inside `resources` or `app.asar`.

## Backups

**With Telegram**, your library already has an encrypted copy in your account and on your other devices. The
[recovery kit](../user/en/recovery-kit.md) protects access: keep it somewhere other than your devices. You do not need
to copy the data directory.

- To use Bento on another computer, [add it with a code](../user/en/add-a-device.md). **Do not copy one computer’s
  data directory to another** to clone it: it contains that computer’s identity and session, and two computers with
  the same identity confuse synchronization.
- To recover everything on a new computer when you have no other device, use your Telegram account and recovery kit.

**In local mode** (without Telegram), the data directory is the only copy:

1. Quit Bento (**Quit** from the icon) and wait for its process to exit so the engine releases SQLite.
2. Copy the complete data directory to a protected destination.
3. Check the copy’s size and date, and make sure you can read it, before updating or moving data.

To restore a local backup, install the same version or a later compatible version, quit Bento, restore the complete
directory and select it as the data location. Never partially combine two active databases.

## Update, reinstall and uninstall

Bento checks for updates at startup and every 6 hours, downloads and verifies them in the background, and installs
them only when you choose **Restart to update** (on Linux, Bento gives you the verified installer). An update replaces
the executable package and preserves user data/the data directory.

Uninstalling deliberately preserves data to avoid data loss. It also does not sign out that computer’s Telegram
session: if you stop using it, [remove it from another device](../user/en/add-a-device.md#remove-a-device) to close its
session and change the keys. To delete local data, first confirm its location in Settings, quit Bento, and delete only
that explicit path. Deleting local data does not delete your Telegram cloud.

Downloaded models and the cache can take up space. Clearing them should not be mistaken for deleting the library.

## Recovery

If startup fails, the recovery window shows a safe diagnostic. Try these steps in order:

1. Reopen Bento once and check free space and permissions for the data folder.
2. Check the end of `desktop.jsonl`; share only the redacted error/code, never files from `secure/`, `.env` or the
   data directory.
3. Revert the last change from Settings if the screen is still available. Three rapid crashes stop the loop and leave
   Bento in recovery mode.
4. Reinstall the same version to repair binaries. Reinstallation should not require deleting data.
5. With Telegram, if the data directory is damaged, you can start with a new one: choose **I already use Bento on
   another device** and add the computer with a code or recovery kit. Then remove the old entry for that computer
   from Settings › Devices.
6. In local mode, restore the complete backup of the data directory.

Do not edit `bootstrap.json`, `secrets.json`, `secure/` or SQLite while Bento is open.

## Telegram on desktop

Bento connects directly to your Telegram account from local processes; it does not need bots, the Telegram Bot API
server or any other service. Learn more in [Set up Telegram in Bento](../user/en/connect-telegram.md).
