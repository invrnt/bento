import type { esUpdatePrompt } from "../es/updatePrompt";

// English copy for the desktop update prompt; keep parity with ../es/updatePrompt.ts.
export const enUpdatePrompt: Record<keyof typeof esUpdatePrompt, string> = {
  "updatePrompt.title": "Bento {version} is available",
  "updatePrompt.body": "It downloads, verifies and installs itself. Bento restarts when it is done.",
  "updatePrompt.bodyManual":
    "You installed Bento with {manager}, so the update is installed from there. We will open the release page.",
  "updatePrompt.current": "You have {version}.",
  "updatePrompt.install": "Install now",
  "updatePrompt.installManual": "See how to update",
  "updatePrompt.later": "Later",
  "updatePrompt.background": "Keep going in the background",
  "updatePrompt.downloading": "Downloading Bento {version}…",
  "updatePrompt.installing": "Installing. Bento will restart in a few seconds…",
  "updatePrompt.passwordHint": "Your system may ask for your password to install the package.",
  "updatePrompt.failed": "The update did not finish. Your current version is untouched.",
  "updatePrompt.cancelled": "You cancelled the installation. You can try again whenever you like.",
  "updatePrompt.retry": "Try again",
  "updatePrompt.toastReady": "Bento {version} is ready to install.",
  "updatePrompt.toastManual": "Bento {version} is available.",
  "updatePrompt.toastInstall": "Install and restart",
  "updatePrompt.toastRegion": "Bento update",
  "updatePrompt.manager.pacman": "pacman (an AUR package)",
  "updatePrompt.manager.deb": "a .deb package",
  "updatePrompt.manager.rpm": "an RPM package",
  "updatePrompt.manager.appimage": "an AppImage",
  "updatePrompt.manager.flatpak": "Flatpak",
  "updatePrompt.manager.snap": "Snap",
  "updatePrompt.manager.system": "your system's package manager",
};
