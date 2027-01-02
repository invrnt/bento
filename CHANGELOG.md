# Changelog

All notable changes to Bento are documented here. The format follows
[Keep a Changelog 1.1.0](https://keepachangelog.com/en/1.1.0/) and Bento uses
[Semantic Versioning 2.0.0](https://semver.org/spec/v2.0.0.html): one product version (the `VERSION`
file) shared by the desktop app, the `bento` CLI, the backend and the Android app. See
[docs/dev/releasing.md](docs/dev/releasing.md) for how versions and releases are made.

How to add an entry: in the same pull request as the change, add one line under `## [Unreleased]` in
the matching category (Added, Changed, Deprecated, Removed, Fixed, Security). Write it for the people
who use Bento, start it with the component in bold (**Desktop**, **Android**, **CLI**, **Backend**,
**Sync**, **Relay**, **Site**) and leave out internal refactors, tests and tooling unless they change
how Bento is built or verified. At release time `bento-release version bump` (or `changelog cut`)
turns `[Unreleased]` into the dated release section.

## [Unreleased]

## [0.11.0] - 2027-01-02

### Added

- **Desktop, Android, Site**: share a video or a whole album with a public link, not only single photos. Videos go in
  720p (up to about 20 minutes) and albums hold up to 50 photos and videos; the page shows them in a grid with a
  viewer. Links still expire after 1 or 7 days, and every copy leaves the server at most a day later.
- **Desktop, Android**: People is now **People and pets**: Bento also finds the cats and dogs in your photos, groups them
  by animal and lets you name them. When it is not sure, it asks ("Is this Luna?") and you answer with one tap. Like
  faces, this happens on your computer and the phone shows the result.

### Fixed

- **Desktop, CLI**: If the Bento engine crashes, the smart search server (about 1 GB of memory) no longer keeps running
  in the background. Linux and Windows stop it with the engine; on macOS the next start of Bento stops it.
- **Desktop, Android, CLI**: When the connection to Telegram dies because the computer slept or changed network, Bento
  opens a new one: seconds after waking up, and in about a minute otherwise. Before, photos could take more than 15
  minutes to open or sync.
- **Desktop**: The photo editor no longer waits forever for an original: it offers to try again or to edit the preview.

## [0.10.1] - 2027-01-01

### Fixed

- **Desktop, CLI**: Bento no longer stops over and over ("Bento needs to restart") when it starts looking for people in
  your photos. Every attempt crashed the engine, so no faces were found on computers.

## [0.10.0] - 2027-01-01

### Added

- **Android**: Public links from the photo viewer (⋮ › Create public link…): pick size and expiry, then share or
  copy the link. Your links are in Settings › General, where you can copy or delete them.
- **Desktop, Site**: Public links. Share a photo with anyone, even without Telegram or Bento: **Create public link…**
  encrypts it on your computer, uploads only the ciphertext and gives you a link that lasts 1 or 7 days, with the key
  after the `#` so nobody else, Bento included, can see the photo. The recipient opens it in any browser. Your links
  are listed in Settings › General, where you can copy or delete them.

### Fixed

- **Android**: Account and activity shows failed uploads as one notice with "Retry all" instead of one identical
  notice per file, and does the same for Inbox items and shares that didn't make it in.
- **Android**: The backup notification no longer stays up, frozen on its last numbers, after the backup finished
  (it waited for video copies that only run while charging). While the backup waits for battery, Wi-Fi or a cooler
  phone, it says so.
- **Android, Desktop**: Initials of names that start with an emoji or a decorative letter no longer show a broken
  character in Settings.
- **Desktop**: on Linux, a folder install (`install.sh`) updated itself only once: the next update failed with
  `updates_install_failed` because the previous version's folder could not be deleted. If yours is stuck, delete
  `~/.local/opt/bento.old` and `~/.local/opt/bento.update` (or run `install.sh` again) and press **Try again**.

## [0.9.0] - 2026-12-30

### Added

- **Desktop**: People. Bento finds the faces in your photos on your computer and groups them by person, so you can
  name them, merge two that are the same person, hide someone, and say "not this person" on a photo. On by default;
  Settings › People turns it off and deletes that data. It needs the new `faces` addon, which Bento installs by itself.
- **Android**: Collections › People shows the people your computer found, and lets you name, merge, hide and correct
  them. The phone does not analyze photos itself.
- **Sync**: likes and comments on the photos and files of a shared space, end-to-end encrypted like everything else
  in it. The viewer on desktop, web and Android shows `Me gusta` and the comments; members on older versions are
  named until they update, and their Bento keeps working.
- **Desktop**: try Bento without an account from the welcome screen. Until backup is on, a "No backup" card in the
  sidebar and a banner in Photos say how many files exist only on this computer, and **Turn on backup** connects
  Telegram in one step (QR or phone number) and uploads everything already there.
- **Android**: the same "Try without an account" path, with a first Photos card that turns on Telegram backup with
  the phone number and code.
- **Android**: search by meaning. Settings › Search downloads the same model as the desktop (310 MB, only when you
  turn it on) and finds photos and documents by what they are about, using what Bento on your computer described. Your
  search stays on the phone. It needs a phone with 6 GB of memory or more.

### Changed

- **Desktop**, **Android**: the welcome screen recommends starting with Telegram backup; the local-only choice is now
  a visible second button instead of a small link.

### Security

- **Desktop**, **Android**, **CLI**: a new recovery kit now also changes your cloud's keys and your keys in your
  shared spaces, as removing a device does, and hands them to your other devices. A copy of the old kit can no longer
  open anything added after it was replaced ([#153](https://github.com/invrnt/bento/issues/153)).

## [0.8.1] - 2026-12-28

### Fixed

- **Android**: Bento 0.8.0 closed by itself a few seconds after opening, once it made its first secure connection
  (usage statistics, or the phone sign-in mailbox). The engine now checks HTTPS certificates against the roots Bento
  ships with, as the relay connection already did.

## [0.8.0] - 2026-12-28

Includes everything from 0.7.0 and 0.7.1, which were tagged but never published.

### Added

- **Desktop**, **Android**, **CLI**: approve a new device from your phone. On the new device choose "Sign in with my
  phone"; your phone or another device asks "Are you signing in to Bento?" and you type the two-digit number the new
  device shows (Android asks for the fingerprint or screen lock first). After a wrong number or "It wasn't me", that
  device ignores phone sign-ins for 15 minutes; codes and QR keep working. Devices with an older Bento still confirm
  with emojis.
- **Desktop**, **Android**, **Relay**: the new computer asks only for your Telegram number, and your phone gets the
  request as a push (UnifiedPush, or Firebase Cloud Messaging). The relay keeps each request encrypted for 10 minutes
  in a mailbox shared by many numbers.
- **Desktop**, **Android**, **Backend**: edit photos. Press Edit (or `E` on desktop) in the viewer to crop, rotate and
  flip, and to add arrows, lines, boxes, ellipses, freehand, highlighter, text and numbered markers, or to hide
  something with a solid block or pixelation. Everything stays movable with undo until you save. Bento saves a copy
  next to the original, encrypted like any other photo; the original never changes.
- **Desktop**: play an album, Favoritos, a memory or the photos you are viewing as a full-screen slideshow, with
  a crossfade, 3, 5 or 10 seconds per photo, shuffle, and Space, arrow keys and Esc to control it.
- **Desktop**: Photos › Clean up ("Limpieza") suggests what could go to the trash: near-identical photos (bursts,
  re-sends) with the best one kept, screenshots older than a month and your largest videos. You review the thumbnails,
  see how much space you'd free and move your choice to the Bento trash, where it can still be restored. Favorites are
  never suggested.
- **CLI**: `bento serve webdav` opens your library as a read-only network drive in Windows Explorer, macOS Finder,
  Linux file managers and rclone: `Files` mirrors your drive and `Photos` lists your photos by year and month. It
  listens only on this computer unless you add `--allow-remote`, which requires a generated password.
- **Backend**: Bento now sends pseudonymous usage statistics: once a day, how many times each feature was used, and
  once a week, rough ranges of library and shared space sizes. They never include files, names, searches, paths or
  your Telegram account, and they start right after you update. Turn them off in Settings (desktop: General, Android:
  About), with `bento telemetry off` or with `DO_NOT_TRACK=1`. Every field is listed in
  [usage statistics](docs/user/en/telemetry.md), and the app shows exactly what it sent.
- **CLI**: a skill that teaches Claude Code, Codex and other AI assistants to use Bento: `npx skills add invrnt/bento`.
- **Site**: a 22-second demo video on the home page, with Spanish subtitles, at `bentocloud.app/#demo`.
- **Site**: a release notes page, in Spanish and English, that draws each version of this changelog as a bento box.
- **Site**: two new pages, in Spanish and English: when Bento is a good alternative to Google Photos (and when it is
  not), and how to import a Google Takeout.

### Changed

- **Desktop**: a new look, Laca: the app sits in a dark lacquer frame like the Bento box, main buttons are ink instead
  of blue, dark mode is a warm night, and screens are quieter (no standing hints or indexing badges outside Activity).
  The theme switch moved to Settings.
- **Android**: the navigation bar and the side rail take the Laca look: ink on a lacquer frame.
- **Android**: the QR scanner no longer needs Google Play services: Bento reads the codes itself, on any phone.

### Fixed

- **Desktop**: the device list names Android phones as phones.
- **Desktop**: albums show their cover, or their first photo, instead of an empty tile.
- **Android**: on phones without Google Play services, or with an outdated one, photos no longer fail while Bento tries
  to read their text. Settings › Search says it is not available and why, and the Scan document shortcut explains it
  before opening Bento.
- **Backend**: a favorite, a new name, a move to the trash or any other change made to a photo while Bento was reading
  its text, creating its thumbnail or preparing it for smart search is no longer undone when that work ends, and a photo
  deleted for good meanwhile no longer comes back.
- **Backend**: when a photo you edited on your phone replaces the backed-up one, Bento no longer brings back an older
  copy of either version: a thumbnail, text or smart search result that finished meanwhile, or a favorite or move made
  at the same moment, is kept, and a version deleted for good meanwhile does not come back.

### Security

- **CLI**: on computers without a system keychain, protect this device's key with a passphrase (`bento key protect`
  or `bento setup --passphrase`), so a copy of the data folder no longer opens your Bento and your Telegram. Bento
  asks for it when it starts; `bento setup` and `bento doctor` now warn when the key sits unprotected next to the
  data ([#155](https://github.com/invrnt/bento/issues/155)).
- **Desktop**, **Android**, **CLI**: confirming a saved recovery kit now hides the code and asks for all of it back,
  and Bento checks that it opens your cloud. Before, only the last group was asked, so a kit copied with a mistake
  could pass and fail on the day it was needed ([#154](https://github.com/invrnt/bento/issues/154)).

## [0.6.0] - 2026-12-26

### Added

- **Backend**: sending a file through Telegram again, to any chat, is instant: Telegram reuses the copy from the first
  send (or the message an imported file came from) with nothing uploaded. Videos arrive as videos that play in the
  chat, and a video with a lighter 720p copy can send that instead.
- **Web, Android**: Activity follows the first send of a file to Telegram, with its progress, and keeps a failed send in
  view for a few minutes after the dialog closes.
- **Desktop**, **Android**, **CLI**: shared spaces (beta), a second library next to yours for your family or a small group.
  Everyone in it, each with their own Bento and their own Telegram account, sees the same photos, folders and albums
  and can add to them. Your own library stays only yours. Up to 4 shared spaces per person and 10 people in each.
  - Create one from the space switcher and invite people with a link or a QR code. You let each person in, and both can
    compare ten emojis to check that nobody got in between.
  - Copy or move photos, files and folders between spaces, with progress and undo, and choose which space each backup
    folder saves to. On Android, also where each share goes.
  - See who added each thing and what is new, with a notification at most once a day per person.
  - The trash is shared: anyone can restore, and only who added something, or the organizer, can delete it forever.
  - They come back with your recovery kit and appear by themselves on every device you add. The organizer can remove
    people or delete the space, and the others can leave.
  - In the CLI, `bento spaces …` does all of this, and `--space` lists, searches, uploads, organizes and backs up in one.
    Without `--space` everything works as before.
  - What you add is encrypted with keys that only the people of the space have, and every change is signed by whoever
    made it.
  - They are in beta: they have been tested against a simulated Telegram, not yet between real accounts. Also keep what
    you don't want to lose somewhere else.

### Fixed

- **Android**: sending a long video through Telegram no longer fails after 30 seconds (and no longer restarts the
  engine): the app waits for the upload, says it is on its way, and tells you when it was sent instantly.
- **Desktop**: submenus of the right-click menu are no longer cut, closing a dialog opened from that menu goes back to
  the item it was opened on, the trash shows the whole date, and settings cards no longer squeeze their title.
- **Sync**: a Sync message deleted from the Telegram channel no longer stops synchronization; it is skipped.
- **Backend**: one item that cannot be deleted no longer stops the trash from being emptied, and one file with a broken
  date no longer hides the photo timeline.
- **Android**: turning on photo backup right after opening its screen no longer asks for access you already gave.
- **Desktop**, **CLI**: on Windows, Bento now uses the computer's time zone. New photos and videos without their own time
  zone get the right time and day, and what is new in shared spaces is grouped by your day; before, both used UTC.

### Security

- **Sync**: ids, sizes, dates and lists that arrive from other devices are checked before they are stored, and Bento
  reads and deletes Telegram messages of your files only in the Files channel they belong to.
- **CLI**: control characters in file, folder and people names can no longer change what the terminal shows.

## [0.5.0] - 2026-12-17

### Added

- **Desktop**, **Backend**, **CLI**: import a Google Photos library from Google Takeout (the `takeout-*.zip` files or the extracted
  folder, read in place) with its capture dates, locations, favorites and albums, skipping duplicates and the trash.
  The import runs in the background, survives a restart and can be paused, resumed or cancelled, and files that
  failed can be tried again (`bento import takeout PATH…`, `--status`, `--pause`, `--resume`, `--retry-failed`,
  `--cancel`). It pauses when the disk is full and waits when a disk with the zips is unplugged, instead of failing the
  remaining files; albums with the same name stay separate.
- **Android**: Ajustes › Respaldo › "Importar desde Google Fotos": pick the Takeout `.zip` files, see what will be
  imported, then follow, pause, resume or cancel the import (and retry the files that failed), which continues after
  the app is closed.
- **Desktop**: Linux x64 releases include a portable AppImage (`Bento-X.Y.Z-x86_64.AppImage`) that runs without
  installing, listed in the signed Linux update manifest. Where the system blocks the user namespaces Chromium's
  sandbox needs (Ubuntu 24.04 and later), it starts without that sandbox and says so; the `.deb` keeps it.

### Changed

- **Desktop**: an AppImage in a folder you can write now updates itself in place, like the install script's copy:
  Bento downloads and verifies the new AppImage, replaces the old file at the same path and restarts. Before, it only
  opened the release page.
- **Desktop**: PDFs in Quick Look now fill the window below the title bar, with the pages centered and no thumbnail sidebar, like a browser's built-in reader.

### Fixed

- **Desktop**: files under "Needs attention" can always be retried, even after Bento gave up on them;
  before, a file that had failed three times had no Retry button.
- **Desktop**: text in SVG thumbnails no longer disappears when the SVG asks for a font this computer lacks (such as
  Helvetica on Linux).
- **Android**: Collections › Documents loads again; it always showed "We couldn't load your documents."

## [0.4.9] - 2026-12-16

### Added

- **Desktop**: an option in Settings to ask where to save each download (several files ask for one folder).
- **Desktop**: zoom photos and videos in the viewer with the mouse wheel, a trackpad pinch, a double click (photos)
  or the `+` `-` `0` keys, and drag to move around while zoomed. Zoomed photos switch to the full-resolution original.

### Changed

- **Desktop**, **Android**: removing a device is much faster (the cleanup of old recovery headers no longer holds it)
  and shows each step while the keys change. Removing other devices at the same time is now an optional list,
  opened on its own only when a device is unreviewed, with shorter explanations.

### Fixed

- **Desktop**: "Download" now saves files, one or several, to your Downloads folder and shows their progress in a
  panel where you can cancel them or open their folder. Before, the button did nothing.
- **Desktop**: PDFs open in the viewer again instead of showing a blank page.
- **Desktop**, **Backend**: SVG images get a thumbnail and a preview, and their text is found by OCR, instead of
  showing up under "Needs attention" after upload. Retry those items to process them again.

## [0.4.8] - 2026-12-16

Tagged but never published: its changes shipped in 0.4.9.

### Changed

- **Desktop**, **Android**: removing a device is much faster (the cleanup of old recovery headers no longer holds it)
  and shows each step while the keys change. Removing other devices at the same time is now an optional list,
  opened on its own only when a device is unreviewed, with shorter explanations.

## [0.4.7] - 2026-12-15

### Added

- **Desktop**: when Bento opens and a new version is out, a dialog installs it with one click: it downloads, verifies
  and installs the update, then restarts. An update found while you are using Bento downloads in the background and
  leaves a notice that stays until you install it.
- **Android**: when Bento opens and a new version is out, a dialog installs it with one tap: it downloads, verifies
  and hands the APK to Android's installer, carrying on by itself after you allow Bento to install apps.
- **CLI**: `bento upgrade` (and `bento update`) shows a progress bar while it downloads, and on a `.deb` install it now
  downloads, verifies and installs the package with `sudo apt` instead of printing the command.

### Fixed

- **Desktop**: on Linux the updater now installs the update itself. It used to download the `.deb` on every
  distribution and open it, which on Arch and Omarchy ended up in the browser. Installs from the install script are
  replaced in place, `.deb` installs go through `pkexec apt-get`, and installs owned by another package manager (AUR,
  AppImage, Flatpak, Snap) open the release page instead.

## [0.4.6] - 2026-12-14

### Added

- **CLI**: `bento upgrade` (also `bento update`) updates the CLI to the latest release with the same checks as the
  install script, and `bento upgrade --check` only says whether a newer version exists. On Windows the update finishes
  in a new PowerShell window; with the `.deb` package it shows the `apt` command to run.

### Changed

- **Desktop**: search results now look and work like Drive: the same grid or list with the view switch, right-click
  menu (open, open file location, share, download and the rest), and a click opens the same preview. Searching from
  Photos shows the matching photos in the Photos grid and opens them in the photo viewer. There is a single search
  box, in the top bar, and the relevance percentage, the "Indexed" and type labels and the "Folder ID" filter are
  gone.

### Fixed

- **Backend**: fixed a fast upload connection failure that could affect every file on some Telegram sessions
  when Bento misread a short reply during connection setup.

- **Backend**: persistent storage and network errors now stop after eight upload attempts and offer a manual retry
  in Activity. Rescheduled uploads no longer inflate completed bytes or file counts.

- **Desktop**, **Backend**: searching for a folder by its name now finds it, first in the results, and you can open
  it from there. Before, folders were pushed out of the results by the files that matched, and only the most recent
  folders were considered at all.

- **Desktop**: in Drive and the Trash, Shift-clicking a checkbox now selects every item from the last checkbox you
  clicked to this one, in the order shown, instead of only the one clicked. Shift-clicking an item also starts the
  range from that last checkbox.
- **Android**: removing a device no longer hides the Remove button once your other devices load: the sheet
  scrolls, and its title shows once.

## [0.4.5] - 2026-12-14

### Fixed

- **Backend**: uploading several large files no longer loops without finishing. When Telegram asks Bento to slow
  down (it limits upload speed, more for accounts without Premium), Bento now pauses and sends fewer pieces at once
  instead of uploading the whole file again, and a wait while posting a finished file retries only the post. 0.4.4
  was withdrawn because of this.

## [0.4.4] - 2026-12-14

### Changed

- **Backend**: uploads to Telegram are much faster on fast connections. Bento sends up to three files at once
  (Settings → Simultaneous transfers, now 3 by default) over dedicated zero-gzip, `TCP_NODELAY` upload connections
  (8 on desktop/CLI, 4 on Android) that leave the main connection free, load-balance parts dynamically with fast
  failover and 45 s stall timeouts, skip redundant full-file hashing on fresh uploads, and stream multi-part slices
  without copying them to disk. Downloads of originals also run three at a time (#261).

### Fixed

- **Desktop**, **CLI**, **Android**: light videos (such as compressed 1080p lectures or screencasts under 600 KB/s)
  are no longer transcoded into 720p playback copies only to be discarded as larger than the original, which used to
  stall the queue for minutes per video on slow CPUs (#261).

## [0.4.3] - 2026-12-13

### Fixed

- **Android**: Bento no longer keeps growing when the phone stops it in the middle of an upload or download. The
  temporary copies such a transfer leaves behind (12 GB on one phone) are deleted when Bento starts and once a day
  (#259).
- **Desktop**: downloading a smart search model starts right away instead of waiting behind the light video copies,
  and Settings › Smart search shows "Starting the download…" and then the speed and time left (#258).

## [0.4.2] - 2026-12-13

### Added

- **Desktop**, **Android**: videos watched on another device start at once and no longer stall. Like Google Photos,
  Bento plays a light 720p copy of each phone video; the phone makes it while it charges, including for the videos it
  already backed up, and the computer makes one with ffmpeg when it is installed. Downloads, sharing and "save" still
  use the original. Copies take about a fifth of the space of the originals in your Telegram (#247).
- **Desktop**, **Android**: search results have an "Open file location" action (right-click or `…` in Drive and
  Documents, long press in Android's Search). It opens the folder that holds the file or folder and selects it there,
  like a file manager (#248).
- **Android**: the diagnostic report lists how much space each of Bento's own folders uses (#247).

### Changed

- **Sync**: update every device to this version. Devices on 0.3 or older cannot permanently delete videos that have a
  light copy until they update (#247).
- **Android**: photos and videos shared to Bento from the gallery now go straight to Photos on the date they were taken,
  like the gallery backup, instead of asking for a folder. Other files, and photos shared from a file manager, still
  ask where to save them; you can also pick a folder for gallery photos from the same sheet (#245).
- **Desktop**: removing a downloaded search model is no longer one click away in Settings › Smart search. The option now
  sits behind a closed "Manage the downloaded model" section, and both removals (search by meaning and visual photo
  search, also when turned off from their switch) ask you to tick that you understand it downloads and goes through
  your files again before the button works (#249).

### Fixed

- **Android**, **Desktop**: Bento deletes local copies of photos and videos that versions before 0.2 could leave behind
  after backing them up. The cleanup only removes copies that nothing uses and that are safely in your Telegram
  (#247).
- **Desktop**, **Android**: photos and videos imported from Telegram land on the day their message was sent, or on the
  day of the original message when they were forwarded, instead of all on the import day. A date the file itself
  carries (EXIF, video tags, file name) still comes first (#244).
- **Desktop**: "Space you can free" in Settings now shows only what "Free up space" actually deletes, so
  both numbers match. Cached preview chunks no longer count (and are no longer deleted), and neither do files kept for
  offline use, files opened in the last few minutes or files still being processed (#250).
- **Desktop**: Settings fits the window instead of scrolling sideways. In narrower windows the section tabs wrap onto
  a second row and every tab's cards, fields and buttons shrink to the available width (#252).

### Security

- **Desktop**: the desktop build now uses `tar` 8.1.7, which fixes five high-severity advisories in the version the
  packaging tools pulled in before. It only affects how Bento is built, not the installed app (#238).

## [0.3.1] - 2026-12-12

### Added

- **Desktop**: a new photo viewer. Photos open at their final size straight away and page with the arrow keys without
  fading from black: a blurred placeholder and the grid thumbnail show at once and the sharp preview fades in over them.
  The next and previous photos are loaded ahead of time (#222).
- **Desktop**: videos play in Bento's own player, always at full size, with play, a seek bar that shows what is already
  loaded, volume, playback speed and fullscreen, and a sign when the video is loading (#222).
- **Desktop**: install Bento with one line that checks the release signature and the SHA-256 before installing, for
  your user and without administrator rights: `irm https://bentocloud.app/install.ps1 | iex` in PowerShell on
  Windows and `curl -fsSL https://bentocloud.app/install.sh | sh` on macOS (new) and Linux. Because the installers
  are not code-signed yet, this avoids the SmartScreen and Gatekeeper warnings of a browser download.
- **Site**: the download section leads with those commands; the installer, `.dmg` and `.deb` downloads stay as
  alternatives.
- **Desktop**: uploading or backing up a folder leaves out developer bulk anywhere inside it (`.git`, `node_modules`,
  Python environments detected by `pyvenv.cfg` whatever their name, `target`/`build` next to their project file,
  `__pycache__` and other caches) and whatever the folder's own `.gitignore` files ignore. The upload summary lists
  what was left out and why.
- **Desktop**: Actividad shows whether uploads are moving: upload speed, bytes sent of the total, a time left based on
  bytes, the file going up now with its own progress, and a clear state (moving, Telegram asked to wait, disk full,
  or no progress for several minutes).

### Changed

- **Desktop**: the Photos timeline fills each row with photos at their own shape instead of fixed squares, and small
  days share a row, each with its own heading. Photos, Favorites and albums have a compact toolbar, so the first photos
  start much higher on the screen (#219).
- **Desktop**, **CLI**: videos and other large files stored in Telegram stream much faster. Bento reads ahead several
  pieces at a time and keeps recently streamed pieces on disk, so a phone video plays without stalling and seeking back
  does not download it again (#221).
- **Desktop**: searching photos by what they show now also covers photos backed up from other devices, fetching their
  small previews (never the originals) when needed. Before, about half of a typical library was skipped (#214).

### Fixed

- **Android**: choosing what to back up during setup no longer fails with "No se pudo completar la acción" when the
  first photo is taken while the chooser is open (#217).
- **Android**: saving from the share sheet closes the sheet faster (#213).
- **Backend**: text files whose extension is also a video or audio one, such as `go.mod` or TypeScript `.ts` files,
  are now stored as text. They no longer get a video thumbnail attempt that ends in "The file seems to be damaged" (#229).
- **Sync**: if the sync process stops because of an error, Bento now logs it and starts it again instead of stopping
  sync for good without a trace (#225).
- **Desktop**: "Downloading your library…" now says when the download is not moving (no connection, Telegram asked to
  wait, an error, or paused) instead of showing the same count forever (#225).
- **Desktop**: when backup pauses because the computer is on battery, the status now reads "Paused on battery" and
  explains that it resumes when you plug in, instead of a plain "Paused" (#225).
- **Backend**: file names that start or end with a mix of dots and spaces (such as `.. name .`) are now cleaned fully,
  so they no longer keep a stray space at either end, and names like `CON .` get the same `_` prefix as `CON`.
- **Backend**: the library database now runs in WAL mode, so the app keeps reading while sync writes. Joining a cloud
  with a large library no longer fails with `database is locked` and no longer leaves "Downloading your library…"
  stuck partway (#225).
- **Desktop**: the size under your name in the sidebar now reads "26 GB stored in your cloud" (or "stored in Bento"
  without Telegram) instead of "on this computer", which made it look like Bento took that much disk space. It also
  stays labelled as the cloud while the Telegram account is still loading.
- **Desktop**: files whose Windows path is over 260 characters now upload when you drop or pick their folder: the
  engine reads them from disk instead of the web view, so you no longer have to shorten their names.
- **Desktop**: dropping a folder into Drive no longer fails as a whole when one file can't be read (on Windows, a
  full path over 260 characters): the rest uploads and that file is listed with an explanation.
- **Desktop**: on Windows, the mouse wheel scrolls Drive again when the pointer is over the files, not only at the edge.
- **Desktop**, **CLI**: the Windows OCR addon builds again on GitHub's current Windows image, which no longer has
  `unzip`. 0.3.0 was tagged but never published for this reason.

## [0.2.1] - 2026-12-09

### Added

- **Desktop**: smart search can also find photos by what they show ("perro en la playa"), not only by their text. It is
  an optional extra download (about 555 MB) offered once smart search is on, and it reads small previews, never the
  originals.
- **Desktop**: after a few days of use, Bento asks once, with a small notice that goes away on its own, whether you
  would like to star the project on GitHub. It never asks again.
- **Site**: a button in the landing page hero to open the GitHub repository and star it.

### Changed

- **Desktop**, **CLI**, **Android**: the backend is now a single native engine written in Rust instead of Python. Docker
  runs one service instead of two, and nothing in Bento needs Python any more. Your library, settings and Telegram
  sign-in carry over without any action.

### Fixed

- **Backend**: some photos showed no place on the map because their GPS and other camera fields were stored in an
  unreadable form. They are repaired once on first start, without touching dates you set yourself.
- **Desktop**, **CLI**: on Apple Silicon Macs the OCR addon uses ONNX Runtime 1.23.2, because 1.31.1 misread text there.
  The Windows desktop, CLI and OCR addon builds work again. 0.2.0 was tagged but never published for this reason.
- **Android**: the "Listo: N fotos respaldadas" notice after a first backup sometimes did not appear.
- **Backend**: when a smart search model download was cut by a connection reset, up to the last 64 KiB received were
  thrown away, and a reset in the first 64 KiB of a request kept nothing, so a flaky link could stop the download from
  making progress. Every byte that arrives is now kept for the resume.
- **Backend**: a file that made the worker crash (for example by running out of memory) was retried forever, so
  indexing and backups stopped. After five such crashes the job now fails and the queue moves on; it can still be
  retried by hand (#162).
- **Desktop**: update progress and sizes are shown in the app's language instead of always in Spanish (#165).

### Security

- **Desktop**: the app only runs scripts from its own bundle, never from files in the vault, and a packaged build
  without the update signing key refuses to look for updates instead of trusting unsigned ones (#160).
- **Backend**: downloads, previews and thumbnails are served with the same anti-sniffing and sandbox headers as file
  content, the data folder is created readable only by its owner, and desktop API checks also cover WebSockets
  (#161).
- **Backend**: thumbnails of huge PDF pages and photos use bounded memory, OCR only decodes allowed image formats, and
  stuck ffmpeg runs time out (#167).
- **Android**: with the app lock on, the share sheet is locked too, and other apps can no longer open internal screens
  such as Add device or recovery (#163).
- **Sync**: older files get the header check that stops Telegram swapping one encrypted file for another after their
  first full download (#164).
- **Relay**: someone who knows a pairing room's name can no longer use up its attempts and block the real device
  (#164).
- **CLI**, **Desktop**: the install scripts verify the release signature on `SHA256SUMS` before trusting it (#166).

## [0.1.1] - 2026-12-07

### Fixed

- **Desktop**, **CLI**: the downloadable OCR add-on for Linux failed on every image, so photos and documents got no
  OCR text. Its build no longer damages a numerical library it ships, and every release now checks it reads a test
  image.
- **CLI**: the background daemon no longer picks up a `.env` file from the folder where `bento` was run, which could
  lock settings such as OCR so that `bento settings set` refused to change them.
- **Backend**: long file names with accents or emoji are now shortened to 255 bytes instead of 255 characters, keeping
  the extension, so exporting or downloading them no longer fails with "file name too long".
- **Sync**: an upload or edit made while the worker attached sync to a new vault could fail with an internal error after
  the file was already stored (the CLI then reported it as a duplicate); the API and the worker no longer race on the
  device's sync clock.

## [0.1.0] - 2026-12-07

### Added

- **Desktop:** Bento for Windows, macOS and Linux (Electron) with the backend bundled as a local sidecar
  bound to localhost: Drive file manager with bulk actions, Photos timeline with albums and favorites,
  Documents view, inline text/PDF previews, global search, Jobs and Settings screens, tray icon and
  `bento://` deep links.
- **Backend:** local-first FastAPI service and background worker on SQLite: uploads and ingestion,
  metadata, thumbnails and previews, optional on-device OCR (RapidOCR) and local embeddings, hybrid search
  (full text, names, metadata and embeddings) with match explanations, storage health checks and reclaim.
- **Sync:** Telegram-first vault. Your own Telegram account (MTProto) stores every file end-to-end
  encrypted before it leaves the device and carries the replication log between your devices.
  Includes sign-in with phone/code/2FA, a recovery kit, automatic backup, QR or code pairing through the
  stateless relay, device list and removal, and a Telegram inbox for importing files sent to Bento.
- **CLI:** the agent-first `bento` command with JSON/NDJSON output, profiles, a headless daemon,
  desktop discovery, Drive path commands and scoped API tokens; standalone builds for Linux, macOS and
  Windows, a `.deb` package and `install.sh` / `install.ps1` installers that check SHA-256 sums.
- **Android:** Bento for Android 10+ (64-bit) as a full vault device embedding the same backend:
  camera-roll backup with progress notifications, Fotos timeline with viewer, Archivos, Buscar,
  Colecciones, share to Bento, scan-to-join pairing, free up space, app lock, Quick Settings tile and an
  in-app updater that checks an Ed25519-signed manifest and the APK signer before installing.
- **Relay:** pairing relay on Cloudflare Workers and Durable Objects that only sees ciphertext.
- **Desktop:** one-click search by meaning in Settings › Smart search. Only when you turn it on, Bento
  downloads a pinned EmbeddingGemma 2 model (about 310 MB, Apache-2.0) from Hugging Face, or from its
  GitHub mirror, checks its SHA-256 and runs it on the device with `llama-server` (llama.cpp `b12777`, built
  from verified source) and the sqlite-vec index. Nothing about your files leaves the device.
- **Desktop:** slim installers: on-device OCR and the smart-search server are optional add-ons, downloaded
  on demand from the release and checked against its `SHA256SUMS`.
- **Desktop:** a file-explorer Drive: drag and drop to move (also onto breadcrumbs), rectangle selection,
  right-click menus in Drive, Photos, Albums, Trash and Documents, and keyboard shortcuts with a help dialog.
- **Desktop:** photo backup and gallery: choose camera folders, capture times placed in their own time zone,
  a date-grouped timeline, fast WebP thumbnails and encrypted thumbnail bundles shared between devices.
- **Desktop:** Linux installer script (`install-desktop.sh`) next to the `.deb` and `.zip`.
- **Site:** public site with downloads, the `/join` pairing page, Android App Links and the legal pages.
- **Releases:** local release tool (`scripts/release/bento-release`) with a single `VERSION`, signed
  `SHA256SUMS`, CycloneDX SBOMs for the Python, npm and Gradle dependencies, and this changelog.
- **Releases:** Windows and macOS packages are built on GitHub-hosted runners with build-provenance attestations
  and are not code-signed yet (their checksums are signed), so macOS updates are manual until they are.

### Security

- Per-start API credentials with server proof between the apps and their local backend; wider log
  redaction; loopback-only limits.
- Android hardening from the Stage 22 security review: `FLAG_SECURE` on join and login codes,
  tapjacking guards, expiring decrypted share copies, strict join-link parsing, App Links bound to the
  release host.
- Pillow 13.0.0 (also built for Android) and Starlette 1.10 to close known image-parsing and
  request-handling advisories; image decoding limited to the formats Bento uses.
- Electron 43.8.1, cryptography 50 (48.0.1 on Intel Macs), anyio, certifi and urllib3 updated to releases
  without known advisories.

[unreleased]: https://github.com/invrnt/bento/compare/v0.11.0...HEAD
[0.11.0]: https://github.com/invrnt/bento/compare/v0.10.1...v0.11.0
[0.10.1]: https://github.com/invrnt/bento/compare/v0.10.0...v0.10.1
[0.10.0]: https://github.com/invrnt/bento/compare/v0.9.0...v0.10.0
[0.9.0]: https://github.com/invrnt/bento/compare/v0.8.1...v0.9.0
[0.8.1]: https://github.com/invrnt/bento/compare/v0.8.0...v0.8.1
[0.8.0]: https://github.com/invrnt/bento/compare/v0.6.0...v0.8.0
[0.6.0]: https://github.com/invrnt/bento/compare/v0.5.0...v0.6.0
[0.5.0]: https://github.com/invrnt/bento/compare/v0.4.9...v0.5.0
[0.4.9]: https://github.com/invrnt/bento/compare/v0.4.8...v0.4.9
[0.4.8]: https://github.com/invrnt/bento/compare/v0.4.7...v0.4.8
[0.4.7]: https://github.com/invrnt/bento/compare/v0.4.6...v0.4.7
[0.4.6]: https://github.com/invrnt/bento/compare/v0.4.5...v0.4.6
[0.4.5]: https://github.com/invrnt/bento/compare/v0.4.4...v0.4.5
[0.4.4]: https://github.com/invrnt/bento/compare/v0.4.3...v0.4.4
[0.4.3]: https://github.com/invrnt/bento/compare/v0.4.2...v0.4.3
[0.4.2]: https://github.com/invrnt/bento/compare/v0.3.1...v0.4.2
[0.3.1]: https://github.com/invrnt/bento/compare/v0.2.1...v0.3.1
[0.2.1]: https://github.com/invrnt/bento/compare/v0.1.1...v0.2.1
[0.1.1]: https://github.com/invrnt/bento/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/invrnt/bento/releases/tag/v0.1.0
