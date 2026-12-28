# Open Bento as a network drive

With `bento serve webdav` your Bento library shows up in your computer's file manager like a network drive: browse
your folders and photos, open files and copy them out, without downloading everything first. It also works with
[rclone](https://rclone.org) and any other app that speaks WebDAV.

Español: [Abrir Bento como unidad de red](../es/unidad-de-red.md).

The drive is **read-only**: you can open and copy, but nothing can be changed, moved or deleted through it, so a file
manager or a sync tool can never damage your library. To add or change things use the app or the
[`bento` commands](cli.md).

## Start it

You need the [`bento` command](cli.md) on a computer where Bento is set up. Run:

```sh
bento serve webdav
```

It prints the address (`http://127.0.0.1:8765/`) and how to connect, and keeps running until you press **Ctrl+C**.
Your files are decrypted on this computer, as always; the drive only exists while the command runs.

Inside you will find two folders:

- **Files**: your drive, with the same folders as in the app.
- **Photos**: your photos and videos by year and month of capture (`Photos/2024/05`).

Options:

| Option | What it does |
|---|---|
| `--port 9000` | Use another port (the default is 8765; `0` picks a free one). |
| `--space Family` | Show a [shared space](shared-spaces.md) instead of your own library. |
| `--bind 0.0.0.0 --allow-remote` | Let other devices on your network connect (see below). |

## Windows

1. Open **File Explorer**, right-click **This PC** and choose **Map network drive**.
2. In **Folder** type `\\localhost@8765\DavWWWRoot` (or `http://localhost:8765/`) and click **Finish**.

The drive appears under **This PC**. If Windows says it cannot reach the folder, check that the **WebClient** service
is running (Services ▸ WebClient ▸ Start). Windows refuses to open files bigger than 50 MB through a network drive
unless you raise that limit: in the registry key
`HKEY_LOCAL_MACHINE\SYSTEM\CurrentControlSet\Services\WebClient\Parameters` set `FileSizeLimitInBytes` to
`4294967295` and restart the WebClient service. rclone has no such limit.

## macOS

1. In **Finder** choose **Go ▸ Connect to Server…** (⌘K).
2. Type `http://localhost:8765/` and click **Connect**. If it asks, choose **Guest**.

The drive appears in the Finder sidebar under **Locations**, marked as read-only.

## Linux

- **GNOME Files**: **Other Locations**, then type `dav://localhost:8765/` in **Connect to Server**.
- **KDE Dolphin**: type `webdav://localhost:8765/` in the address bar.
- From the terminal: `gio mount dav://localhost:8765/`, or `davfs2` if you prefer a mount point.

## rclone

Use it directly, without a config file:

```sh
rclone lsf --webdav-url http://127.0.0.1:8765/ :webdav:Files
rclone copy --webdav-url http://127.0.0.1:8765/ :webdav:Photos/2024 ~/Pictures/2024
```

Or save it as a remote once and use `bento:` afterwards:

```sh
rclone config create bento webdav url=http://127.0.0.1:8765/ vendor=other
rclone copy bento:Files/Documents ~/Documents-backup
```

## From another device on your network

By default only this computer can connect. To open the drive from another device (a laptop, a TV box), start it with:

```sh
bento serve webdav --bind 0.0.0.0 --allow-remote
```

Bento then asks for a user name (`bento`) and a password generated for this run, shown once when it starts. Connect
with this computer's network address instead of `localhost`, for example `http://192.168.1.20:8765/`. The connection is
plain HTTP, so the password and your files travel without encryption on your network: do this only on a network you
trust, and stop the server when you are done. With rclone add `--webdav-user bento --webdav-pass "$(rclone obscure
PASSWORD)"`. Windows only sends passwords over plain HTTP after changing `BasicAuthLevel` to `2` in the WebClient
registry key above.

## Good to know

- If two items in a folder have the same name, the drive shows the newer one as `name (2).ext`.
- New uploads appear within a few seconds; refresh the folder in your file manager.
- Files that only live in your Telegram are fetched when you open them, so the first open of a big video can take a
  moment.
- Writing through the drive (dropping files in, renaming) is planned for a later version.
