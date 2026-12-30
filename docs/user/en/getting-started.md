# Getting started

Bento keeps your photos and files on your computer and, if you connect your Telegram account, an encrypted copy in your own Telegram. That way your library is on all your computers and there is a copy outside them.

## Before you start

- A computer with Windows (x64), macOS 13 or later (Apple silicon or Intel) or Ubuntu 22.04 (x64).
- Your Telegram account and the phone you use it on, to scan a QR code. If you’d rather not use Telegram, you can use Bento on a single computer.
- For your phone there is [Bento for Android](android.md) (Android 10 or later); this guide covers the computer.

## Install Bento

The simplest way is one line, pasted into a terminal. It downloads Bento from the [releases page](https://github.com/invrnt/bento/releases/latest), checks the release signature and the file's SHA-256 for you, stops if anything doesn't match, and installs Bento for your user without administrator rights.

- **Windows:** open **PowerShell** (Start › type “PowerShell”) and paste:

  ```powershell
  irm https://bentocloud.app/install.ps1 | iex
  ```

  Bento installs, opens and appears in Start. From then on it updates itself.
- **macOS:** open **Terminal** and paste:

  ```sh
  curl -fsSL https://bentocloud.app/install.sh | sh
  ```

  Bento goes to your Applications folder (`~/Applications`); open it from Launchpad or Spotlight. Until the app is signed, run the same line again to update it.
- **Linux:** the same line as on macOS, in a terminal. It works on most x64 distributions and adds Bento to your app menu. If you prefer a package, install the `.deb` with your software manager or with `sudo apt install ./bento-desktop_*.deb`; a portable `.zip` and an `.AppImage` that runs without installing (`chmod +x Bento-*.AppImage`, then open it) are also available.

**Why a command and not a download button?** Bento's Windows and macOS packages are not code-signed yet (the certificate is pending, see the [code signing policy](https://github.com/invrnt/bento/blob/main/CODE_SIGNING.md)). When a browser downloads an unsigned app, Windows SmartScreen and macOS Gatekeeper warn that it may be unsafe. The command does the check those warnings ask for: it verifies that the file is exactly the one Bento published and signed. The scripts are short and open: read [`install-desktop.ps1`](https://github.com/invrnt/bento/blob/main/scripts/install/install-desktop.ps1) and [`install-desktop.sh`](https://github.com/invrnt/bento/blob/main/scripts/install/install-desktop.sh) before you run them if you like. On Windows 11 with **Smart App Control** turned on, Windows may still block Bento until it is signed; use the manual download below in that case only after checking it.

**Manual download.** You can still download the installer yourself from the [releases page](https://github.com/invrnt/bento/releases/latest), check it ([Verify your downloads](verify-downloads.md)) and open it:

- **Windows:** `Bento-<version>-Setup.exe`. SmartScreen may show “Windows protected your PC”: choose **More info** › **Run anyway**.
- **macOS:** the `.dmg` for your processor (Apple silicon or Intel); drag Bento to Applications. macOS blocks the first launch: run `xattr -dr com.apple.quarantine /Applications/Bento.app` in Terminal (or use System Settings › Privacy & Security › **Open Anyway** when macOS offers it). Until the app is signed, you update it on macOS by downloading the new `.dmg`.

## First run

1. **Welcome.** Press **Start with Telegram backup** (the recommended option). If you already use Bento on another computer, choose **I already use Bento on another device** and follow [Add a device](add-a-device.md).
2. **Connect your Telegram.** Open Telegram on your phone › Settings › Devices › Link Desktop Device and scan the QR code. You can also use your phone number. More in [Connect your Telegram](connect-telegram.md).
3. **Creating your cloud.** In a few seconds Bento creates your private channels and your keys, and shows “Connected as” with your name.
4. **Save your recovery kit.** It is the spare key to your cloud. Save it as a PDF, print it or copy it, and confirm by typing the whole code back from where you saved it. You can press **Later**, but Bento will remind you until you save it. More in [Recovery kit](recovery-kit.md).
5. **Done.** Everything you keep in Bento will also be in your Telegram, encrypted.

### Try Bento without an account

On the welcome screen, **Try without an account** opens Bento right away, without Telegram. Your photos and files stay on that computer only: no cloud, no sync with other devices and no recovery kit. While there is no backup, the sidebar shows **No backup** and Photos reminds you how many files exist only there (press **Not now** to hide it for a week).

Whenever you want, press **Turn on backup**: scan the QR code with Telegram (or use your phone number) and you are done. Bento uploads everything you already had, encrypted; nothing is lost. Then save your recovery kit from the reminder in Activity.

## Knowing what Bento is doing

- **Sidebar footer:** your Telegram picture, how much space your cloud uses and a status line, for example “All up to date ✓”, “Uploading 12 files · 3 min”, “Offline — will resume on its own” or “Telegram asked to wait 4 min”. Click it to open **Activity**.
- **Activity:** what is uploading or downloading, the queue, whether it is paused and any alerts that need you, each with one button (**Retry**, **Open settings**, **Save kit**).
- **System tray or menu bar icon:** the same status plus **Open Bento**, **Pause backup** or **Resume backup** and **Quit**.

Bento only sends notifications when you need to do something.

## Bento keeps running in the background

When you close the window, Bento keeps backing up and syncing in the background; the first time, it tells you. To quit completely, use **Quit** on the icon. After the first run, Bento opens on its own when you sign in to your computer. You can change both in Settings › General.

## Adding files

- Drag files or folders anywhere onto the window, or paste from the clipboard.
- From your system: **Send to › Bento** on Windows, or **Open with › Bento** on macOS and Linux.
- From your phone: forward them to the [Telegram inbox](telegram-inbox.md).
- Or let [automatic backup](automatic-backup.md) upload your folders.

## Organizing files

- To select several items with the mouse, click on empty space in the list or grid and drag: a rectangle appears and
  the items it touches are selected. Hold Ctrl (Cmd on macOS) or Shift to add to the current selection; Escape cancels;
  a click on empty space clears the selection.
- To select a run of items, tick the checkbox of the first one, then hold Shift and tick the last one: everything in
  between is selected too, in the order you see. Shift-clicking an item (not its checkbox) selects the same range.
- Drag files or folders onto another folder, in the list, in the folder tree on the left or in the path at the top (to move them up), to move them. If you drag a selected item, the whole selection moves. Hold the pointer over a closed folder in the tree to open it.
- Or use **Move** in the item’s menu and choose the destination folder.
- Right after moving, **Undo** in the notice (or <kbd>Ctrl</kbd> + <kbd>Z</kbd>) puts everything back.

## Search and preview

- <kbd>Ctrl</kbd> + <kbd>K</kbd> (<kbd>⌘</kbd> + <kbd>K</kbd> on macOS) opens search: by name and, when it is on, by the text inside your images and PDFs.
- Text recognition turns on automatically on computers with at least 4 cores and 8 GB of RAM; on others you can turn it on in Settings › Smart search.
- **Search by meaning** finds things even when you don’t remember the exact words, like “birthday at the beach”. It is optional: turn on the switch in Settings › Smart search, check the size (about 310 MB), the license and where it downloads from, and choose **Download and turn on**. Bento downloads the model in the background (you can pause it, and it resumes by itself if the connection drops), checks it, and then goes through your files little by little without slowing the computer down. Your files never leave the computer; see [Privacy and security](privacy-and-security.md#smart-search).
- Press <kbd>Space</kbd> on a file to preview it right away: photos, videos (with seeking), PDFs and text.

## Edit a photo

In the photo viewer, choose **Edit** (or press <kbd>E</kbd>) to crop, rotate or flip a photo, point at things with
arrows, boxes and numbered markers, write on it, or hide something with a block or pixelation. Each mark stays movable
until you save, and <kbd>Ctrl</kbd> + <kbd>Z</kbd> undoes. **Save copy** adds the edited photo next to the original,
encrypted like the rest; the original never changes. The copy carries no location data.

## Next steps

- [Add another computer](add-a-device.md)
- [Privacy and security](privacy-and-security.md)
- [Frequently asked questions](faq.md)
