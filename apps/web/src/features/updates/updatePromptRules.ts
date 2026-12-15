import type { UpdateState } from "../../api/settingsDesktop";
import type { MessageKey } from "../../i18n/dictionary";

/** An update found this soon after the window opened gets the modal; later ones download quietly and get the toast. */
export const LAUNCH_WINDOW_MS = 90_000;

export type PromptSurface = "none" | "modal" | "toast";

/** The version the prompt is about, when there is one to offer. */
export function offeredVersion(state: UpdateState): string | null {
  if (state.installMode === "unsupported" || !state.availableVersion) return null;
  switch (state.status) {
    case "available":
    case "downloading":
    case "downloaded":
    case "installing":
      return state.availableVersion;
    case "error":
      // A failed download or install keeps its version so the prompt can offer a retry.
      return state.availableVersion;
    default:
      return null;
  }
}

/** Where a newly offered version shows up: the modal right after launch, the toast while the person is working. */
export function surfaceFor(elapsedSinceLaunchMs: number): PromptSurface {
  return elapsedSinceLaunchMs < LAUNCH_WINDOW_MS ? "modal" : "toast";
}

/** The step the prompt takes on its own: download, then install once the person asked for it. */
export function nextStep(state: UpdateState, installRequested: boolean): "download" | "install" | null {
  if (state.installMode !== "automatic") return null;
  if (state.status === "available") return "download";
  if (state.status === "downloaded" && installRequested) return "install";
  return null;
}

/** The persistent toast appears once there is something to do with one click. */
export function toastReady(state: UpdateState): boolean {
  if (state.installMode === "manual") return state.status === "available" || state.status === "downloaded";
  return state.status === "downloaded" || state.status === "installing" || state.status === "error";
}

const MANAGERS: Record<NonNullable<UpdateState["installKind"]>, MessageKey> = {
  appimage: "updatePrompt.manager.appimage",
  deb: "updatePrompt.manager.deb",
  flatpak: "updatePrompt.manager.flatpak",
  pacman: "updatePrompt.manager.pacman",
  portable: "updatePrompt.manager.system",
  rpm: "updatePrompt.manager.rpm",
  snap: "updatePrompt.manager.snap",
  system: "updatePrompt.manager.system",
};

export function managerLabelKey(state: UpdateState): MessageKey {
  return MANAGERS[state.installKind ?? "system"];
}
