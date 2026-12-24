import type { FolderBackupFailure } from "./folder-backup";
import type { SpaceProblem } from "./spaces";

export type MainLanguage = "es" | "en";

export type AttentionCopyKind =
  | "upload_failed"
  | "sync_error"
  | "flood_wait"
  | "recovery_kit"
  | "inbox_failed"
  | "space_join_request"
  | "space_joined"
  | "space_member_joined"
  | "space_removed"
  | "space_closed"
  | "space_bulk_trash"
  | "space_key_changed"
  | "space_keys_unreadable"
  | "generic";

export interface AttentionCopyParams {
  waitMinutes?: number;
  /** The person or the space the notice is about, by kind. */
  name?: string;
  by?: string;
  count?: number;
  /** The space's name when `name` is a person's. */
  space?: string;
}

export interface MainStrings {
  language: MainLanguage;
  locale: string;
  tray: {
    upToDate: string;
    uploading(files: number, etaSeconds: number | null): string;
    downloading(files: number, etaSeconds: number | null): string;
    syncing: string;
    paused: string;
    offline: string;
    attention: string;
    starting: string;
    stopping: string;
    recovery: string;
    neutral: string;
    tooltip(status: string): string;
  };
  menu: {
    open: string;
    pauseBackup: string;
    resumeBackup: string;
    restartToUpdate: string;
    installUpdate: string;
    quit: string;
  };
  /** Application menu (packaged builds); other entries use Electron's localized role labels. */
  appMenu: {
    view: string;
  };
  notifications: {
    backgroundTitle: string;
    backgroundBody(platform: NodeJS.Platform): string;
    attentionTitle(kind: AttentionCopyKind, params: AttentionCopyParams): string;
    attentionBody: string;
    attentionSummary(count: number): string;
    filesAdded(count: number): string;
    filesFailed(count: number): string;
    filesNoneAdded: string;
  };
  downloads: {
    saveTitle: string;
    folderTitle: string;
    folderButton: string;
  };
  pdf: {
    dialogTitle: string;
    defaultFileName: string;
    filterName: string;
  };
  /** The file manager's "Back up with Bento" entry and what follows it. */
  folderBackup: {
    menuLabel: string;
    confirmTitle(count: number): string;
    confirmDetail: string;
    confirm: string;
    cancel: string;
    added(count: number): string;
    addedBody: string;
    failedTitle(count: number): string;
    failure(reason: FolderBackupFailure, name: string): string;
  };
  /** Shared spaces: where files go and what other people did (docs/product/shared-spaces.md). */
  spaces: {
    personal: string;
    /** A shared space whose name is not known. */
    unnamed: string;
    destination(name: string): string;
    visibleTo(name: string): string;
    sendTitle(count: number): string;
    save: string;
    change: string;
    cancel: string;
    chooseTitle: string;
    chooseDetail: string;
    endedTitle: string;
    endedDetail: string;
    backupDetail(name: string): string;
    onlyNew: string;
    filesAdded(count: number, name: string): string;
    problem(problem: SpaceProblem, name: string): string;
    news(person: string | null, count: number, name: string): string;
  };
}

/** Main cannot use the renderer dictionary, so it keeps this small typed table. */
export function selectLanguage(locales: readonly string[]): MainLanguage {
  const first = locales.find((locale) => typeof locale === "string" && locale.length > 0);
  return first?.toLowerCase().startsWith("en") ? "en" : "es";
}

const LOCALE_TAG = /^[A-Za-z]{2,3}(?:[-_][A-Za-z0-9]{1,8}){0,4}$/u;

export function normalizeLocale(locales: readonly string[], language: MainLanguage): string {
  const candidate = locales.find((locale) => typeof locale === "string" && LOCALE_TAG.test(locale));
  return candidate ? candidate.replace(/_/gu, "-").slice(0, 35) : language;
}

export function createStrings(locales: readonly string[]): MainStrings {
  const language = selectLanguage(locales);
  const locale = normalizeLocale(locales, language);
  return language === "en" ? english(locale) : spanish(locale);
}

function formatCount(locale: string, value: number): string {
  try {
    return new Intl.NumberFormat(locale).format(value);
  } catch {
    return String(value);
  }
}

function eta(seconds: number | null, lessThanMinute: string): string | null {
  if (seconds === null || !Number.isFinite(seconds) || seconds < 0) return null;
  if (seconds < 60) return lessThanMinute;
  const minutes = Math.round(seconds / 60);
  if (minutes < 60) return `${minutes} min`;
  return `${Math.round(minutes / 60)} h`;
}

function spanish(locale: string): MainStrings {
  const count = (value: number) => formatCount(locale, value);
  const files = (value: number) => (value === 1 ? "1 archivo" : `${count(value)} archivos`);
  const withEta = (base: string, seconds: number | null) => {
    const remaining = eta(seconds, "menos de 1 min");
    return remaining ? `${base} · ${remaining}` : base;
  };
  return {
    language: "es",
    locale,
    tray: {
      upToDate: "Todo al día",
      uploading: (value, seconds) => withEta(`Subiendo ${files(value)}`, seconds),
      downloading: (value, seconds) => withEta(`Descargando ${files(value)}`, seconds),
      syncing: "Sincronizando…",
      paused: "Respaldo en pausa",
      offline: "Sin conexión — se reanudará solo",
      attention: "Bento necesita tu atención",
      starting: "Iniciando…",
      stopping: "Cerrando…",
      recovery: "Bento necesita reiniciarse",
      neutral: "Bento está abierto",
      tooltip: (status) => `Bento — ${status}`,
    },
    menu: {
      open: "Abrir Bento",
      pauseBackup: "Pausar respaldo",
      resumeBackup: "Reanudar respaldo",
      restartToUpdate: "Reiniciar para actualizar",
      installUpdate: "Instalar actualización…",
      quit: "Salir",
    },
    appMenu: {
      view: "Ver",
    },
    notifications: {
      backgroundTitle: "Bento sigue funcionando en segundo plano",
      backgroundBody: (platform) =>
        platform === "darwin"
          ? "Lo encuentras en la barra de menús. Elige «Salir» para cerrarlo."
          : "Lo encuentras en la bandeja del sistema. Elige «Salir» para cerrarlo.",
      attentionTitle: (kind, params) => {
        switch (kind) {
          case "upload_failed":
            return "No se pudo subir un archivo";
          case "sync_error":
            return "La sincronización necesita atención";
          case "flood_wait":
            return params.waitMinutes
              ? `Telegram pidió esperar ${count(params.waitMinutes)} min`
              : "Telegram pidió esperar un momento";
          case "recovery_kit":
            return "Guarda tu kit de recuperación";
          case "inbox_failed":
            return "No se pudo importar algo de tu Bandeja";
          case "space_join_request":
            return `${params.name ?? "Alguien"} quiere entrar en ${params.space ?? "un espacio compartido"}`;
          case "space_joined":
            return `Ya estás en ${params.name ?? "el espacio compartido"}`;
          case "space_member_joined":
            return `${params.name ?? "Alguien"} ya está en ${params.space ?? "un espacio compartido"}`;
          case "space_removed":
            return params.by
              ? `${params.by} te quitó de ${params.name ?? "un espacio compartido"}`
              : `Ya no tienes acceso a ${params.name ?? "un espacio compartido"}`;
          case "space_closed":
            return params.by
              ? `${params.by} eliminó ${params.name ?? "un espacio compartido"}`
              : `Ya no tienes acceso a ${params.name ?? "un espacio compartido"}`;
          case "space_bulk_trash":
            return `${params.name ?? "Alguien"} movió ${params.count ? count(params.count) : "muchos"} elementos a la papelera de ${params.space ?? "un espacio compartido"}`;
          case "space_key_changed":
            return `La seguridad de ${params.name ?? "alguien"} cambió. Vuelve a verificar.`;
          case "space_keys_unreadable":
            return `Bento todavía no puede abrir ${params.space ?? "un espacio compartido"}`;
          default:
            return "Bento necesita tu atención";
        }
      },
      attentionBody: "Abre Bento para revisarlo.",
      attentionSummary: (value) => `Bento tiene ${count(value)} avisos para ti`,
      filesAdded: (value) => (value === 1 ? "1 archivo añadido a Bento" : `${count(value)} archivos añadidos a Bento`),
      filesFailed: (value) =>
        value === 1 ? "1 archivo no se pudo añadir." : `${count(value)} archivos no se pudieron añadir.`,
      filesNoneAdded: "No se pudieron añadir los archivos",
    },
    downloads: {
      saveTitle: "Guardar archivo",
      folderTitle: "Elegir dónde guardar los archivos",
      folderButton: "Guardar aquí",
    },
    pdf: {
      dialogTitle: "Guardar kit de recuperación",
      defaultFileName: "Kit de recuperación de Bento.pdf",
      filterName: "Documento PDF",
    },
    folderBackup: {
      menuLabel: "Respaldar con Bento",
      confirmTitle: (value) =>
        value === 1 ? "¿Respaldar esta carpeta con Bento?" : `¿Respaldar estas ${count(value)} carpetas con Bento?`,
      confirmDetail:
        "Bento subirá a tu nube todo lo que contiene y lo que añadas después. Si es mucho, puede tardar y ocupar " +
        "espacio en tu Telegram. Puedes quitarla cuando quieras en Ajustes › Respaldo.",
      confirm: "Respaldar",
      cancel: "Cancelar",
      added: (value) => (value === 1 ? "Bento respaldará esta carpeta" : `Bento respaldará ${count(value)} carpetas`),
      addedBody: "Verás el avance en Actividad.",
      failedTitle: (value) =>
        value === 1 ? "No se pudo respaldar la carpeta" : `No se pudieron respaldar ${count(value)} carpetas`,
      failure: (reason, name) => {
        switch (reason) {
          case "duplicate":
            return `«${name}» ya se está respaldando.`;
          case "overlap":
            return `«${name}» está dentro de una carpeta que ya respaldas, o la contiene.`;
          case "missing":
          case "not_directory":
          case "invalid":
            return `«${name}» no es una carpeta disponible.`;
          case "root":
            return "No se puede respaldar un disco entero; elige una carpeta.";
          case "unreadable":
            return `Bento no tiene permiso para leer «${name}».`;
          case "data_dir":
            return `«${name}» es parte de los datos de Bento.`;
          case "space_ended":
            return "Ese espacio compartido ya no está disponible.";
          case "space_not_ready":
            return "Ese espacio compartido todavía se está preparando. Inténtalo de nuevo en un rato.";
          case "not_ready":
            return "Abre Bento y termina de configurarlo, luego vuelve a intentarlo.";
          default:
            return `No se pudo añadir «${name}».`;
        }
      },
    },
    spaces: {
      personal: "Mi espacio",
      unnamed: "Espacio compartido",
      destination: (name) => `Guardar en: ${name}`,
      visibleTo: (name) => `Los verán todas las personas de ${name}.`,
      sendTitle: (value) =>
        value === 1 ? "¿Guardar 1 archivo en Bento?" : `¿Guardar ${count(value)} archivos en Bento?`,
      save: "Guardar",
      change: "Cambiar destino…",
      cancel: "Cancelar",
      chooseTitle: "¿Dónde quieres guardar?",
      chooseDetail: "Lo que guardes en un espacio compartido lo verán todas sus personas.",
      endedTitle: "El espacio que usabas ya no está. ¿Dónde quieres guardar?",
      endedDetail: "Lo que guardes en un espacio compartido lo verán todas sus personas.",
      backupDetail: (name) =>
        `Desde ahora, Bento guardará en ${name} las fotos y archivos nuevos de la carpeta. Los verán todas las personas ` +
        `de ${name}. Lo que la carpeta ya tiene no se envía. Puedes cambiarlo en Ajustes › Respaldo.`,
      onlyNew: "Solo las fotos y archivos nuevos. Verás el avance en Actividad.",
      filesAdded: (value, name) =>
        value === 1 ? `1 archivo añadido a ${name}` : `${count(value)} archivos añadidos a ${name}`,
      problem: (problem, name) =>
        problem === "space_ended"
          ? `${name} ya no está disponible.`
          : `${name} todavía se está preparando. Inténtalo de nuevo en un rato.`,
      news: (person, value, name) =>
        `${person ?? "Alguien"} añadió ${value === 1 ? "1 foto" : `${count(value)} fotos`} a ${name}`,
    },
  };
}

function english(locale: string): MainStrings {
  const count = (value: number) => formatCount(locale, value);
  const files = (value: number) => (value === 1 ? "1 file" : `${count(value)} files`);
  const withEta = (base: string, seconds: number | null) => {
    const remaining = eta(seconds, "less than 1 min");
    return remaining ? `${base} · ${remaining}` : base;
  };
  return {
    language: "en",
    locale,
    tray: {
      upToDate: "Everything is up to date",
      uploading: (value, seconds) => withEta(`Uploading ${files(value)}`, seconds),
      downloading: (value, seconds) => withEta(`Downloading ${files(value)}`, seconds),
      syncing: "Syncing…",
      paused: "Backup paused",
      offline: "Offline — will resume on its own",
      attention: "Bento needs your attention",
      starting: "Starting…",
      stopping: "Closing…",
      recovery: "Bento needs to restart",
      neutral: "Bento is open",
      tooltip: (status) => `Bento — ${status}`,
    },
    menu: {
      open: "Open Bento",
      pauseBackup: "Pause backup",
      resumeBackup: "Resume backup",
      restartToUpdate: "Restart to update",
      installUpdate: "Install update…",
      quit: "Quit",
    },
    appMenu: {
      view: "View",
    },
    notifications: {
      backgroundTitle: "Bento keeps running in the background",
      backgroundBody: (platform) =>
        platform === "darwin"
          ? "You can find it in the menu bar. Choose “Quit” to close it."
          : "You can find it in the system tray. Choose “Quit” to close it.",
      attentionTitle: (kind, params) => {
        switch (kind) {
          case "upload_failed":
            return "A file could not be uploaded";
          case "sync_error":
            return "Sync needs your attention";
          case "flood_wait":
            return params.waitMinutes
              ? `Telegram asked to wait ${count(params.waitMinutes)} min`
              : "Telegram asked to wait a moment";
          case "recovery_kit":
            return "Save your recovery kit";
          case "inbox_failed":
            return "Something in your Inbox could not be imported";
          case "space_join_request":
            return `${params.name ?? "Someone"} wants to join ${params.space ?? "a shared space"}`;
          case "space_joined":
            return `You are now in ${params.name ?? "the shared space"}`;
          case "space_member_joined":
            return `${params.name ?? "Someone"} is now in ${params.space ?? "a shared space"}`;
          case "space_removed":
            return params.by
              ? `${params.by} removed you from ${params.name ?? "a shared space"}`
              : `You no longer have access to ${params.name ?? "a shared space"}`;
          case "space_closed":
            return params.by
              ? `${params.by} deleted ${params.name ?? "a shared space"}`
              : `You no longer have access to ${params.name ?? "a shared space"}`;
          case "space_bulk_trash":
            return `${params.name ?? "Someone"} moved ${params.count ? count(params.count) : "many"} items to the trash of ${params.space ?? "a shared space"}`;
          case "space_key_changed":
            return `The security of ${params.name ?? "someone"} changed. Verify them again.`;
          case "space_keys_unreadable":
            return `Bento cannot open ${params.space ?? "a shared space"} yet`;
          default:
            return "Bento needs your attention";
        }
      },
      attentionBody: "Open Bento to review it.",
      attentionSummary: (value) => `Bento has ${count(value)} notices for you`,
      filesAdded: (value) => (value === 1 ? "1 file added to Bento" : `${count(value)} files added to Bento`),
      filesFailed: (value) =>
        value === 1 ? "1 file could not be added." : `${count(value)} files could not be added.`,
      filesNoneAdded: "The files could not be added",
    },
    downloads: {
      saveTitle: "Save file",
      folderTitle: "Choose where to save the files",
      folderButton: "Save here",
    },
    pdf: {
      dialogTitle: "Save recovery kit",
      defaultFileName: "Bento recovery kit.pdf",
      filterName: "PDF document",
    },
    folderBackup: {
      menuLabel: "Back up with Bento",
      confirmTitle: (value) =>
        value === 1 ? "Back up this folder with Bento?" : `Back up these ${count(value)} folders with Bento?`,
      confirmDetail:
        "Bento will upload everything in it to your cloud, and whatever you add later. If it is a lot, it can take " +
        "a while and use space in your Telegram. You can remove it any time in Settings › Backup.",
      confirm: "Back up",
      cancel: "Cancel",
      added: (value) => (value === 1 ? "Bento will back up this folder" : `Bento will back up ${count(value)} folders`),
      addedBody: "You can follow it in Activity.",
      failedTitle: (value) =>
        value === 1 ? "The folder could not be backed up" : `${count(value)} folders could not be backed up`,
      failure: (reason, name) => {
        switch (reason) {
          case "duplicate":
            return `“${name}” is already backed up.`;
          case "overlap":
            return `“${name}” is inside a folder you already back up, or contains one.`;
          case "missing":
          case "not_directory":
          case "invalid":
            return `“${name}” is not an available folder.`;
          case "root":
            return "A whole drive cannot be backed up; choose a folder.";
          case "unreadable":
            return `Bento is not allowed to read “${name}”.`;
          case "data_dir":
            return `“${name}” is part of Bento's own data.`;
          case "space_ended":
            return "That shared space is no longer available.";
          case "space_not_ready":
            return "That shared space is still getting ready. Try again in a while.";
          case "not_ready":
            return "Open Bento and finish setting it up, then try again.";
          default:
            return `“${name}” could not be added.`;
        }
      },
    },
    spaces: {
      personal: "My space",
      unnamed: "Shared space",
      destination: (name) => `Save in: ${name}`,
      visibleTo: (name) => `Everyone in ${name} will see them.`,
      sendTitle: (value) => (value === 1 ? "Save 1 file in Bento?" : `Save ${count(value)} files in Bento?`),
      save: "Save",
      change: "Change destination…",
      cancel: "Cancel",
      chooseTitle: "Where do you want to save?",
      chooseDetail: "Everyone in a shared space sees what you save there.",
      endedTitle: "The space you were using is gone. Where do you want to save?",
      endedDetail: "Everyone in a shared space sees what you save there.",
      backupDetail: (name) =>
        `From now on, Bento will save new photos and files of the folder in ${name}. Everyone in ${name} will see them. ` +
        "What the folder already has is not sent. You can change this in Settings › Backup.",
      onlyNew: "Only new photos and files. You can follow it in Activity.",
      filesAdded: (value, name) => (value === 1 ? `1 file added to ${name}` : `${count(value)} files added to ${name}`),
      problem: (problem, name) =>
        problem === "space_ended"
          ? `${name} is no longer available.`
          : `${name} is still getting ready. Try again in a while.`,
      news: (person, value, name) =>
        `${person ?? "Someone"} added ${value === 1 ? "1 photo" : `${count(value)} photos`} to ${name}`,
    },
  };
}
