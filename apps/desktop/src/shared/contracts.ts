/**
 * The desktop host contract shared by main, preload and the web renderer. apps/web imports the bridge types from this
 * file with `import type` (apps/web/src/features/onboarding/desktopHost.ts), so keep it free of runtime imports.
 */
export const BENTO_ORIGIN = "bento://app" as const;

/** The external pages the renderer may ask the host to open: the one-time GitHub star invitation and Google Takeout
 * (the Google Fotos import explains how to export there). Each has its own bridge call; no URL crosses the bridge. */
export const BENTO_REPOSITORY_URL = "https://github.com/invrnt/bento" as const;
export const GOOGLE_TAKEOUT_URL = "https://takeout.google.com" as const;

/** Most files one `pickFiles` returns: the engine's Google Takeout import limit (`TAKEOUT_MAX_PATHS`, 1–200 paths). */
export const MAX_PICKED_FILES = 200;

export const IPC_CHANNELS = {
  platform: "bento:platform",
  pickDirectory: "bento:pick-directory",
  pickFile: "bento:pick-file",
  pickFiles: "bento:pick-files",
  settingsApply: "bento:settings-apply",
  settingsProbe: "bento:settings-probe",
  settingsProgress: "bento:settings-progress",
  lifecycleStatus: "bento:lifecycle-status",
  lifecycleChanged: "bento:lifecycle-changed",
  updatesState: "bento:updates-state",
  updatesCheck: "bento:updates-check",
  updatesDownload: "bento:updates-download",
  updatesInstall: "bento:updates-install",
  updatesChanged: "bento:updates-changed",
  preferencesGet: "bento:preferences-get",
  preferencesSet: "bento:preferences-set",
  deepLinkSubscribe: "bento:deep-link-subscribe",
  deepLinkUnsubscribe: "bento:deep-link-unsubscribe",
  deepLinkReceived: "bento:deep-link",
  navigateSubscribe: "bento:navigate-subscribe",
  navigateUnsubscribe: "bento:navigate-unsubscribe",
  navigateRequested: "bento:navigate",
  savePageAsPdf: "bento:save-page-as-pdf",
  openRepository: "bento:open-repository",
  openTakeout: "bento:open-takeout",
  downloadsStart: "bento:downloads-start",
  downloadsList: "bento:downloads-list",
  downloadsCancel: "bento:downloads-cancel",
  downloadsShowInFolder: "bento:downloads-show-in-folder",
  downloadsClear: "bento:downloads-clear",
  downloadsChanged: "bento:downloads-changed",
} as const;

export type ApplyPhase =
  | "validating"
  | "persisting"
  | "secrets"
  | "restarting"
  | "verifying"
  | "rolling-back"
  | "complete";

export interface ProgressEvent {
  phase: ApplyPhase;
  status: "started" | "ok" | "failed";
  message?: string;
}

export type LifecycleState = "starting" | "ready" | "restarting" | "recovery" | "stopping";

export interface LifecycleStatus {
  state: LifecycleState;
  recoveryMode: boolean;
}

/** "os": device keys are wrapped by the OS secure store; "file": the backend uses a 0600 key file. */
export type SecureStorageMode = "os" | "file";

/** Mirrors `NodeJS.Platform`, spelled out because the web app compiles this file without Node types. */
export type DesktopPlatform =
  | "aix"
  | "android"
  | "darwin"
  | "freebsd"
  | "haiku"
  | "linux"
  | "openbsd"
  | "sunos"
  | "win32"
  | "cygwin"
  | "netbsd";

export interface PlatformMetadata {
  desktop: true;
  platform: DesktopPlatform;
  arch: string;
  version: string;
  secureStorage: SecureStorageMode;
  /** Preferred OS locale as a BCP 47 tag, e.g. "es-CO". */
  locale: string;
  recoveryMode: boolean;
}

export interface DesktopPreferences {
  keepRunningInBackground: boolean;
  launchAtLogin: boolean;
  autoDownloadUpdates: boolean;
  /** Ask where to save each download instead of saving to the system Downloads folder. */
  askWhereToSaveDownloads: boolean;
}

export type DesktopPreferencesPatch = Partial<DesktopPreferences>;

export interface JoinDeepLink {
  kind: "join";
  code: string;
}

/**
 * An invitation to a shared space. `link` is always `bento://invite?v=1&d=<base64url>`, the form
 * `POST /api/spaces/joins/preview` takes; the web app opens `/invite?d=<d>`. It is a secret: never log or store it.
 * Opening it joins nothing; the person decides on that page. Web builds that only know `join` ignore it.
 */
export interface InviteDeepLink {
  kind: "invite";
  link: string;
}

export type DeepLink = JoinDeepLink | InviteDeepLink;

/** The `space-*` targets are pages of one shared space and always come with `spaceId`. */
export type NavigationTarget =
  | "activity"
  | "drive"
  | "settings"
  | "recovery-kit"
  | "space-photos"
  | "space-people"
  | "space-trash"
  | "space-drive";

export interface NavigateRequest {
  target: NavigationTarget;
  attentionId?: string;
  /** `/spaces/<spaceId>/photos`, `/people`, `/trash` or `/drive`; only with a `space-*` target. */
  spaceId?: string;
}

export interface SavePdfRequest {
  suggestedName?: string;
}

export interface SavePdfResult {
  saved: boolean;
  fileName?: string;
}

export interface PickerResult {
  canceled: boolean;
  path?: string;
}

/** Several files picked at once (`pickFiles`); `paths` is set when not canceled. */
export interface MultiPickerResult {
  canceled: boolean;
  paths?: string[];
  /** Set (with `canceled`) when more than this many files were picked ([`MAX_PICKED_FILES`]); nothing is returned. */
  maxFiles?: number;
}

export interface FilePickerRequest {
  title?: string;
  filters?: Array<{ name: string; extensions: string[] }>;
}

export interface DirectoryPickerRequest {
  title?: string;
}

export type SecretMutation = { operation: "set"; value: string } | { operation: "clear" } | { operation: "unchanged" };

export interface SettingsApplyRequest {
  revision: number;
  values: Record<string, unknown>;
  secrets: Record<string, SecretMutation>;
  runProbes?: boolean;
  dataMigration?: "copy" | "use-empty";
}

export interface RestartPlan {
  mode: string;
  services: string[];
  affectedKeys: string[];
}

export interface SettingsApplyResult {
  ok: boolean;
  revision: number;
  restartPlan?: RestartPlan;
  rolledBack?: boolean;
  errors?: Array<{ key: string; code: string; message: string }>;
}

export type ProbeKind = "writable-directory" | "model-file" | "ffmpeg" | "ocr";

export interface ProbeRequest {
  kind: ProbeKind;
  path?: string;
}

export interface ProbeResult {
  status: "ok" | "failed";
  code?: string;
}

export type UpdateStatus =
  | "idle"
  | "checking"
  | "available"
  | "not-available"
  | "downloading"
  | "downloaded"
  | "installing"
  | "error";

export type UpdateInstallMode = "automatic" | "manual" | "unsupported";

/**
 * Linux: how this copy was installed. `portable` (the install.sh folder) and `deb` install automatically; the others
 * are updated by their own package manager, so Bento opens the release page instead.
 */
export type UpdateInstallKind = "portable" | "deb" | "pacman" | "rpm" | "appimage" | "flatpak" | "snap" | "system";

export interface UpdateProgress {
  percent: number;
  transferredBytes: number;
  totalBytes: number;
  bytesPerSecond?: number;
}

export interface UpdateState {
  status: UpdateStatus;
  installMode: UpdateInstallMode;
  installKind?: UpdateInstallKind;
  currentVersion: string;
  availableVersion?: string;
  releaseName?: string;
  releaseNotes?: string;
  releaseDate?: string;
  releaseUrl?: string;
  progress?: UpdateProgress;
  error?: { code: string; message?: string };
}

export interface UpdateInstallResult {
  action: "restarting" | "manual";
  packageManager?: string;
}

export interface DownloadRequestItem {
  assetId: string;
  /** Suggested file name; the host makes it safe for the OS. */
  name: string;
  /** Known size, shown until the engine reports the real length. */
  sizeBytes?: number;
}

export interface DownloadRequest {
  items: DownloadRequestItem[];
}

export interface DownloadStartResult {
  /** True when the person closed the "Save as" or folder dialog. */
  canceled: boolean;
  started: number;
}

export type DownloadState = "queued" | "preparing" | "downloading" | "completed" | "failed" | "cancelled";

export interface DownloadEntry {
  id: string;
  /** Final file name on disk (it can differ from the vault name to avoid replacing a file). */
  name: string;
  state: DownloadState;
  receivedBytes: number;
  totalBytes: number | null;
  /** `disk_full`, `not_writable`, `not_found`, `name_conflict` or `failed`. */
  error?: string;
}

export interface BentoDesktopBridge {
  platform(): Promise<PlatformMetadata>;
  pickDirectory(request?: DirectoryPickerRequest): Promise<PickerResult>;
  pickFile(request?: FilePickerRequest): Promise<PickerResult>;
  /** Picks one or more files (multi-selection), e.g. the zips of a Google Takeout export. */
  pickFiles(request?: FilePickerRequest): Promise<MultiPickerResult>;
  settings: {
    apply(request: SettingsApplyRequest): Promise<SettingsApplyResult>;
    probe(request: ProbeRequest): Promise<ProbeResult>;
    onProgress(listener: (event: ProgressEvent) => void): () => void;
  };
  lifecycle: {
    status(): Promise<LifecycleStatus>;
    onStatus(listener: (status: LifecycleStatus) => void): () => void;
  };
  updates: {
    getState(): Promise<UpdateState>;
    check(): Promise<UpdateState>;
    download(): Promise<UpdateState>;
    install(): Promise<UpdateInstallResult>;
    onState(listener: (state: UpdateState) => void): () => void;
  };
  preferences: {
    get(): Promise<DesktopPreferences>;
    set(patch: DesktopPreferencesPatch): Promise<DesktopPreferences>;
  };
  onDeepLink(listener: (link: DeepLink) => void): () => void;
  onNavigate(listener: (request: NavigateRequest) => void): () => void;
  savePageAsPdf(request?: SavePdfRequest): Promise<SavePdfResult>;
  /** Opens the fixed project repository in the default browser; takes no URL. */
  openRepository(): Promise<void>;
  /** Opens https://takeout.google.com in the default browser; takes no URL. */
  openTakeout(): Promise<void>;
  /** Saves vault files to the computer (system Downloads folder, or where the person chooses) with progress. */
  downloads: {
    start(request: DownloadRequest): Promise<DownloadStartResult>;
    list(): Promise<DownloadEntry[]>;
    cancel(id: string): Promise<void>;
    showInFolder(id: string): Promise<void>;
    /** Forgets finished downloads. */
    clear(): Promise<void>;
    onChanged(listener: (entries: DownloadEntry[]) => void): () => void;
  };
  /** Local path of a dropped or picked File (`webUtils.getPathForFile`), or "" when it has none. */
  pathForFile(file: File): string;
}
