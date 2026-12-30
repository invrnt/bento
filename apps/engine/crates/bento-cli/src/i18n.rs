//! CLI strings (Spanish default, English by dictionary). JSON output never depends on the language.

use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;

use serde_json::{Map, Value};

pub const LANGS: [&str; 2] = ["es", "en"];

fn index(table: &'static [(&'static str, &'static str)]) -> HashMap<&'static str, &'static str> {
    table.iter().copied().collect()
}

fn es_map() -> &'static HashMap<&'static str, &'static str> {
    static MAP: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    MAP.get_or_init(|| index(ES))
}

fn en_map() -> &'static HashMap<&'static str, &'static str> {
    static MAP: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    MAP.get_or_init(|| index(EN))
}

/// `ERRORS[lang]`: human messages for API/CLI error codes.
pub fn errors(lang: &str) -> &'static HashMap<&'static str, &'static str> {
    static ES_ERR: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    static EN_ERR: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    if lang == "en" {
        EN_ERR.get_or_init(|| index(ERRORS_EN))
    } else {
        ES_ERR.get_or_init(|| index(ERRORS_ES))
    }
}

/// Display text of a JSON value (what a message placeholder prints).
pub fn display_str(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => value_repr(other),
    }
}

/// Quoted representation of a JSON value (`'text'`, `None`, `True`).
pub fn value_repr(value: &Value) -> String {
    match value {
        Value::Null => "None".to_owned(),
        Value::Bool(true) => "True".to_owned(),
        Value::Bool(false) => "False".to_owned(),
        Value::Number(number) => {
            if let Some(int) = number.as_i64() {
                int.to_string()
            } else if let Some(int) = number.as_u64() {
                int.to_string()
            } else {
                let float = number.as_f64().unwrap_or(0.0);
                if float.fract() == 0.0 && float.abs() < 1e16 {
                    format!("{float:.1}")
                } else {
                    float.to_string()
                }
            }
        }
        Value::String(text) => {
            if text.contains('\'') && !text.contains('"') {
                format!("\"{text}\"")
            } else {
                format!("'{}'", text.replace('\\', "\\\\").replace('\'', "\\'"))
            }
        }
        Value::Array(items) => format!("[{}]", items.iter().map(value_repr).collect::<Vec<_>>().join(", ")),
        Value::Object(map) => format!(
            "{{{}}}",
            map.iter()
                .map(|(key, item)| format!("{}: {}", value_repr(&Value::String(key.clone())), value_repr(item)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// `str.format_map` with a mapping whose missing keys render as `?`. `None` when the template is malformed
/// (the caller falls back).
pub fn format_map(template: &str, params: &Map<String, Value>) -> Option<String> {
    let mut out = String::with_capacity(template.len());
    let mut chars = template.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '{' => {
                if chars.peek() == Some(&'{') {
                    chars.next();
                    out.push('{');
                    continue;
                }
                let mut field = String::new();
                let mut closed = false;
                for inner in chars.by_ref() {
                    if inner == '}' {
                        closed = true;
                        break;
                    }
                    if inner == '{' {
                        return None;
                    }
                    field.push(inner);
                }
                if !closed {
                    return None;
                }
                let (name, spec) = match field.split_once(':') {
                    Some((name, spec)) => (name, Some(spec)),
                    None => (field.as_str(), None),
                };
                let name = name.split_once('!').map_or(name, |(head, _)| head);
                if name.is_empty() || name.chars().all(|c| c.is_ascii_digit()) {
                    // Positional fields need positional args, which format_map never has.
                    return None;
                }
                let key = name.split(['.', '[']).next().unwrap_or(name);
                let text = params.get(key).map_or_else(|| "?".to_owned(), display_str);
                match spec {
                    Some(spec) if !spec.is_empty() => out.push_str(&apply_spec(&text, spec)?),
                    _ => out.push_str(&text),
                }
            }
            '}' => {
                if chars.peek() == Some(&'}') {
                    chars.next();
                    out.push('}');
                } else {
                    return None;
                }
            }
            other => out.push(other),
        }
    }
    Some(out)
}

/// The tiny subset of format specs the catalog could use (`,` thousands); anything else is left as is.
fn apply_spec(text: &str, spec: &str) -> Option<String> {
    if spec == "," {
        let value: i64 = text.parse().ok()?;
        let digits = value.unsigned_abs().to_string();
        let mut grouped = String::new();
        for (index, digit) in digits.chars().enumerate() {
            if index > 0 && (digits.len() - index) % 3 == 0 {
                grouped.push(',');
            }
            grouped.push(digit);
        }
        return Some(if value < 0 { format!("-{grouped}") } else { grouped });
    }
    Some(text.to_owned())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Translator {
    pub lang: &'static str,
}

impl Default for Translator {
    fn default() -> Self {
        Self { lang: "es" }
    }
}

impl Translator {
    pub fn new(lang: &str) -> Self {
        Self {
            lang: if lang == "en" { "en" } else { "es" },
        }
    }

    fn strings(&self) -> &'static HashMap<&'static str, &'static str> {
        if self.lang == "en" { en_map() } else { es_map() }
    }

    fn template(&self, key: &str) -> String {
        self.strings()
            .get(key)
            .or_else(|| es_map().get(key))
            .map_or_else(|| key.to_owned(), |text| (*text).to_owned())
    }

    /// `translator(key)` without parameters (placeholders render as `?`).
    pub fn t(&self, key: &str) -> String {
        self.t_map(key, &Map::new())
    }

    /// `translator(key, name=value, ...)`.
    pub fn t_with(&self, key: &str, params: &[(&str, String)]) -> String {
        let map: Map<String, Value> = params
            .iter()
            .map(|(name, value)| ((*name).to_owned(), Value::String(value.clone())))
            .collect();
        self.t_map(key, &map)
    }

    /// `translator(key, **params)` with JSON values (rendered as display text).
    pub fn t_map(&self, key: &str, params: &Map<String, Value>) -> String {
        let template = self.template(key);
        format_map(&template, params).unwrap_or(template)
    }

    pub fn has(&self, key: &str) -> bool {
        self.strings().contains_key(key)
    }

    pub fn error_message(&self, code: &str, fallback: &str, details: &Map<String, Value>) -> String {
        let Some(template) = errors(self.lang).get(code) else {
            return if fallback.is_empty() {
                code.to_owned()
            } else {
                fallback.to_owned()
            };
        };
        let mut params = details.clone();
        params.insert("message".to_owned(), Value::String(fallback.to_owned()));
        format_map(template, &params).unwrap_or_else(|| {
            if fallback.is_empty() {
                code.to_owned()
            } else {
                fallback.to_owned()
            }
        })
    }

    /// The human title of an activity attention item (`title_key` + `params`), or its kind.
    pub fn attention(&self, item: &Value) -> String {
        let title_key = item.get("title_key").filter(|value| truthy(value)).map(display_str);
        let kind = item.get("kind").map_or_else(|| "None".to_owned(), display_str);
        let key = title_key.unwrap_or_else(|| format!("activity.attention.{kind}"));
        let params = item
            .get("params")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if self.has(&key) {
            // Some of these name people of a shared space, who choose their own name.
            crate::commands::space_scope::safe_text(&self.t_map(&key, &params))
        } else {
            kind
        }
    }
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|float| float != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

/// `--lang`, then `BENTO_LANG`, then the profile preference, then `LANG`/`LC_*`; Spanish by default.
pub fn detect_lang(
    explicit: Option<&str>,
    environ: &HashMap<String, String>,
    config_file: Option<&Path>,
) -> &'static str {
    if let Some(lang) = explicit.and_then(known_lang) {
        return lang;
    }
    let configured: String = environ
        .get("BENTO_LANG")
        .map(|value| value.trim().to_lowercase())
        .unwrap_or_default();
    let configured: String = configured.chars().take(2).collect();
    if let Some(lang) = known_lang(&configured) {
        return lang;
    }
    if let Some(path) = config_file {
        if let Some(data) = crate::profiles::read_json(path) {
            if let Some(lang) = data.get("lang").and_then(Value::as_str).and_then(known_lang) {
                return lang;
            }
        }
    }
    for name in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        let value = environ
            .get(name)
            .map(|value| value.trim().to_lowercase())
            .unwrap_or_default();
        if !value.is_empty() {
            return if value.starts_with("en") { "en" } else { "es" };
        }
    }
    "es"
}

fn known_lang(value: &str) -> Option<&'static str> {
    match value {
        "es" => Some("es"),
        "en" => Some("en"),
        _ => None,
    }
}

pub static ES: &[(&str, &str)] = &[
    (
        "app.description",
        "Bento: tu nube privada y cifrada en tu propia cuenta de Telegram.",
    ),
    (
        "app.epilog",
        "Empieza con `bento setup`. Agentes de IA: `bento guide` y `bento commands --json`.",
    ),
    ("app.command_metavar", "COMANDO"),
    ("app.subcommand_required", "Falta el subcomando"),
    ("app.interrupted", "Interrumpido"),
    ("error.prefix", "Error"),
    ("error.candidates", "Coincidencias (usa id:…):"),
    ("error.next", "Siguiente paso: {command}"),
    ("prompt.yes_no", "[s/N]"),
    ("prompt.yes_no_default_yes", "[S/n]"),
    ("yes", "sí"),
    ("no", "no"),
    ("target.url", "API"),
    ("target.desktop", "app de escritorio"),
    ("target.daemon", "daemon"),
    ("target.started", "Bento se inició en segundo plano (perfil {profile})."),
    ("storage.local", "solo este equipo (sin Telegram)"),
    ("storage.telegram", "Telegram (cifrado)"),
    ("storage.fake", "Telegram simulado (pruebas)"),
    ("storage.None", "-"),
    ("col.type", "TIPO"),
    ("col.name", "NOMBRE"),
    ("col.size", "TAMAÑO"),
    ("col.modified", "MODIFICADO"),
    ("col.created", "Creado"),
    ("col.state", "ESTADO"),
    ("col.id", "ID"),
    ("col.path", "RUTA"),
    ("col.reason", "MOTIVO"),
    ("col.deleted", "BORRADO"),
    ("col.purge", "SE ELIMINA"),
    ("col.folder", "CARPETA"),
    ("col.files", "ARCHIVOS"),
    ("col.pending", "PENDIENTE"),
    ("col.scanned", "REVISADA"),
    ("col.kind", "CLASE"),
    ("col.platform", "SISTEMA"),
    ("col.seen", "VISTO"),
    ("col.notes", "NOTAS"),
    ("col.attempts", "INTENTOS"),
    ("col.error", "ERROR"),
    ("col.date", "FECHA"),
    ("col.default", "POR DEFECTO"),
    ("col.favorite", "Favorito"),
    ("col.items", "ELEMENTOS"),
    ("col.key", "CLAVE"),
    ("col.value", "VALOR"),
    ("col.source", "ORIGEN"),
    ("col.locked", "BLOQUEADO"),
    ("col.choices", "OPCIONES"),
    ("col.taken", "Tomada"),
    ("col.progress", "PROGRESO"),
    ("kind.root", "raíz"),
    ("kind.folder", "carpeta"),
    ("kind.asset", "archivo"),
    ("kind.image", "imagen"),
    ("kind.photo", "foto"),
    ("kind.video", "video"),
    ("kind.document", "documento"),
    ("kind.pdf", "PDF"),
    ("kind.pdf_page", "página PDF"),
    ("kind.ocr_block", "texto OCR"),
    ("kind.audio", "audio"),
    ("kind.album", "álbum"),
    ("kind.other", "otro"),
    ("state.created", "recibido"),
    ("state.blob_stored", "guardado"),
    ("state.metadata_extracted", "procesando"),
    ("state.thumbnail_pending", "procesando"),
    ("state.thumbnail_ready", "procesando"),
    ("state.ocr_pending", "leyendo texto"),
    ("state.ocr_ready", "procesando"),
    ("state.embedding_pending", "indexando"),
    ("state.embedding_ready", "indexando"),
    ("state.indexed", "listo"),
    ("state.partial_failed", "con avisos"),
    ("state.failed", "falló"),
    ("state.None", "-"),
    ("ls.empty", "{path} está vacía."),
    ("ls.more", "Hay más elementos: usa --all o --cursor."),
    ("tree.summary", "{folders} carpetas, {files} archivos"),
    (
        "tree.truncated",
        "El árbol se recortó: usa --depth menor o una ruta más concreta.",
    ),
    ("mkdir.created", "Creada: {path}"),
    ("mkdir.exists", "Ya existía: {path}"),
    ("mv.done", "{source} → {target}"),
    ("rm.done", "A la papelera: {path}"),
    (
        "rm.undo",
        "Para deshacer: bento trash restore id:<ID> (ver `bento trash`).",
    ),
    ("find.empty", "Sin resultados."),
    ("upload.scanning", "Revisando archivos…"),
    ("upload.progress", "Subiendo"),
    ("upload.duplicate", "= {local} ya está en {path}"),
    ("upload.planned", "+ {local}"),
    (
        "upload.summary",
        "Subidos: {uploaded} · ya estaban: {duplicates} · omitidos: {skipped} · con error: {failed} · {size}",
    ),
    (
        "upload.dry_run_summary",
        "Simulación: se subirían {planned} ({size}) · ya estaban: {duplicates} · omitidos: {skipped}",
    ),
    (
        "upload.remote_hint",
        "Bento los cifra y los sube a Telegram en segundo plano: `bento activity`.",
    ),
    (
        "upload.waiting_remote",
        "Esperando a que las copias cifradas lleguen a Telegram…",
    ),
    ("download.progress", "Descargando"),
    ("download.exists", "Ya existe, no se sobrescribe: {local}"),
    (
        "download.summary",
        "Descargados: {downloaded} · omitidos: {skipped} · con error: {failed} · {size}",
    ),
    (
        "download.overwrite_hint",
        "Usa --overwrite para reemplazar archivos existentes.",
    ),
    ("photos.empty", "Aún no hay fotos."),
    ("albums.empty", "Aún no hay álbumes."),
    ("albums.created", "Álbum creado: {name} (id:{id})"),
    ("albums.added", "{path} → álbum «{album}»"),
    ("albums.removed", "{path} quitado del álbum «{album}»"),
    ("favorite.on", "★ {path}"),
    ("favorite.off", "☆ {path}"),
    ("trash.empty", "La papelera está vacía."),
    ("telemetry.level", "Nivel"),
    ("telemetry.level.off", "Apagadas"),
    ("telemetry.level.minimal", "Mínimas (seudónimas, sin contenido)"),
    ("telemetry.source", "Por qué"),
    ("telemetry.source.default", "Valor por defecto"),
    ("telemetry.source.saved", "Lo elegiste tú"),
    ("telemetry.source.do_not_track", "DO_NOT_TRACK está activo"),
    ("telemetry.source.environment", "BENTO_TELEMETRY lo fija"),
    (
        "telemetry.source.automation",
        "Compilación de desarrollo o entorno automatizado",
    ),
    ("telemetry.sent", "Envíos en 30 días"),
    ("telemetry.last", "Último envío"),
    ("telemetry.install", "Seudónimo"),
    (
        "telemetry.more",
        "Qué se envía: https://github.com/invrnt/bento/blob/main/docs/user/es/telemetria.md · bento telemetry status --json",
    ),
    ("webdav.serving", "Servidor WebDAV de solo lectura en {url}"),
    ("webdav.space", "Espacio: {space}"),
    (
        "webdav.credentials",
        "Usuario: {username} · Contraseña: {password} (solo se muestra ahora)",
    ),
    ("webdav.connect", "Cómo conectarte:"),
    (
        "webdav.windows",
        "  Windows: Explorador ▸ Este equipo ▸ Conectar a unidad de red ▸ \\\\{host}@{port}\\DavWWWRoot (o {url})",
    ),
    (
        "webdav.macos",
        "  macOS:   Finder ▸ Ir ▸ Conectarse al servidor (⌘K) ▸ {url}",
    ),
    ("webdav.linux", "  Linux:   Archivos ▸ Otras ubicaciones ▸ {url}"),
    (
        "webdav.rclone",
        "  rclone:  rclone lsf --webdav-url {url} :webdav:Files",
    ),
    (
        "webdav.read_only",
        "Solo lectura: /Files es tu unidad y /Photos tus fotos por año y mes. Nada se puede cambiar ni borrar desde aquí.",
    ),
    (
        "webdav.remote",
        "La contraseña viaja sin cifrar (HTTP): úsalo solo en redes de confianza.",
    ),
    (
        "webdav.any_address",
        "Desde otros dispositivos usa la dirección de red de este equipo en lugar de {host}.",
    ),
    ("webdav.stop", "Pulsa Ctrl+C para detenerlo."),
    ("webdav.stopped", "Servidor WebDAV detenido."),
    ("webdav.bad_port", "El puerto debe estar entre 0 y 65535"),
    (
        "webdav.bad_bind",
        "--bind necesita una dirección IP (por ejemplo 127.0.0.1) o localhost",
    ),
    (
        "webdav.remote_needs_flag",
        "Escuchar fuera de este equipo expone tu biblioteca a la red: añade --allow-remote para hacerlo (se pedirá una contraseña generada)",
    ),
    ("trash.restored", "Restaurados: {count}"),
    ("trash.purged", "Eliminados para siempre: {count}"),
    (
        "trash.confirm_purge",
        "¿Eliminar para siempre {count} elemento(s)? No se puede deshacer.",
    ),
    (
        "trash.confirm_empty",
        "¿Vaciar la papelera? Todo se eliminará para siempre.",
    ),
    (
        "backup.empty",
        "No hay carpetas con respaldo automático. Prueba `bento backup suggestions`.",
    ),
    ("backup.no_suggestions", "No hay sugerencias."),
    ("backup.disabled", "pausada"),
    ("backup.state.idle", "al día"),
    ("backup.state.scanning", "revisando"),
    ("backup.state.uploading", "subiendo"),
    ("backup.state.paused", "en pausa"),
    ("backup.state.error", "con error"),
    ("backup.added_hint", "Bento subirá esta carpeta y vigilará los cambios."),
    (
        "backup.removed",
        "La carpeta ya no se respalda (lo subido se conserva).",
    ),
    ("backup.policy.paused", "En pausa"),
    ("backup.policy.pause_on_battery", "Pausar con batería"),
    ("backup.policy.bandwidth", "Límite de subida"),
    ("backup.policy.unlimited", "sin límite"),
    ("backup.policy.on_battery", "Con batería ahora"),
    ("backup.policy.effective", "Estado"),
    ("backup.policy.paused_now", "en pausa"),
    ("backup.policy.active", "activo"),
    ("sync.state", "Sincronización"),
    ("sync.pending", "Cambios por enviar"),
    ("sync.last_push", "Último envío"),
    ("sync.last_pull", "Última recepción"),
    ("sync.bootstrap", "Descargando tu biblioteca"),
    ("sync.waiting_until", "Esperando hasta"),
    ("sync.error", "Problema"),
    ("sync.requested", "Sincronizando ahora."),
    (
        "sync.local_only",
        "Este Bento no usa Telegram: no hay nada que sincronizar.",
    ),
    ("sync.state.disabled", "desactivada"),
    ("sync.state.idle", "al día"),
    ("sync.state.syncing", "sincronizando"),
    ("sync.state.bootstrapping", "descargando tu biblioteca"),
    ("sync.state.offline", "sin conexión"),
    ("sync.state.paused", "en pausa"),
    ("sync.state.waiting", "esperando a Telegram"),
    ("sync.state.error", "con error"),
    ("activity.uploads", "Subidas"),
    ("activity.downloads", "Descargas"),
    ("activity.summary.up_to_date", "Todo al día."),
    ("activity.summary.uploading", "Subiendo a Telegram…"),
    ("activity.summary.downloading", "Descargando…"),
    ("activity.summary.syncing", "Sincronizando…"),
    ("activity.summary.paused", "En pausa."),
    ("activity.summary.offline", "Sin conexión con Telegram."),
    ("activity.summary.attention", "Hay algo que revisar:"),
    (
        "activity.attention.upload_failed",
        "Hay archivos que no se pudieron subir (`bento jobs --state failed`).",
    ),
    ("activity.attention.sync_error", "La sincronización tiene un problema."),
    (
        "activity.attention.flood_wait",
        "Telegram pidió esperar un poco; Bento reintentará solo.",
    ),
    (
        "activity.attention.recovery_kit",
        "Guarda tu kit de recuperación (`bento vault recovery rotate`).",
    ),
    (
        "activity.attention.inbox_failed",
        "Algunos archivos compartidos no se pudieron recibir.",
    ),
    (
        "activity.attention.new_device",
        "Se añadió «{name}» a tu nube. Si no fuiste tú: `bento devices`.",
    ),
    (
        "activity.attention.device_removed",
        "Otro dispositivo quitó este. Únete de nuevo con `bento join CÓDIGO`.",
    ),
    (
        "activity.attention.clock_skew",
        "Ajusta la fecha y hora de este equipo (automática).",
    ),
    ("jobs.empty", "No hay tareas."),
    ("jobs.retried", "Tarea reintentada: {id}"),
    ("reindex.queued", "Reindexado en cola ({count})."),
    ("index.repair_queued", "Reparación del índice en cola ({id})."),
    (
        "index.repair_running",
        "Ya hay una reparación en curso ({id}); no se encoló otra.",
    ),
    (
        "index.estimate_all",
        "Rehacer todo vuelve a analizar {files} archivos. Estimado: {time} de CPU.",
    ),
    ("index.confirm_all", "¿Rehacer todo el índice desde cero?"),
    (
        "index.cancelled",
        "Reparación cancelada ({count} tareas quitadas de la cola).",
    ),
    ("index.no_repair", "No hay ninguna reparación en curso."),
    ("status.target", "Bento"),
    ("status.storage", "Almacenamiento"),
    ("status.account", "Telegram"),
    ("status.vault", "Nube"),
    ("status.files", "Archivos"),
    ("status.devices", "Dispositivos"),
    ("status.sync", "Sincronización"),
    (
        "login.qr_title",
        "Escanea este código con Telegram en tu teléfono: Ajustes → Dispositivos → Vincular dispositivo.",
    ),
    ("login.qr_refreshed", "El código anterior caducó. Escanea este:"),
    ("login.qr_hint", "Esperando a que confirmes en tu teléfono…"),
    (
        "login.code_sent",
        "Telegram te envió un código (revisa la app de Telegram).",
    ),
    ("login.code_prompt", "Código de Telegram:"),
    ("login.password_prompt", "Contraseña de verificación en dos pasos:"),
    ("login.password_hint", "Pista de la contraseña: {hint}"),
    ("login.password_stdin_tty", "Escribe la contraseña y pulsa Enter."),
    ("login.done", "Conectado a Telegram como {account}."),
    ("login.pending", "Inicio de sesión pendiente ({step})."),
    (
        "logout.confirm",
        "¿Cerrar la sesión de Telegram en este Bento? Tu biblioteca local se conserva.",
    ),
    (
        "logout.done",
        "Sesión de Telegram cerrada. Tu biblioteca local se conserva.",
    ),
    ("vault.state", "Estado"),
    ("vault.kit", "Kit de recuperación"),
    ("vault.kit_saved", "guardado"),
    ("vault.kit_missing", "sin confirmar"),
    (
        "vault.kit_stale",
        "Tu kit de recuperación es antiguo: genera uno nuevo con `bento vault recovery rotate`.",
    ),
    ("vault.state.local_only", "solo este equipo"),
    ("vault.state.signed_out", "sin sesión de Telegram"),
    ("vault.state.no_vault", "todavía no creada"),
    (
        "vault.state.locked",
        "existe, pero este dispositivo aún no tiene acceso",
    ),
    ("vault.state.bootstrapping", "descargando tu biblioteca"),
    ("vault.state.ready", "lista"),
    ("vault.state.None", "-"),
    (
        "vault.reason.session_closed",
        "La sesión de Telegram de este dispositivo se cerró: vuelve a iniciar sesión.",
    ),
    (
        "vault.reason.device_removed",
        "Otro dispositivo quitó este. Únete de nuevo con un código o tu código de recuperación.",
    ),
    ("vault.created", "Tu nube Bento está lista."),
    ("vault.recovery_prompt", "Código de recuperación:"),
    (
        "recovery.title",
        "Tu código de recuperación (guárdalo; no se volverá a mostrar):",
    ),
    (
        "recovery.explain",
        "Con él recuperas tus archivos si pierdes todos tus dispositivos. Escríbelo en papel o guárdalo en tu gestor de contraseñas.",
    ),
    ("recovery.qr_title", "También puedes guardar este QR:"),
    (
        "recovery.confirm_prompt",
        "Escribe el código completo, tal como lo guardaste, para confirmar que está bien copiado (Enter para más tarde):",
    ),
    (
        "recovery.confirm_mismatch",
        "No coincide. Revisa cada grupo del código.",
    ),
    (
        "recovery.confirm_later",
        "Puedes confirmarlo después con `bento vault recovery confirm CÓDIGO`.",
    ),
    (
        "recovery.confirm_rotate",
        "¿Generar un kit de recuperación nuevo? El anterior dejará de funcionar y cambiarán las claves de la bóveda y de tus espacios compartidos; tus otros equipos se actualizan solos.",
    ),
    ("recovery.rotated", "Código de recuperación nuevo generado."),
    ("recovery.valid", "El código es válido."),
    ("recovery.invalid", "El código no es válido."),
    ("recovery.confirmed", "Kit de recuperación confirmado."),
    ("key.passphrase_prompt", "Contraseña de la clave de este equipo:"),
    (
        "key.passphrase_current",
        "Contraseña actual de la clave de este equipo:",
    ),
    ("key.passphrase_new", "Nueva contraseña (mínimo 8 caracteres):"),
    ("key.passphrase_repeat", "Repítela:"),
    (
        "key.passphrase_wrong",
        "Esa contraseña no abre la clave de este equipo.",
    ),
    ("key.passphrase_short", "Usa al menos 8 caracteres."),
    ("key.passphrase_differ", "No coinciden. Inténtalo otra vez."),
    (
        "key.protected",
        "La clave de este equipo quedó protegida. Bento pedirá la contraseña cada vez que arranque: tras un reinicio, ejecuta `bento daemon start`. Si la olvidas, entra de nuevo con tu kit de recuperación.",
    ),
    (
        "key.unprotected",
        "Se quitó la contraseña. La clave vuelve a estar en un archivo junto a los datos.",
    ),
    (
        "key.state.protected",
        "La clave de este equipo está protegida con una contraseña.",
    ),
    (
        "key.state.file",
        "La clave de este equipo está en un archivo junto a los datos. Protégela con `bento key protect`.",
    ),
    ("key.state.none", "Este perfil aún no tiene clave."),
    (
        "service.key_protected",
        "La clave de este equipo tiene contraseña, así que el servicio no puede arrancar solo tras un reinicio. Ejecuta `bento daemon start` para escribirla, o guarda la contraseña en un archivo fuera de la carpeta de datos y apunta BENTO_KEY_PASSPHRASE_FILE a él.",
    ),
    (
        "setup.key_warning",
        "Este equipo no tiene llavero del sistema: tus claves y tu sesión de Telegram están en {path}. Quien copie esa carpeta (por ejemplo, en un respaldo) puede abrir tu nube. Protégela con `bento key protect` o no la respaldes sin cifrar.",
    ),
    ("pair.code_title", "Código para añadir otro dispositivo:"),
    ("pair.code_how", "En el otro equipo ejecuta:  bento join {code}"),
    (
        "pair.show_code_title",
        "Código para añadir este dispositivo a tu Bento:",
    ),
    (
        "pair.show_code_how",
        "En un equipo que ya tiene tu Bento ejecuta:  bento pair add {code}  (o escanéalo en Ajustes → Dispositivos → Añadir)",
    ),
    ("pair.web_link", "O abre en el otro equipo: {link}"),
    ("pair.link", "Enlace: {link}"),
    ("pair.qr_title", "O escanea este QR con el otro dispositivo:"),
    ("pair.expires_at", "El código caduca a las {time}."),
    ("pair.waiting_guest", "Esperando al otro dispositivo…"),
    ("pair.peer_connected", "Se conectó «{peer}»."),
    ("pair.sas_host", "Comprueba que el otro dispositivo muestra:  {sas}"),
    ("pair.sas_guest", "Confirma en tu otro dispositivo que ves:  {sas}"),
    ("pair.sas_fallback", "Tu otro dispositivo debe mostrar:  {sas}"),
    ("pair.sas_question", "¿Coinciden los emojis?"),
    (
        "pair.number_host",
        "El dispositivo nuevo muestra un número de dos cifras.",
    ),
    (
        "pair.number_question",
        "Escribe el número que ves en el dispositivo nuevo (vacío para rechazar)",
    ),
    (
        "pair.number_guest",
        "Tu otro dispositivo te pedirá un número: escribe {number}  (emojis: {sas})",
    ),
    ("pair.number_confirm", "¿Escribiste {number} en tu otro dispositivo?"),
    ("pair.host_done", "Listo: «{peer}» ya tiene acceso a tu nube."),
    (
        "pair.follow_hint",
        "Sigue la vinculación con `bento pair status {id}` o usa `bento pair --wait`.",
    ),
    ("pair.joining", "Conectando con tu otro dispositivo…"),
    (
        "pair.telegram_login_title",
        "Este equipo necesita tu cuenta de Telegram. Escanea con Telegram en tu teléfono:",
    ),
    ("pair.bootstrapping", "Descargando tu biblioteca: {done}/{total}"),
    ("pair.join_done", "¡Listo! Este dispositivo ya está en tu nube Bento."),
    (
        "pair.request_sent",
        "Solicitud enviada. Ábrela en otro dispositivo (Ajustes → Dispositivos) y compara los emojis.",
    ),
    ("pair.no_requests", "No hay solicitudes pendientes."),
    ("pair.state", "Estado"),
    ("pair.code", "Código"),
    ("pair.peer", "Dispositivo"),
    ("pair.sas", "Emojis"),
    ("pair.expires", "Caduca"),
    ("pair.state.waiting", "esperando al otro dispositivo"),
    ("pair.state.connected", "conectado"),
    ("pair.state.awaiting_approval", "esperando aprobación"),
    ("pair.state.approving", "aprobando"),
    ("pair.state.needs_telegram_login", "necesita iniciar sesión en Telegram"),
    ("pair.state.bootstrapping", "descargando la biblioteca"),
    ("pair.state.completed", "completada"),
    ("pair.state.rejected", "rechazada"),
    ("pair.state.failed", "falló"),
    ("pair.state.expired", "caducada"),
    ("pair.state.cancelled", "cancelada"),
    ("devices.empty", "No hay dispositivos."),
    ("devices.this", "este"),
    ("devices.review", "revisar"),
    ("devices.removed", "eliminado"),
    ("devices.renamed", "Nombre cambiado: {name}"),
    ("devices.acknowledged", "Revisado: {name}"),
    ("devices.remove_recipients", "Recibirán las llaves nuevas:"),
    (
        "devices.remove_confirm",
        "¿Eliminar el dispositivo {id}? Se rotarán las llaves y se generará un código de recuperación nuevo.",
    ),
    (
        "devices.removed_done",
        "Dispositivos eliminados: {count}. Guarda el código de recuperación nuevo.",
    ),
    ("setup.welcome", "¡Hola! Vamos a dejar tu nube Bento lista."),
    ("setup.target", "Usando: {kind} ({url})"),
    (
        "setup.local_only",
        "Este Bento guarda todo solo en este equipo (sin Telegram). No hace falta configurar nada más.",
    ),
    (
        "setup.login_intro",
        "Paso 1: conecta tu cuenta de Telegram. Tus archivos se guardan cifrados en ella; nadie más puede verlos.",
    ),
    (
        "setup.no_vault_intro",
        "Tu cuenta aún no tiene una nube Bento. La crearemos ahora en tu Telegram, cifrada de extremo a extremo.",
    ),
    ("setup.create_question", "¿Crear tu nube Bento?"),
    (
        "setup.locked_intro",
        "Tu cuenta ya tiene una nube Bento. Para dar acceso a este dispositivo:",
    ),
    (
        "setup.locked_option_code",
        "  1) Tengo un código de otro dispositivo (en ese equipo: `bento pair` o Ajustes → Dispositivos → Añadir)",
    ),
    (
        "setup.locked_option_request",
        "  2) Pedir acceso a mis otros dispositivos por Telegram",
    ),
    ("setup.locked_option_recovery", "  3) Usar mi código de recuperación"),
    ("setup.locked_choice", "Elige 1, 2 o 3:"),
    ("setup.code_prompt", "Código (p. ej. K7Q2-MXR9-T4WA):"),
    ("setup.ready", "Tu nube Bento está lista en este dispositivo."),
    (
        "setup.ready_hint",
        "Prueba: `bento upload ~/Imágenes --to /Fotos`, `bento ls`, `bento status`.",
    ),
    (
        "setup.step.telegram_login",
        "Falta conectar Telegram. En una terminal ejecuta:",
    ),
    ("setup.step.create_vault", "Falta crear tu nube Bento:"),
    (
        "setup.step.join_vault",
        "Tu cuenta ya tiene una nube; da acceso a este dispositivo con:",
    ),
    ("setup.reason.signed_out", "Bento no está conectado a Telegram."),
    ("setup.reason.no_vault", "Tu nube Bento todavía no existe."),
    (
        "setup.reason.locked",
        "Este dispositivo todavía no tiene acceso a tu nube.",
    ),
    (
        "setup.reason.telegram_not_available",
        "Esta instalación no puede usar Telegram (faltan las credenciales de la app).",
    ),
    ("telegram.no_chats", "No hay chats."),
    ("telegram.no_media", "No hay archivos en ese chat."),
    (
        "share.warning",
        "Atención: se enviará una copia SIN CIFRAR que Telegram y el destinatario podrán ver.",
    ),
    ("share.confirm", "¿Enviar {path} al chat {chat}?"),
    ("share.sent", "Enviado: {path}"),
    (
        "import.queued",
        "Importación en cola: {count} archivo(s) (tarea {job}).",
    ),
    (
        "takeout.preview",
        "{photos} fotos · {videos} videos · {albums} álbumes · {favorites} favoritas",
    ),
    (
        "takeout.preview_trash",
        "{count} en la papelera de Google Fotos (no se importan)",
    ),
    (
        "takeout.progress",
        "{done}/{total} · {imported} importadas · {duplicates} ya estaban en Bento · {failed} con error",
    ),
    ("takeout.status.done", "Importación terminada."),
    ("takeout.status.cancelled", "Importación cancelada."),
    ("takeout.status.failed", "La importación falló."),
    (
        "takeout.status.paused",
        "Importación en pausa: reanúdala con «bento import takeout --resume {id}».",
    ),
    (
        "takeout.status.source_missing",
        "Falta un archivo del Takeout: vuelve a conectarlo y reanuda con «bento import takeout --resume {id}».",
    ),
    ("takeout.planning", "Leyendo el Takeout…"),
    ("takeout.none", "No hay importaciones de Google Fotos."),
    (
        "takeout.reason.storage_full",
        "En pausa: el disco de Bento está lleno. Libera espacio y reanuda con «bento import takeout --resume {id}».",
    ),
    (
        "takeout.reason.storage_unavailable",
        "En pausa: Bento no puede escribir en su almacenamiento. Reanuda con «bento import takeout --resume {id}».",
    ),
    (
        "takeout.reason.not_a_takeout",
        "La importación falló: estos archivos no tienen una carpeta de Google Fotos.",
    ),
    (
        "takeout.reason.not_found",
        "La importación falló: no se encuentra un archivo del Takeout.",
    ),
    (
        "takeout.reason.unreadable_zip",
        "La importación falló: un zip del Takeout no se puede leer.",
    ),
    (
        "takeout.reason.too_many_entries",
        "La importación falló: el Takeout tiene demasiados archivos.",
    ),
    ("settings.saved", "Guardado: {keys}"),
    ("settings.restart", "Se reiniciará: {services}"),
    ("addons.state.not_installed", "sin instalar"),
    ("addons.state.downloading", "descargando"),
    ("addons.state.verifying", "verificando"),
    ("addons.state.ready", "listo"),
    ("addons.state.error", "error"),
    ("addons.installing", "Instalando el complemento {id}…"),
    ("addons.progress", "{id}"),
    ("addons.verifying", "Verificando {id}…"),
    ("addons.ready", "{id} está listo ({source})."),
    (
        "addons.install_started",
        "{id}: {state}. Síguelo con `bento addons list`.",
    ),
    (
        "addons.confirm_remove",
        "¿Quitar el complemento {id}? Puedes volver a instalarlo después.",
    ),
    ("addons.removed", "{id}: {state}."),
    (
        "daemon.running",
        "Bento (perfil {profile}) está en marcha en {url} (pid {pid}).",
    ),
    ("daemon.unhealthy", "No responde todavía; mira `bento daemon logs`."),
    ("daemon.stopped", "Bento (perfil {profile}) no está en marcha."),
    ("daemon.stop_done", "Bento (perfil {profile}) se detuvo."),
    ("daemon.not_running", "Bento (perfil {profile}) no estaba en marcha."),
    ("service.written", "Servicio escrito en {path}"),
    ("service.run_these", "Actívalo con:"),
    ("service.removed", "Servicio eliminado: {path}. Desactívalo con:"),
    ("service.absent", "No había servicio en {path}."),
    ("version.api", "API {version} ({kind})"),
    ("upgrade.up_to_date", "La CLI de bento ya está al día ({current})."),
    (
        "upgrade.available",
        "Hay una versión nueva de bento: {latest} (tienes {current}).",
    ),
    ("upgrade.run_upgrade", "Actualiza con: bento upgrade"),
    ("upgrade.installing", "Actualizando bento {current} → {latest}…"),
    ("upgrade.done", "bento se actualizó a {latest} (antes {current})."),
    (
        "upgrade.restart_daemon",
        "El daemon sigue con la versión anterior; reinícialo con: bento daemon restart",
    ),
    (
        "upgrade.started_window",
        "La actualización a {latest} sigue en una ventana nueva de PowerShell; ciérrala cuando termine.",
    ),
    ("upgrade.press_enter", "Pulsa Enter para cerrar"),
    (
        "upgrade.manual_deb",
        "bento {current} se instaló con el paquete .deb. Para pasar a {latest}, ejecuta:",
    ),
    (
        "upgrade.manual_unknown",
        "Esta copia de bento no la instaló el instalador, así que no se puede actualizar sola. Para instalar {latest}, ejecuta:",
    ),
    ("config.saved", "Preferencia guardada."),
    ("doctor.cli", "CLI"),
    ("doctor.target", "Conexión con Bento"),
    ("doctor.version", "Versión de la API"),
    ("doctor.health", "Salud de la API"),
    ("doctor.telegram", "Telegram"),
    ("doctor.vault", "Nube"),
    ("doctor.sync", "Sincronización"),
    ("doctor.relay", "Relay de vinculación"),
    ("doctor.disk", "Disco"),
    ("doctor.device_key", "Llave del dispositivo"),
    ("doctor.profile", "Perfil"),
    (
        "doctor.detail.file_based_wrapping_key",
        "guardada en un archivo (no hay llavero del sistema en este equipo); protégela con `bento key protect`",
    ),
    ("doctor.detail.passphrase_protected_key", "protegida con contraseña"),
    ("doctor.detail.not_configured", "sin configurar"),
    ("doctor.detail.configured", "configurado"),
    ("col.space", "ESPACIO"),
    ("col.role", "PAPEL"),
    ("col.people", "PERSONAS"),
    ("col.since", "DESDE"),
    ("col.user", "ID DE TELEGRAM"),
    ("col.organizer", "ORGANIZA"),
    ("col.expires", "CADUCA"),
    ("col.failed", "FALLIDOS"),
    ("col.undoable", "SE PUEDE DESHACER"),
    ("col.added_by", "Añadido por"),
    ("col.deleted_by", "BORRADO POR"),
    ("space.personal", "Mi espacio"),
    (
        "space.not_allowed",
        "`bento {command}` no trabaja dentro de un espacio: quita --space",
    ),
    (
        "space.empty",
        "Falta el espacio en --space: un nombre, un id o personal",
    ),
    (
        "space.all_not_allowed",
        "--space all solo sirve para `find` y `activity`",
    ),
    (
        "space.all_not_in_folder",
        "--in busca en una carpeta de un solo espacio: no se combina con --space all",
    ),
    (
        "space.saving_in",
        "Se guardará en «{space}»: lo verán todas las personas del espacio.",
    ),
    (
        "trash.kept",
        "Siguen en la papelera porque solo puede eliminarlos quien los añadió o quien organiza el espacio: {count}",
    ),
    (
        "trash.confirm_empty_space",
        "¿Vaciar la papelera de «{space}»? Se eliminará para siempre, para todas las personas del espacio, lo que puedas eliminar.",
    ),
    (
        "backup.space_ended",
        "{path}: su espacio terminó y {count} archivo(s) esperan. Elige dónde guardarlos con `bento backup add CARPETA --space ESPACIO`.",
    ),
    (
        "backup.shared_question",
        "Los archivos nuevos de {path} se guardarán en «{space}» y los verán todas las personas del espacio. ¿Continuar?",
    ),
    (
        "backup.shared_question_ended",
        "Se enviarán {count} archivo(s) de {path} a «{space}», y los nuevos desde ahora. Los verán todas las personas del espacio. ¿Continuar?",
    ),
    (
        "backup.only_new",
        "Solo las fotos y los archivos nuevos: lo que la carpeta ya tenía no se envía.",
    ),
    (
        "backup.include_existing_personal",
        "--include-existing solo se usa con --space personal",
    ),
    (
        "activity.attention.space_join_request",
        "{name} quiere entrar a un espacio tuyo: `bento spaces`.",
    ),
    (
        "activity.attention.space_joined",
        "Ya estás en un espacio compartido nuevo: `bento spaces`.",
    ),
    (
        "activity.attention.space_member_joined",
        "{name} entró a un espacio compartido.",
    ),
    (
        "activity.attention.space_removed",
        "Ya no formas parte de un espacio compartido: `bento spaces`.",
    ),
    (
        "activity.attention.space_closed",
        "Quien lo organizaba eliminó un espacio compartido: `bento spaces`.",
    ),
    (
        "activity.attention.space_bulk_trash",
        "Alguien envió {count} elementos a la papelera de un espacio compartido (`bento trash --space ESPACIO`).",
    ),
    (
        "activity.attention.space_key_changed",
        "{name} ya no tiene los mismos emojis de seguridad que comparaste: vuelve a compararlos.",
    ),
    (
        "activity.attention.space_keys_unreadable",
        "Falta recuperar el acceso a un espacio compartido: pide a quien lo organiza que lo repare.",
    ),
    (
        "spaces.only_shared",
        "Este comando es para un espacio compartido, no para Mi espacio",
    ),
    (
        "spaces.user_format",
        "Indica a la persona con su id de Telegram o su @usuario",
    ),
    ("spaces.name_required", "Falta el nombre del espacio"),
    ("spaces.owner", "Organiza"),
    ("spaces.color", "Color"),
    ("spaces.joined", "Entraste"),
    ("spaces.ended", "Terminó"),
    ("spaces.requests", "Solicitudes por revisar"),
    ("spaces.role.owner", "organiza"),
    ("spaces.role.member", "miembro"),
    ("spaces.state.active", "activo"),
    ("spaces.state.bootstrapping", "preparándose"),
    ("spaces.state.downloading", "descargando {done}/{total}"),
    ("spaces.state.left", "saliste"),
    ("spaces.state.removed", "te quitaron"),
    ("spaces.state.closed", "eliminado"),
    ("spaces.state.leaving", "saliendo"),
    ("spaces.state.deleting", "eliminándose"),
    ("spaces.state.repairing", "reparando el acceso"),
    (
        "spaces.pending_requests",
        "{space}: {count} solicitud(es) por revisar (`bento spaces invites {id}`)",
    ),
    ("spaces.me", "tú"),
    ("spaces.member.removed", "ya no está: la quitaron"),
    ("spaces.member.left", "ya no está: salió"),
    ("spaces.member.verified", "verificada"),
    (
        "spaces.member.key_changed",
        "sus emojis cambiaron: vuelve a compararlos",
    ),
    ("spaces.created", "Espacio creado: {space} ({id})"),
    (
        "spaces.created_hint",
        "Invita a alguien con `bento spaces invite {id}`.",
    ),
    (
        "spaces.create_unknown",
        "No se sabe si el espacio llegó a crearse. Si esto no termina bien, repite el comando con `--creation-id {id}`: no se creará dos veces.",
    ),
    ("spaces.renamed", "Ahora se llama {space}"),
    (
        "spaces.deleted",
        "«{space}» se está eliminando para todas las personas.",
    ),
    (
        "spaces.leave_question",
        "¿Salir de «{space}»? Dejarás de ver lo que hay en él; lo que añadiste se queda ahí.",
    ),
    (
        "spaces.discard_question",
        "Este equipo aún no envió a «{space}» {uploads} archivo(s) y {changes} cambio(s). ¿Salir y perderlos?",
    ),
    ("spaces.left", "Saliste de «{space}»."),
    ("spaces.dismissed", "«{space}» ya no está en la lista."),
    ("spaces.repairing", "Reparando el acceso a «{space}»; termina solo."),
    ("spaces.repaired", "El acceso a «{space}» está reparado."),
    (
        "spaces.repair.removes",
        "Si reparas ahora, Bento quitará a {person} de «{space}», porque la clave que falta se envió desde su Bento. Su cuenta de Telegram no podrá volver.",
    ),
    (
        "spaces.repair.nobody",
        "Por lo que Bento sabe ahora, nadie saldrá de «{space}».",
    ),
    (
        "spaces.repair.someone",
        "Si reparas ahora, Bento puede quitar de «{space}» a la persona cuyo Bento envió la clave que falta. Su cuenta de Telegram no podrá volver.",
    ),
    (
        "spaces.repair.content",
        "Lo que se añadió con la clave que falta se perderá si nadie la recupera; abre antes Bento en tus otros dispositivos, por si alguno la tiene.",
    ),
    ("spaces.repair.question", "¿Reparar?"),
    (
        "spaces.remove_question",
        "¿Quitar a {person} de «{space}»? Dejará de recibir lo nuevo, y esa cuenta de Telegram no podrá volver a este espacio.",
    ),
    (
        "spaces.remove_pending",
        "Quitando a {person} de «{space}»: aún no ha terminado (`bento spaces show`).",
    ),
    ("spaces.removed", "{person} ya no está en «{space}»."),
    (
        "spaces.emojis_question",
        "¿La otra persona ve exactamente estos mismos emojis en su pantalla?",
    ),
    (
        "spaces.verify.how",
        "Compara estos emojis con los que {person} ve en su Bento, en persona o por llamada:",
    ),
    ("spaces.verify.done", "{person}: verificada en este equipo."),
    ("spaces.verify.cleared", "{person}: ya no está marcada como verificada."),
    (
        "spaces.verify.me",
        "No hace falta verificarte: compara los emojis de otra persona",
    ),
    (
        "spaces.publishing",
        "El espacio aún se está preparando; espera un momento…",
    ),
    ("spaces.link", "Enlace"),
    ("spaces.expires", "Caduca"),
    ("spaces.approved", "Admitida"),
    (
        "spaces.invite.title",
        "Invitación a «{space}». Envía este enlace solo a la persona que invitas:",
    ),
    ("spaces.invite.qr", "O que lo escanee:"),
    ("spaces.invite.expires", "Caduca: {time}"),
    (
        "spaces.invite.next",
        "Cuando pida entrar, mira quién es con `bento spaces invites {id}`.",
    ),
    ("spaces.invite.state.open", "abierta"),
    ("spaces.invite.state.approved", "admitida, falta que entre"),
    ("spaces.invite.state.completed", "usada"),
    ("spaces.invite.state.revoked", "anulada"),
    ("spaces.invite.state.expired", "caducada"),
    ("spaces.invites.empty", "No hay invitaciones abiertas."),
    (
        "spaces.invites.none",
        "No hay invitaciones abiertas ni terminadas en los últimos 30 días.",
    ),
    ("spaces.outcome", "Cómo terminó"),
    ("spaces.outcome.granted", "{person} ya entró al espacio."),
    ("spaces.outcome.regained", "{person} recuperó el acceso."),
    ("spaces.outcome.used", "Se usó."),
    ("spaces.outcome.cancelled", "La invitación se anuló."),
    (
        "spaces.outcome.cancelled_guest",
        "Se anuló el acceso de {person}. Si su Bento todavía no había respondido, puedes enviarle otra invitación; si ya había respondido, esa cuenta de Telegram no podrá entrar a este espacio.",
    ),
    (
        "spaces.outcome.cancelled_member",
        "La invitación se anuló. {person} sigue en el espacio.",
    ),
    ("spaces.outcome.expired", "Se acabó el plazo de la invitación."),
    (
        "spaces.outcome.expired_guest",
        "{person} no llegó a entrar: se acabó el plazo de la invitación. Normalmente podrás enviarle otra.",
    ),
    (
        "spaces.outcome.expired_member",
        "Se acabó el plazo de la invitación. {person} sigue en el espacio.",
    ),
    (
        "spaces.outcome.keys_changed",
        "Dejó de servir porque tus dispositivos cambiaron después de crearla. Crea otra.",
    ),
    (
        "spaces.outcome.keys_in_use",
        "{person} no necesitaba recuperar el acceso: su Bento todavía puede abrir el espacio.",
    ),
    ("spaces.outcome.member_gone", "{person} ya no está en el espacio."),
    (
        "spaces.outcome.ended",
        "Terminó en otro de tus dispositivos; este no sabe el motivo.",
    ),
    (
        "spaces.request.line",
        "  → {person} quiere entrar · {contact} · id {user}",
    ),
    (
        "spaces.request.back",
        "  → {person} ya está en el espacio y pide recuperar el acceso · {contact} · id {user}",
    ),
    ("spaces.request.asks", "{person} quiere entrar a «{space}»."),
    (
        "spaces.request.readmission",
        "Ya está en el espacio y perdió el acceso. Admitirla de nuevo sustituye el acceso de todos sus dispositivos: hazlo solo si los emojis coinciden.",
    ),
    (
        "spaces.request.emojis",
        "Emojis de seguridad (la otra persona debe ver los mismos):",
    ),
    (
        "spaces.request.changed",
        "La solicitud cambió mientras la mirabas. Revísala otra vez:",
    ),
    ("spaces.contact.yes", "está en tus contactos de Telegram"),
    ("spaces.contact.no", "no está en tus contactos de Telegram"),
    (
        "spaces.contact.unknown",
        "no se sabe si está en tus contactos de Telegram",
    ),
    (
        "spaces.approve_question",
        "¿Admitir a {person}? Verá todo lo que hay en el espacio.",
    ),
    (
        "spaces.approved_done",
        "{person}: admisión enviada; entrará a «{space}» cuando su Bento responda.",
    ),
    ("spaces.rejected", "Solicitud de {person} rechazada."),
    ("spaces.revoked", "Invitación anulada: el enlace ya no sirve."),
    (
        "spaces.revoke_question",
        "Ya admitiste a {person}. Si su Bento todavía no ha respondido, podrás enviarle otra invitación; si ya respondió, esa cuenta de Telegram no podrá entrar a «{space}». ¿Cancelar su acceso?",
    ),
    (
        "spaces.revoke_question_final",
        "Ya admitiste a {person} y su Bento ya respondió. Si cancelas ahora, esa cuenta de Telegram no podrá entrar a «{space}», tampoco con otra invitación. ¿Cancelar su acceso?",
    ),
    ("spaces.join.link_required", "Falta el enlace de invitación"),
    ("spaces.join.asked", "Pediste entrar a «{space}», de {owner}."),
    (
        "spaces.join.emojis",
        "Cuando entres, puedes comparar con {owner} estos emojis para comprobar que nadie se metió en medio:",
    ),
    (
        "spaces.join.readmission",
        "Para devolverte el acceso, {owner} tiene que comparar contigo estos emojis, en persona o por llamada:",
    ),
    ("spaces.join.hint", "Sigue la solicitud con `bento spaces joins`."),
    ("spaces.join.done", "Ya estás en «{space}»."),
    ("spaces.join.cancelled", "Ya no pides entrar a «{space}»."),
    ("spaces.joins.empty", "No has pedido entrar a ningún espacio."),
    ("spaces.join.state.waiting_approval", "Esperando a que te admitan"),
    ("spaces.join.state.joining", "Te admitieron; recibiendo el acceso"),
    (
        "spaces.join.state.readmission",
        "Esperando a que te devuelvan el acceso",
    ),
    ("spaces.join.state.bootstrapping", "Descargando el espacio"),
    ("spaces.join.state.completed", "Dentro"),
    ("spaces.join.state.rejected", "Rechazada"),
    ("spaces.join.state.expired", "Caducada"),
    ("spaces.join.state.cancelled", "Cancelada"),
    ("spaces.join.state.failed", "No se pudo entrar"),
    (
        "transfers.too_many",
        "Demasiados elementos de una vez: como mucho {max}",
    ),
    ("transfers.same_space", "Eso ya está en ese espacio: elige otro en --to"),
    (
        "transfers.no_root",
        "La raíz no se puede copiar entera: indica archivos o carpetas",
    ),
    ("transfers.wait_or_not", "Usa --wait o --no-wait, no ambos"),
    ("transfers.who_sees", "Los verán todas las personas de «{space}»."),
    ("transfers.progress", "Copiados {copied} de {total}…"),
    ("transfers.copied", "Copiados a {space}: {done} de {total}"),
    ("transfers.moved", "Movidos a {space}: {done} de {total}"),
    (
        "transfers.uploading",
        "Copiado a {space}; terminando de subir. Los originales irán después a la papelera ({done} de {total}).",
    ),
    (
        "transfers.running",
        "De {source} a {space}: copiados {copied} de {total}",
    ),
    ("transfers.failed", "No se pudo copiar nada a {space}"),
    (
        "transfers.cancelled",
        "Cancelada: copiados a {space} {copied} de {total}",
    ),
    (
        "transfers.undone",
        "Deshecha: lo de {source} vuelve a su sitio y las copias van a la papelera de {space}",
    ),
    ("transfers.failure", "no se pudo copiar"),
    ("transfers.more_failures", "… y {count} más"),
    (
        "transfers.show_hint",
        "Sigue por su cuenta: `bento spaces transfers show {id}`.",
    ),
    (
        "transfers.undo_hint",
        "Para deshacer: `bento spaces transfers undo {id}`.",
    ),
    ("transfers.empty", "No hay copias ni movimientos recientes."),
];

pub static EN: &[(&str, &str)] = &[
    (
        "app.description",
        "Bento: your private, encrypted cloud in your own Telegram account.",
    ),
    (
        "app.epilog",
        "Start with `bento setup`. AI agents: `bento guide` and `bento commands --json`.",
    ),
    ("app.command_metavar", "COMMAND"),
    ("app.subcommand_required", "A subcommand is required"),
    ("app.interrupted", "Interrupted"),
    ("error.prefix", "Error"),
    ("error.candidates", "Matches (use id:…):"),
    ("error.next", "Next step: {command}"),
    ("prompt.yes_no", "[y/N]"),
    ("prompt.yes_no_default_yes", "[Y/n]"),
    ("yes", "yes"),
    ("no", "no"),
    ("target.url", "API"),
    ("target.desktop", "desktop app"),
    ("target.daemon", "daemon"),
    ("target.started", "Bento started in the background (profile {profile})."),
    ("storage.local", "this computer only (no Telegram)"),
    ("storage.telegram", "Telegram (encrypted)"),
    ("storage.fake", "simulated Telegram (tests)"),
    ("storage.None", "-"),
    ("col.type", "TYPE"),
    ("col.name", "NAME"),
    ("col.size", "SIZE"),
    ("col.modified", "MODIFIED"),
    ("col.created", "Created"),
    ("col.state", "STATE"),
    ("col.id", "ID"),
    ("col.path", "PATH"),
    ("col.reason", "REASON"),
    ("col.deleted", "DELETED"),
    ("col.purge", "PURGED ON"),
    ("col.folder", "FOLDER"),
    ("col.files", "FILES"),
    ("col.pending", "PENDING"),
    ("col.scanned", "SCANNED"),
    ("col.kind", "KIND"),
    ("col.platform", "PLATFORM"),
    ("col.seen", "SEEN"),
    ("col.notes", "NOTES"),
    ("col.attempts", "ATTEMPTS"),
    ("col.error", "ERROR"),
    ("col.date", "DATE"),
    ("col.default", "DEFAULT"),
    ("col.favorite", "Favorite"),
    ("col.items", "ITEMS"),
    ("col.key", "KEY"),
    ("col.value", "VALUE"),
    ("col.source", "SOURCE"),
    ("col.locked", "LOCKED"),
    ("col.choices", "CHOICES"),
    ("col.taken", "Taken"),
    ("col.progress", "PROGRESS"),
    ("kind.root", "root"),
    ("kind.folder", "folder"),
    ("kind.asset", "file"),
    ("kind.image", "image"),
    ("kind.photo", "photo"),
    ("kind.video", "video"),
    ("kind.document", "document"),
    ("kind.pdf", "PDF"),
    ("kind.pdf_page", "PDF page"),
    ("kind.ocr_block", "OCR text"),
    ("kind.audio", "audio"),
    ("kind.album", "album"),
    ("kind.other", "other"),
    ("state.created", "received"),
    ("state.blob_stored", "stored"),
    ("state.metadata_extracted", "processing"),
    ("state.thumbnail_pending", "processing"),
    ("state.thumbnail_ready", "processing"),
    ("state.ocr_pending", "reading text"),
    ("state.ocr_ready", "processing"),
    ("state.embedding_pending", "indexing"),
    ("state.embedding_ready", "indexing"),
    ("state.indexed", "ready"),
    ("state.partial_failed", "with warnings"),
    ("state.failed", "failed"),
    ("state.None", "-"),
    ("ls.empty", "{path} is empty."),
    ("ls.more", "More items available: use --all or --cursor."),
    ("tree.summary", "{folders} folders, {files} files"),
    (
        "tree.truncated",
        "The tree was truncated: use a smaller --depth or a narrower path.",
    ),
    ("mkdir.created", "Created: {path}"),
    ("mkdir.exists", "Already existed: {path}"),
    ("mv.done", "{source} → {target}"),
    ("rm.done", "Moved to trash: {path}"),
    ("rm.undo", "To undo: bento trash restore id:<ID> (see `bento trash`)."),
    ("find.empty", "No results."),
    ("upload.scanning", "Scanning files…"),
    ("upload.progress", "Uploading"),
    ("upload.duplicate", "= {local} is already at {path}"),
    ("upload.planned", "+ {local}"),
    (
        "upload.summary",
        "Uploaded: {uploaded} · already there: {duplicates} · skipped: {skipped} · failed: {failed} · {size}",
    ),
    (
        "upload.dry_run_summary",
        "Dry run: would upload {planned} ({size}) · already there: {duplicates} · skipped: {skipped}",
    ),
    (
        "upload.remote_hint",
        "Bento encrypts and uploads them to Telegram in the background: `bento activity`.",
    ),
    (
        "upload.waiting_remote",
        "Waiting for the encrypted copies to reach Telegram…",
    ),
    ("download.progress", "Downloading"),
    ("download.exists", "Exists, not overwritten: {local}"),
    (
        "download.summary",
        "Downloaded: {downloaded} · skipped: {skipped} · failed: {failed} · {size}",
    ),
    ("download.overwrite_hint", "Use --overwrite to replace existing files."),
    ("photos.empty", "No photos yet."),
    ("albums.empty", "No albums yet."),
    ("albums.created", "Album created: {name} (id:{id})"),
    ("albums.added", "{path} → album “{album}”"),
    ("albums.removed", "{path} removed from album “{album}”"),
    ("favorite.on", "★ {path}"),
    ("favorite.off", "☆ {path}"),
    ("trash.empty", "The trash is empty."),
    ("telemetry.level", "Level"),
    ("telemetry.level.off", "Off"),
    ("telemetry.level.minimal", "Minimal (pseudonymous, no content)"),
    ("telemetry.source", "Why"),
    ("telemetry.source.default", "Default"),
    ("telemetry.source.saved", "Your choice"),
    ("telemetry.source.do_not_track", "DO_NOT_TRACK is set"),
    ("telemetry.source.environment", "Set by BENTO_TELEMETRY"),
    (
        "telemetry.source.automation",
        "Development build or automated environment",
    ),
    ("telemetry.sent", "Batches in 30 days"),
    ("telemetry.last", "Last sent"),
    ("telemetry.install", "Pseudonym"),
    (
        "telemetry.more",
        "What is sent: https://github.com/invrnt/bento/blob/main/docs/user/en/telemetry.md · bento telemetry status --json",
    ),
    ("webdav.serving", "Read-only WebDAV server at {url}"),
    ("webdav.space", "Space: {space}"),
    (
        "webdav.credentials",
        "Username: {username} · Password: {password} (shown only now)",
    ),
    ("webdav.connect", "How to connect:"),
    (
        "webdav.windows",
        "  Windows: File Explorer ▸ This PC ▸ Map network drive ▸ \\\\{host}@{port}\\DavWWWRoot (or {url})",
    ),
    (
        "webdav.macos",
        "  macOS:   Finder ▸ Go ▸ Connect to Server (⌘K) ▸ {url}",
    ),
    ("webdav.linux", "  Linux:   Files ▸ Other Locations ▸ {url}"),
    (
        "webdav.rclone",
        "  rclone:  rclone lsf --webdav-url {url} :webdav:Files",
    ),
    (
        "webdav.read_only",
        "Read-only: /Files is your drive and /Photos your photos by year and month. Nothing can be changed or deleted from here.",
    ),
    (
        "webdav.remote",
        "The password travels unencrypted (HTTP): use it only on networks you trust.",
    ),
    (
        "webdav.any_address",
        "From other devices use this computer's network address instead of {host}.",
    ),
    ("webdav.stop", "Press Ctrl+C to stop it."),
    ("webdav.stopped", "WebDAV server stopped."),
    ("webdav.bad_port", "The port must be between 0 and 65535"),
    (
        "webdav.bad_bind",
        "--bind needs an IP address (for example 127.0.0.1) or localhost",
    ),
    (
        "webdav.remote_needs_flag",
        "Listening beyond this computer exposes your library to the network: add --allow-remote to do it (a generated password will be required)",
    ),
    ("trash.restored", "Restored: {count}"),
    ("trash.purged", "Deleted forever: {count}"),
    (
        "trash.confirm_purge",
        "Delete {count} item(s) forever? This cannot be undone.",
    ),
    (
        "trash.confirm_empty",
        "Empty the trash? Everything will be deleted forever.",
    ),
    (
        "backup.empty",
        "No folders are backed up. Try `bento backup suggestions`.",
    ),
    ("backup.no_suggestions", "No suggestions."),
    ("backup.disabled", "paused"),
    ("backup.state.idle", "up to date"),
    ("backup.state.scanning", "scanning"),
    ("backup.state.uploading", "uploading"),
    ("backup.state.paused", "paused"),
    ("backup.state.error", "error"),
    (
        "backup.added_hint",
        "Bento will upload this folder and watch it for changes.",
    ),
    (
        "backup.removed",
        "The folder is no longer backed up (uploaded files stay).",
    ),
    ("backup.policy.paused", "Paused"),
    ("backup.policy.pause_on_battery", "Pause on battery"),
    ("backup.policy.bandwidth", "Upload limit"),
    ("backup.policy.unlimited", "unlimited"),
    ("backup.policy.on_battery", "On battery now"),
    ("backup.policy.effective", "State"),
    ("backup.policy.paused_now", "paused"),
    ("backup.policy.active", "active"),
    ("sync.state", "Sync"),
    ("sync.pending", "Changes to send"),
    ("sync.last_push", "Last sent"),
    ("sync.last_pull", "Last received"),
    ("sync.bootstrap", "Downloading your library"),
    ("sync.waiting_until", "Waiting until"),
    ("sync.error", "Problem"),
    ("sync.requested", "Syncing now."),
    ("sync.local_only", "This Bento does not use Telegram: nothing to sync."),
    ("sync.state.disabled", "disabled"),
    ("sync.state.idle", "up to date"),
    ("sync.state.syncing", "syncing"),
    ("sync.state.bootstrapping", "downloading your library"),
    ("sync.state.offline", "offline"),
    ("sync.state.paused", "paused"),
    ("sync.state.waiting", "waiting for Telegram"),
    ("sync.state.error", "error"),
    ("activity.uploads", "Uploads"),
    ("activity.downloads", "Downloads"),
    ("activity.summary.up_to_date", "Everything is up to date."),
    ("activity.summary.uploading", "Uploading to Telegram…"),
    ("activity.summary.downloading", "Downloading…"),
    ("activity.summary.syncing", "Syncing…"),
    ("activity.summary.paused", "Paused."),
    ("activity.summary.offline", "No connection to Telegram."),
    ("activity.summary.attention", "Something needs your attention:"),
    (
        "activity.attention.upload_failed",
        "Some files could not be uploaded (`bento jobs --state failed`).",
    ),
    ("activity.attention.sync_error", "Sync has a problem."),
    (
        "activity.attention.flood_wait",
        "Telegram asked to wait; Bento will retry by itself.",
    ),
    (
        "activity.attention.recovery_kit",
        "Save your recovery kit (`bento vault recovery rotate`).",
    ),
    (
        "activity.attention.inbox_failed",
        "Some shared files could not be received.",
    ),
    (
        "activity.attention.new_device",
        "“{name}” was added to your cloud. If it was not you: `bento devices`.",
    ),
    (
        "activity.attention.device_removed",
        "Another device removed this one. Join again with `bento join CODE`.",
    ),
    (
        "activity.attention.clock_skew",
        "Fix this computer's date and time (set it to automatic).",
    ),
    ("jobs.empty", "No jobs."),
    ("jobs.retried", "Job retried: {id}"),
    ("reindex.queued", "Reindex queued ({count})."),
    ("index.repair_queued", "Index repair queued ({id})."),
    (
        "index.repair_running",
        "A repair is already in progress ({id}); no new one was queued.",
    ),
    (
        "index.estimate_all",
        "Redoing everything analyzes {files} files again. Estimated: {time} of CPU.",
    ),
    ("index.confirm_all", "Redo the whole index from scratch?"),
    (
        "index.cancelled",
        "Repair cancelled ({count} jobs removed from the queue).",
    ),
    ("index.no_repair", "No repair in progress."),
    ("status.target", "Bento"),
    ("status.storage", "Storage"),
    ("status.account", "Telegram"),
    ("status.vault", "Cloud"),
    ("status.files", "Files"),
    ("status.devices", "Devices"),
    ("status.sync", "Sync"),
    (
        "login.qr_title",
        "Scan this code with Telegram on your phone: Settings → Devices → Link Desktop Device.",
    ),
    ("login.qr_refreshed", "The previous code expired. Scan this one:"),
    ("login.qr_hint", "Waiting for you to confirm on your phone…"),
    ("login.code_sent", "Telegram sent you a code (check the Telegram app)."),
    ("login.code_prompt", "Telegram code:"),
    ("login.password_prompt", "Two-step verification password:"),
    ("login.password_hint", "Password hint: {hint}"),
    ("login.password_stdin_tty", "Type the password and press Enter."),
    ("login.done", "Connected to Telegram as {account}."),
    ("login.pending", "Sign-in pending ({step})."),
    (
        "logout.confirm",
        "Sign this Bento out of Telegram? Your local library stays.",
    ),
    ("logout.done", "Signed out of Telegram. Your local library stays."),
    ("vault.state", "State"),
    ("vault.kit", "Recovery kit"),
    ("vault.kit_saved", "saved"),
    ("vault.kit_missing", "not confirmed"),
    (
        "vault.kit_stale",
        "Your recovery kit is outdated: create a new one with `bento vault recovery rotate`.",
    ),
    ("vault.state.local_only", "this computer only"),
    ("vault.state.signed_out", "not signed in to Telegram"),
    ("vault.state.no_vault", "not created yet"),
    ("vault.state.locked", "exists, but this device has no access yet"),
    ("vault.state.bootstrapping", "downloading your library"),
    ("vault.state.ready", "ready"),
    ("vault.state.None", "-"),
    (
        "vault.reason.session_closed",
        "This device's Telegram session was closed: sign in again.",
    ),
    (
        "vault.reason.device_removed",
        "Another device removed this one. Join again with a code or your recovery code.",
    ),
    ("vault.created", "Your Bento cloud is ready."),
    ("vault.recovery_prompt", "Recovery code:"),
    (
        "recovery.title",
        "Your recovery code (save it; it will not be shown again):",
    ),
    (
        "recovery.explain",
        "It restores your files if you lose every device. Write it on paper or keep it in your password manager.",
    ),
    ("recovery.qr_title", "You can also save this QR:"),
    (
        "recovery.confirm_prompt",
        "Type the whole code, as you saved it, to confirm it was copied right (Enter for later):",
    ),
    (
        "recovery.confirm_mismatch",
        "It does not match. Check every group of the code.",
    ),
    (
        "recovery.confirm_later",
        "You can confirm it later with `bento vault recovery confirm CODE`.",
    ),
    (
        "recovery.confirm_rotate",
        "Generate a new recovery kit? The old one will stop working, and the keys of your vault and shared spaces will change; your other devices update on their own.",
    ),
    ("recovery.rotated", "New recovery code generated."),
    ("recovery.valid", "The code is valid."),
    ("recovery.invalid", "The code is not valid."),
    ("recovery.confirmed", "Recovery kit confirmed."),
    ("key.passphrase_prompt", "Passphrase of this device's key:"),
    ("key.passphrase_current", "Current passphrase of this device's key:"),
    ("key.passphrase_new", "New passphrase (at least 8 characters):"),
    ("key.passphrase_repeat", "Repeat it:"),
    (
        "key.passphrase_wrong",
        "That passphrase does not open this device's key.",
    ),
    ("key.passphrase_short", "Use at least 8 characters."),
    ("key.passphrase_differ", "They don't match. Try again."),
    (
        "key.protected",
        "This device's key is protected. Bento asks for the passphrase every time it starts: after a restart, run `bento daemon start`. If you forget it, join again with your recovery kit.",
    ),
    (
        "key.unprotected",
        "The passphrase was removed. The key is back in a file next to the data.",
    ),
    ("key.state.protected", "This device's key is protected by a passphrase."),
    (
        "key.state.file",
        "This device's key is in a file next to the data. Protect it with `bento key protect`.",
    ),
    ("key.state.none", "This profile has no key yet."),
    (
        "service.key_protected",
        "This device's key has a passphrase, so the service cannot start by itself after a restart. Run `bento daemon start` to type it, or keep the passphrase in a file outside the data folder and point BENTO_KEY_PASSPHRASE_FILE at it.",
    ),
    (
        "setup.key_warning",
        "This computer has no system keychain: your keys and your Telegram session are in {path}. Anyone who copies that folder (a backup, for example) can open your cloud. Protect it with `bento key protect`, or don't back it up unencrypted.",
    ),
    ("pair.code_title", "Code to add another device:"),
    ("pair.code_how", "On the other computer run:  bento join {code}"),
    ("pair.show_code_title", "Code to add this device to your Bento:"),
    (
        "pair.show_code_how",
        "On a device that already has your Bento run:  bento pair add {code}  (or scan it in Settings → Devices → Add)",
    ),
    ("pair.web_link", "Or open on the other device: {link}"),
    ("pair.link", "Link: {link}"),
    ("pair.qr_title", "Or scan this QR with the other device:"),
    ("pair.expires_at", "The code expires at {time}."),
    ("pair.waiting_guest", "Waiting for the other device…"),
    ("pair.peer_connected", "“{peer}” connected."),
    ("pair.sas_host", "Check that the other device shows:  {sas}"),
    ("pair.sas_guest", "On your other device, confirm that you see:  {sas}"),
    ("pair.sas_fallback", "Your other device must show:  {sas}"),
    ("pair.sas_question", "Do the emojis match?"),
    ("pair.number_host", "The new device shows a two-digit number."),
    (
        "pair.number_question",
        "Type the number you see on the new device (empty to refuse)",
    ),
    (
        "pair.number_guest",
        "Your other device will ask for a number: type {number}  (emojis: {sas})",
    ),
    ("pair.number_confirm", "Did you type {number} on your other device?"),
    ("pair.host_done", "Done: “{peer}” now has access to your cloud."),
    (
        "pair.follow_hint",
        "Follow it with `bento pair status {id}` or use `bento pair --wait`.",
    ),
    ("pair.joining", "Connecting to your other device…"),
    (
        "pair.telegram_login_title",
        "This computer needs your Telegram account. Scan with Telegram on your phone:",
    ),
    ("pair.bootstrapping", "Downloading your library: {done}/{total}"),
    ("pair.join_done", "Done! This device is now part of your Bento cloud."),
    (
        "pair.request_sent",
        "Request sent. Open it on another device (Settings → Devices) and compare the emojis.",
    ),
    ("pair.no_requests", "No pending requests."),
    ("pair.state", "State"),
    ("pair.code", "Code"),
    ("pair.peer", "Device"),
    ("pair.sas", "Emojis"),
    ("pair.expires", "Expires"),
    ("pair.state.waiting", "waiting for the other device"),
    ("pair.state.connected", "connected"),
    ("pair.state.awaiting_approval", "awaiting approval"),
    ("pair.state.approving", "approving"),
    ("pair.state.needs_telegram_login", "needs Telegram sign-in"),
    ("pair.state.bootstrapping", "downloading the library"),
    ("pair.state.completed", "completed"),
    ("pair.state.rejected", "rejected"),
    ("pair.state.failed", "failed"),
    ("pair.state.expired", "expired"),
    ("pair.state.cancelled", "cancelled"),
    ("devices.empty", "No devices."),
    ("devices.this", "this one"),
    ("devices.review", "review"),
    ("devices.removed", "removed"),
    ("devices.renamed", "Renamed: {name}"),
    ("devices.acknowledged", "Reviewed: {name}"),
    ("devices.remove_recipients", "These devices will receive the new keys:"),
    (
        "devices.remove_confirm",
        "Remove device {id}? Keys are rotated and a new recovery code is generated.",
    ),
    (
        "devices.removed_done",
        "Devices removed: {count}. Save the new recovery code.",
    ),
    ("setup.welcome", "Hi! Let's get your Bento cloud ready."),
    ("setup.target", "Using: {kind} ({url})"),
    (
        "setup.local_only",
        "This Bento keeps everything on this computer only (no Telegram). Nothing else to set up.",
    ),
    (
        "setup.login_intro",
        "Step 1: connect your Telegram account. Your files are stored in it, encrypted; nobody else can see them.",
    ),
    (
        "setup.no_vault_intro",
        "Your account has no Bento cloud yet. We will create it now in your Telegram, end-to-end encrypted.",
    ),
    ("setup.create_question", "Create your Bento cloud?"),
    (
        "setup.locked_intro",
        "Your account already has a Bento cloud. To give this device access:",
    ),
    (
        "setup.locked_option_code",
        "  1) I have a code from another device (there: `bento pair` or Settings → Devices → Add)",
    ),
    (
        "setup.locked_option_request",
        "  2) Ask my other devices through Telegram",
    ),
    ("setup.locked_option_recovery", "  3) Use my recovery code"),
    ("setup.locked_choice", "Choose 1, 2 or 3:"),
    ("setup.code_prompt", "Code (e.g. K7Q2-MXR9-T4WA):"),
    ("setup.ready", "Your Bento cloud is ready on this device."),
    (
        "setup.ready_hint",
        "Try: `bento upload ~/Pictures --to /Photos`, `bento ls`, `bento status`.",
    ),
    (
        "setup.step.telegram_login",
        "Telegram is not connected yet. In a terminal run:",
    ),
    ("setup.step.create_vault", "Your Bento cloud does not exist yet:"),
    (
        "setup.step.join_vault",
        "Your account already has a cloud; give this device access with:",
    ),
    ("setup.reason.signed_out", "Bento is not connected to Telegram."),
    ("setup.reason.no_vault", "Your Bento cloud does not exist yet."),
    (
        "setup.reason.locked",
        "This device does not have access to your cloud yet.",
    ),
    (
        "setup.reason.telegram_not_available",
        "This installation cannot use Telegram (the app credentials are missing).",
    ),
    ("telegram.no_chats", "No chats."),
    ("telegram.no_media", "No media in that chat."),
    (
        "share.warning",
        "Warning: this sends an UNENCRYPTED copy that Telegram and the recipient can see.",
    ),
    ("share.confirm", "Send {path} to chat {chat}?"),
    ("share.sent", "Sent: {path}"),
    ("import.queued", "Import queued: {count} file(s) (job {job})."),
    (
        "takeout.preview",
        "{photos} photos · {videos} videos · {albums} albums · {favorites} favorites",
    ),
    (
        "takeout.preview_trash",
        "{count} in the Google Photos trash (not imported)",
    ),
    (
        "takeout.progress",
        "{done}/{total} · {imported} imported · {duplicates} already in Bento · {failed} failed",
    ),
    ("takeout.status.done", "Import finished."),
    ("takeout.status.cancelled", "Import cancelled."),
    ("takeout.status.failed", "The import failed."),
    (
        "takeout.status.paused",
        "Import paused: resume it with `bento import takeout --resume {id}`.",
    ),
    ("takeout.planning", "Reading the Takeout…"),
    ("takeout.none", "No Google Photos imports."),
    (
        "takeout.reason.storage_full",
        "Paused: Bento's disk is full. Free up space and resume with `bento import takeout --resume {id}`.",
    ),
    (
        "takeout.reason.storage_unavailable",
        "Paused: Bento cannot write to its storage. Resume with `bento import takeout --resume {id}`.",
    ),
    (
        "takeout.reason.not_a_takeout",
        "The import failed: these files hold no Google Photos folder.",
    ),
    (
        "takeout.reason.not_found",
        "The import failed: a Takeout file cannot be found.",
    ),
    (
        "takeout.reason.unreadable_zip",
        "The import failed: a Takeout zip cannot be read.",
    ),
    (
        "takeout.reason.too_many_entries",
        "The import failed: the Takeout holds too many files.",
    ),
    (
        "takeout.status.source_missing",
        "A Takeout file is missing: connect it again and resume with `bento import takeout --resume {id}`.",
    ),
    ("settings.saved", "Saved: {keys}"),
    ("settings.restart", "Restarting: {services}"),
    ("addons.state.not_installed", "not installed"),
    ("addons.state.downloading", "downloading"),
    ("addons.state.verifying", "verifying"),
    ("addons.state.ready", "ready"),
    ("addons.state.error", "error"),
    ("addons.installing", "Installing the {id} add-on…"),
    ("addons.progress", "{id}"),
    ("addons.verifying", "Verifying {id}…"),
    ("addons.ready", "{id} is ready ({source})."),
    (
        "addons.install_started",
        "{id}: {state}. Follow it with `bento addons list`.",
    ),
    (
        "addons.confirm_remove",
        "Remove the {id} add-on? You can install it again later.",
    ),
    ("addons.removed", "{id}: {state}."),
    (
        "daemon.running",
        "Bento (profile {profile}) is running at {url} (pid {pid}).",
    ),
    ("daemon.unhealthy", "Not answering yet; see `bento daemon logs`."),
    ("daemon.stopped", "Bento (profile {profile}) is not running."),
    ("daemon.stop_done", "Bento (profile {profile}) stopped."),
    ("daemon.not_running", "Bento (profile {profile}) was not running."),
    ("service.written", "Service written to {path}"),
    ("service.run_these", "Enable it with:"),
    ("service.removed", "Service removed: {path}. Disable it with:"),
    ("service.absent", "There was no service at {path}."),
    ("version.api", "API {version} ({kind})"),
    ("upgrade.up_to_date", "The bento CLI is up to date ({current})."),
    (
        "upgrade.available",
        "A new bento version is available: {latest} (you have {current}).",
    ),
    ("upgrade.run_upgrade", "Update with: bento upgrade"),
    ("upgrade.installing", "Updating bento {current} → {latest}…"),
    ("upgrade.done", "bento was updated to {latest} (was {current})."),
    (
        "upgrade.restart_daemon",
        "The daemon still runs the previous version; restart it with: bento daemon restart",
    ),
    (
        "upgrade.started_window",
        "The update to {latest} continues in a new PowerShell window; close it when it finishes.",
    ),
    ("upgrade.press_enter", "Press Enter to close"),
    (
        "upgrade.manual_deb",
        "bento {current} was installed with the .deb package. To move to {latest}, run:",
    ),
    (
        "upgrade.manual_unknown",
        "This copy of bento was not set up by the installer, so it cannot update itself. To install {latest}, run:",
    ),
    ("config.saved", "Preference saved."),
    ("doctor.cli", "CLI"),
    ("doctor.target", "Connection to Bento"),
    ("doctor.version", "API version"),
    ("doctor.health", "API health"),
    ("doctor.telegram", "Telegram"),
    ("doctor.vault", "Cloud"),
    ("doctor.sync", "Sync"),
    ("doctor.relay", "Pairing relay"),
    ("doctor.disk", "Disk"),
    ("doctor.device_key", "Device key"),
    ("doctor.profile", "Profile"),
    (
        "doctor.detail.file_based_wrapping_key",
        "stored in a file (no OS keychain on this machine); protect it with `bento key protect`",
    ),
    ("doctor.detail.passphrase_protected_key", "protected by a passphrase"),
    ("doctor.detail.not_configured", "not configured"),
    ("doctor.detail.configured", "configured"),
    ("col.space", "SPACE"),
    ("col.role", "ROLE"),
    ("col.people", "PEOPLE"),
    ("col.since", "SINCE"),
    ("col.user", "TELEGRAM ID"),
    ("col.organizer", "ORGANIZER"),
    ("col.expires", "EXPIRES"),
    ("col.failed", "FAILED"),
    ("col.undoable", "CAN BE UNDONE"),
    ("col.added_by", "Added by"),
    ("col.deleted_by", "DELETED BY"),
    ("space.personal", "My space"),
    (
        "space.not_allowed",
        "`bento {command}` does not work inside a space: remove --space",
    ),
    ("space.empty", "--space needs a value: a name, an id or personal"),
    (
        "space.all_not_allowed",
        "--space all only works with `find` and `activity`",
    ),
    (
        "space.all_not_in_folder",
        "--in searches a folder of one space: it does not go with --space all",
    ),
    (
        "space.saving_in",
        "It will be saved in “{space}”: everybody in the space will see it.",
    ),
    (
        "trash.kept",
        "Still in the trash, because only whoever added them or the organizer may delete them: {count}",
    ),
    (
        "trash.confirm_empty_space",
        "Empty the trash of “{space}”? Everything you may delete is deleted forever, for everybody in the space.",
    ),
    (
        "backup.space_ended",
        "{path}: its space ended and {count} file(s) are waiting. Choose where they go with `bento backup add DIR --space SPACE`.",
    ),
    (
        "backup.shared_question",
        "New files in {path} will be saved in “{space}”, and everybody in the space will see them. Continue?",
    ),
    (
        "backup.shared_question_ended",
        "{count} file(s) of {path} will be sent to “{space}”, and the new ones from now on. Everybody in the space will see them. Continue?",
    ),
    (
        "backup.only_new",
        "Only new photos and files: what the folder already had is not sent.",
    ),
    (
        "backup.include_existing_personal",
        "--include-existing only goes with --space personal",
    ),
    (
        "activity.attention.space_join_request",
        "{name} wants to join one of your spaces: `bento spaces`.",
    ),
    (
        "activity.attention.space_joined",
        "You are in a new shared space: `bento spaces`.",
    ),
    (
        "activity.attention.space_member_joined",
        "{name} joined a shared space.",
    ),
    (
        "activity.attention.space_removed",
        "You are no longer in a shared space: `bento spaces`.",
    ),
    (
        "activity.attention.space_closed",
        "The organizer deleted a shared space: `bento spaces`.",
    ),
    (
        "activity.attention.space_bulk_trash",
        "Somebody sent {count} items to the trash of a shared space (`bento trash --space SPACE`).",
    ),
    (
        "activity.attention.space_key_changed",
        "The safety emojis of {name} are not the ones you compared: compare them again.",
    ),
    (
        "activity.attention.space_keys_unreadable",
        "Access to a shared space is still missing: ask the organizer to repair it.",
    ),
    (
        "spaces.only_shared",
        "This command is for a shared space, not for My space",
    ),
    (
        "spaces.user_format",
        "Name the person by their Telegram id or @username",
    ),
    ("spaces.name_required", "The space needs a name"),
    ("spaces.owner", "Organizer"),
    ("spaces.color", "Color"),
    ("spaces.joined", "You joined"),
    ("spaces.ended", "Ended"),
    ("spaces.requests", "Requests to review"),
    ("spaces.role.owner", "organizer"),
    ("spaces.role.member", "member"),
    ("spaces.state.active", "active"),
    ("spaces.state.bootstrapping", "getting ready"),
    ("spaces.state.downloading", "downloading {done}/{total}"),
    ("spaces.state.left", "you left"),
    ("spaces.state.removed", "you were removed"),
    ("spaces.state.closed", "deleted"),
    ("spaces.state.leaving", "leaving"),
    ("spaces.state.deleting", "being deleted"),
    ("spaces.state.repairing", "repairing access"),
    (
        "spaces.pending_requests",
        "{space}: {count} request(s) to review (`bento spaces invites {id}`)",
    ),
    ("spaces.me", "you"),
    ("spaces.member.removed", "no longer in: removed"),
    ("spaces.member.left", "no longer in: left"),
    ("spaces.member.verified", "verified"),
    ("spaces.member.key_changed", "emojis changed: compare them again"),
    ("spaces.created", "Space created: {space} ({id})"),
    (
        "spaces.created_hint",
        "Invite somebody with `bento spaces invite {id}`.",
    ),
    (
        "spaces.create_unknown",
        "It is not known whether the space was created. If this does not end well, repeat the command with `--creation-id {id}`: it will not be created twice.",
    ),
    ("spaces.renamed", "It is now called {space}"),
    ("spaces.deleted", "“{space}” is being deleted for everybody."),
    (
        "spaces.leave_question",
        "Leave “{space}”? You will no longer see what is in it; what you added stays there.",
    ),
    (
        "spaces.discard_question",
        "This device has not sent {uploads} file(s) and {changes} change(s) to “{space}” yet. Leave and lose them?",
    ),
    ("spaces.left", "You left “{space}”."),
    ("spaces.dismissed", "“{space}” is off the list."),
    (
        "spaces.repairing",
        "Repairing access to “{space}”; it finishes by itself.",
    ),
    ("spaces.repaired", "Access to “{space}” is repaired."),
    (
        "spaces.repair.removes",
        "If you repair now, Bento will remove {person} from “{space}”, because the missing key was sent from their Bento. Their Telegram account cannot come back.",
    ),
    (
        "spaces.repair.nobody",
        "As far as Bento knows now, nobody will leave “{space}”.",
    ),
    (
        "spaces.repair.someone",
        "If you repair now, Bento may remove from “{space}” the person whose Bento sent the missing key. Their Telegram account cannot come back.",
    ),
    (
        "spaces.repair.content",
        "What was added with the missing key will be lost if nobody recovers it; open Bento on your other devices first, in case one has it.",
    ),
    ("spaces.repair.question", "Repair?"),
    (
        "spaces.remove_question",
        "Remove {person} from “{space}”? They stop getting anything new, and that Telegram account cannot come back to this space.",
    ),
    (
        "spaces.remove_pending",
        "Removing {person} from “{space}”: it is not finished yet (`bento spaces show`).",
    ),
    ("spaces.removed", "{person} is no longer in “{space}”."),
    (
        "spaces.emojis_question",
        "Does the other person see exactly these emojis on their screen?",
    ),
    (
        "spaces.verify.how",
        "Compare these emojis with the ones {person} sees in their Bento, in person or on a call:",
    ),
    ("spaces.verify.done", "{person}: verified on this device."),
    ("spaces.verify.cleared", "{person}: no longer marked as verified."),
    (
        "spaces.verify.me",
        "You do not verify yourself: compare the emojis of somebody else",
    ),
    ("spaces.publishing", "The space is still getting ready; one moment…"),
    ("spaces.link", "Link"),
    ("spaces.expires", "Expires"),
    ("spaces.approved", "Let in"),
    (
        "spaces.invite.title",
        "Invitation to “{space}”. Send this link only to the person you invite:",
    ),
    ("spaces.invite.qr", "Or let them scan it:"),
    ("spaces.invite.expires", "Expires: {time}"),
    (
        "spaces.invite.next",
        "When they ask to join, see who it is with `bento spaces invites {id}`.",
    ),
    ("spaces.invite.state.open", "open"),
    ("spaces.invite.state.approved", "let in, not in yet"),
    ("spaces.invite.state.completed", "used"),
    ("spaces.invite.state.revoked", "cancelled"),
    ("spaces.invite.state.expired", "expired"),
    ("spaces.invites.empty", "There are no open invitations."),
    (
        "spaces.invites.none",
        "There are no open invitations, and none ended in the last 30 days.",
    ),
    ("spaces.outcome", "How it ended"),
    ("spaces.outcome.granted", "{person} joined the space."),
    ("spaces.outcome.regained", "{person} has access again."),
    ("spaces.outcome.used", "It was used."),
    ("spaces.outcome.cancelled", "The invitation was cancelled."),
    (
        "spaces.outcome.cancelled_guest",
        "The access of {person} was cancelled. If their Bento had not answered yet, you can send them another invitation; if it had, that Telegram account cannot join this space.",
    ),
    (
        "spaces.outcome.cancelled_member",
        "The invitation was cancelled. {person} is still in the space.",
    ),
    ("spaces.outcome.expired", "The invitation ran out of time."),
    (
        "spaces.outcome.expired_guest",
        "{person} did not get in: the invitation ran out of time. You can usually send them another one.",
    ),
    (
        "spaces.outcome.expired_member",
        "The invitation ran out of time. {person} is still in the space.",
    ),
    (
        "spaces.outcome.keys_changed",
        "It stopped working because your devices changed after you made it. Make another one.",
    ),
    (
        "spaces.outcome.keys_in_use",
        "{person} did not need their access back: their Bento can still open the space.",
    ),
    ("spaces.outcome.member_gone", "{person} is not in the space any more."),
    (
        "spaces.outcome.ended",
        "It ended on another of your devices; this one does not know why.",
    ),
    (
        "spaces.request.line",
        "  → {person} wants to join · {contact} · id {user}",
    ),
    (
        "spaces.request.back",
        "  → {person} is already in the space and asks for access again · {contact} · id {user}",
    ),
    ("spaces.request.asks", "{person} wants to join “{space}”."),
    (
        "spaces.request.readmission",
        "They are already in the space and lost access. Letting them in again replaces the access of all their devices: do it only if the emojis match.",
    ),
    (
        "spaces.request.emojis",
        "Safety emojis (the other person must see the same ones):",
    ),
    (
        "spaces.request.changed",
        "The request changed while you were looking. Check it again:",
    ),
    ("spaces.contact.yes", "in your Telegram contacts"),
    ("spaces.contact.no", "not in your Telegram contacts"),
    (
        "spaces.contact.unknown",
        "not known whether they are in your Telegram contacts",
    ),
    (
        "spaces.approve_question",
        "Let {person} in? They will see everything in the space.",
    ),
    (
        "spaces.approved_done",
        "{person}: let in; they join “{space}” once their Bento answers.",
    ),
    ("spaces.rejected", "The request of {person} was rejected."),
    ("spaces.revoked", "Invitation cancelled: the link no longer works."),
    (
        "spaces.revoke_question",
        "You already let {person} in. If their Bento has not answered yet, you can send them another invitation; if it has, that Telegram account cannot join “{space}”. Cancel their access?",
    ),
    (
        "spaces.revoke_question_final",
        "You already let {person} in and their Bento has answered. If you cancel now, that Telegram account cannot join “{space}”, not even with another invitation. Cancel their access?",
    ),
    ("spaces.join.link_required", "The invitation link is missing"),
    ("spaces.join.asked", "You asked to join “{space}”, by {owner}."),
    (
        "spaces.join.emojis",
        "Once you are in, you can compare these emojis with {owner} to check that nobody got in between:",
    ),
    (
        "spaces.join.readmission",
        "To give you access again, {owner} has to compare these emojis with you, in person or on a call:",
    ),
    ("spaces.join.hint", "Follow the request with `bento spaces joins`."),
    ("spaces.join.done", "You are in “{space}”."),
    ("spaces.join.cancelled", "You no longer ask to join “{space}”."),
    ("spaces.joins.empty", "You have not asked to join any space."),
    ("spaces.join.state.waiting_approval", "Waiting to be let in"),
    ("spaces.join.state.joining", "You were let in; getting access"),
    ("spaces.join.state.readmission", "Waiting to get access again"),
    ("spaces.join.state.bootstrapping", "Downloading the space"),
    ("spaces.join.state.completed", "In"),
    ("spaces.join.state.rejected", "Rejected"),
    ("spaces.join.state.expired", "Expired"),
    ("spaces.join.state.cancelled", "Cancelled"),
    ("spaces.join.state.failed", "Could not join"),
    ("transfers.too_many", "Too many items at once: at most {max}"),
    (
        "transfers.same_space",
        "That is already in this space: choose another one with --to",
    ),
    (
        "transfers.no_root",
        "The root cannot be copied whole: name files or folders",
    ),
    ("transfers.wait_or_not", "Use --wait or --no-wait, not both"),
    ("transfers.who_sees", "Everybody in “{space}” will see them."),
    ("transfers.progress", "Copied {copied} of {total}…"),
    ("transfers.copied", "Copied to {space}: {done} of {total}"),
    ("transfers.moved", "Moved to {space}: {done} of {total}"),
    (
        "transfers.uploading",
        "Copied to {space}; finishing the upload. The originals go to the trash afterwards ({done} of {total}).",
    ),
    (
        "transfers.running",
        "From {source} to {space}: copied {copied} of {total}",
    ),
    ("transfers.failed", "Nothing could be copied to {space}"),
    (
        "transfers.cancelled",
        "Cancelled: {copied} of {total} copied to {space}",
    ),
    (
        "transfers.undone",
        "Undone: what was in {source} goes back and the copies go to the trash of {space}",
    ),
    ("transfers.failure", "could not be copied"),
    ("transfers.more_failures", "… and {count} more"),
    (
        "transfers.show_hint",
        "It goes on by itself: `bento spaces transfers show {id}`.",
    ),
    ("transfers.undo_hint", "To undo: `bento spaces transfers undo {id}`."),
    ("transfers.empty", "There are no recent copies or moves."),
];

pub static ERRORS_ES: &[(&str, &str)] = &[
    (
        "upgrade_unreachable",
        "No se pudo consultar las versiones de Bento ({reason})",
    ),
    (
        "upgrade_failed",
        "La actualización no terminó ({reason}); tu versión actual sigue instalada",
    ),
    (
        "address_in_use",
        "No se pudo escuchar en {address} (¿puerto ocupado? prueba otro con --port)",
    ),
    ("webdav_failed", "El servidor WebDAV se detuvo por un error"),
    ("path_not_found", "No existe: {path}"),
    ("path_ambiguous", "Hay varios elementos llamados así en {path}; usa id:"),
    ("path_exists", "Ya existe: {path}"),
    ("not_a_folder", "No es una carpeta: {path}"),
    ("not_a_file", "No es un archivo: {path}"),
    ("validation_failed", "Dato no válido"),
    ("usage_error", "{message}"),
    (
        "confirmation_required",
        "Esta acción no se puede deshacer: añade --yes para confirmar",
    ),
    ("bento_unreachable", "No se puede conectar con Bento"),
    ("desktop_not_running", "La app de escritorio de Bento no está abierta"),
    (
        "daemon_not_running",
        "Bento no está en marcha para este perfil (usa `bento daemon start`)",
    ),
    (
        "daemon_start_failed",
        "Bento no pudo arrancar; mira `bento daemon logs`",
    ),
    ("daemon_already_running", "Ya hay un Bento en marcha para este perfil"),
    ("signed_out", "Bento no está conectado a Telegram"),
    ("telegram_not_authorized", "Bento no está conectado a Telegram"),
    ("no_vault", "Tu nube Bento todavía no existe"),
    ("vault_not_found", "Tu nube Bento todavía no existe"),
    ("locked", "Este dispositivo aún no tiene acceso a tu nube"),
    ("vault_locked", "Este dispositivo aún no tiene acceso a tu nube"),
    (
        "key_locked",
        "La clave de este equipo está protegida con una contraseña. Ejecuta `bento daemon start` en una terminal para escribirla",
    ),
    (
        "key_passphrase_invalid",
        "Esa contraseña no abre la clave de este equipo",
    ),
    (
        "key_passphrase_too_short",
        "La contraseña necesita al menos 8 caracteres",
    ),
    ("device_removed", "Otro dispositivo quitó este de tu nube"),
    ("telegram_not_available", "Esta instalación no puede usar Telegram"),
    ("telegram_not_configured", "Telegram no está configurado en este Bento"),
    ("telegram_flood_wait", "Telegram pidió esperar {retry_after_seconds} s"),
    ("telegram_network", "No se puede conectar con Telegram"),
    (
        "telegram_login_expired",
        "El inicio de sesión caducó; vuelve a intentarlo",
    ),
    ("telegram_code_invalid", "El código de Telegram no es válido"),
    ("telegram_password_invalid", "La contraseña no es correcta"),
    ("telegram_phone_invalid", "El número de teléfono no es válido"),
    ("asset_not_found", "No se encontró el archivo"),
    ("folder_not_found", "No se encontró la carpeta"),
    ("album_not_found", "No se encontró el álbum"),
    ("album_ambiguous", "Hay varios álbumes con ese nombre; usa id:"),
    ("trash_item_not_found", "No está en la papelera: {input}"),
    (
        "trash_item_ambiguous",
        "Hay varios elementos con ese nombre en la papelera; usa id:",
    ),
    (
        "invalid_folder_move",
        "No se puede mover una carpeta dentro de sí misma",
    ),
    (
        "endpoint_not_available",
        "Esta versión de Bento no tiene esa función; actualiza Bento",
    ),
    ("pairing_expired", "El código caducó; genera otro con `bento pair`"),
    ("pairing_rejected", "El otro dispositivo rechazó la vinculación"),
    ("pairing_cancelled", "La vinculación se canceló"),
    (
        "pairing_not_found",
        "No se encontró esa vinculación (¿se reinició Bento?)",
    ),
    ("pairing_room_not_found", "Ese código no existe o ya caducó"),
    (
        "pairing_relay_unavailable",
        "El servicio de vinculación no responde; prueba `bento pair request`",
    ),
    ("pairing_request_taken", "Otro dispositivo respondió a esta solicitud"),
    ("setting_not_found", "Ese ajuste no existe: {key}"),
    ("addon_not_found", "Ese complemento no existe: {addon}"),
    (
        "addon_install_failed",
        "No se pudo instalar el complemento {addon}: {error}",
    ),
    (
        "addon_install_timeout",
        "{addon} se sigue instalando; revisa `bento addons list`",
    ),
    ("upload_too_large", "El archivo es demasiado grande"),
    ("interrupted", "Interrumpido"),
    ("cancelled", "Cancelado"),
    (
        "spaces_disabled",
        "Los espacios compartidos no están activados en este Bento",
    ),
    (
        "space_not_found",
        "No se encontró ese espacio, o ya no está en este equipo (`bento spaces`)",
    ),
    ("space_ambiguous", "Hay varios espacios con ese nombre; usa el id"),
    (
        "space_not_ready",
        "El acceso a este espacio aún viene en camino; inténtalo en un momento",
    ),
    (
        "space_mismatch",
        "Los elementos son de otro espacio: usa --space, o `bento spaces transfer` para copiar o mover entre espacios",
    ),
    ("space_limit_reached", "Ya estás en el máximo de espacios compartidos"),
    ("space_members_limit", "El espacio ya tiene el máximo de personas"),
    (
        "space_invites_limit",
        "Hay demasiadas invitaciones abiertas; anula alguna",
    ),
    ("space_owner_required", "Solo puede hacerlo quien organiza el espacio"),
    (
        "space_owner_cannot_leave",
        "Quien organiza no puede salir: elimina el espacio con `bento spaces delete`",
    ),
    (
        "space_owner_cannot_be_removed",
        "No se puede quitar a quien organiza el espacio",
    ),
    ("space_confirm_mismatch", "El nombre de --confirm no es el del espacio"),
    (
        "space_purge_not_allowed",
        "Solo puede eliminarlo para siempre quien lo añadió o quien organiza el espacio",
    ),
    (
        "space_invite_invalid",
        "El enlace de invitación no es válido o está incompleto",
    ),
    ("space_invite_expired", "La invitación caducó; pide otra"),
    ("space_invite_revoked", "La invitación se anuló; pide otra"),
    ("space_invite_used", "La invitación ya se usó"),
    (
        "space_invite_stale",
        "La invitación ya no sirve porque el espacio cambió; pide otra",
    ),
    (
        "space_request_not_found",
        "No hay una solicitud de esa persona en esa invitación (`bento spaces invites`)",
    ),
    (
        "space_request_changed",
        "No coincide con lo que hay ahora: mira la solicitud y los emojis otra vez",
    ),
    (
        "space_readmission_unconfirmed",
        "Esta persona ya está en el espacio y pide recuperar el acceso: comparen los emojis y confírmalo con --emojis",
    ),
    ("space_already_member", "Ya forma parte de este espacio"),
    (
        "space_former_member",
        "Quien salió de un espacio, o fue quitado, no puede volver a entrar",
    ),
    (
        "space_grant_invalid",
        "No se pudo comprobar el acceso recibido; pide otra invitación",
    ),
    (
        "space_keys_unreadable",
        "Este equipo aún no puede abrir el espacio; espera a otro de tus dispositivos o a quien organiza",
    ),
    (
        "space_keys_missing",
        "Falta parte del acceso a este espacio: quien organiza debe repararlo (`bento spaces repair`)",
    ),
    (
        "space_sync_pending",
        "El espacio aún está guardando cambios; inténtalo en un momento",
    ),
    ("space_access_lost", "Ya no tienes acceso a ese espacio"),
    (
        "space_member_not_found",
        "Esa persona no está en el espacio (`bento spaces members`)",
    ),
    (
        "space_uploads_pending",
        "Este equipo aún no envió todo al espacio; espera, o usa --discard-pending para perderlo",
    ),
    (
        "space_transfer_not_found",
        "No se encontró esa transferencia (se olvidan a los 7 días)",
    ),
    (
        "space_transfer_upload_failed",
        "la copia está, pero no se pudo subir; reintenta con `bento jobs retry` (`bento jobs --state failed`)",
    ),
    (
        "space_transfer_copy_gone",
        "alguien envió la copia a la papelera antes de terminar",
    ),
    (
        "space_transfer_copy_unverified",
        "el espacio ya tenía una copia que no es el mismo archivo; el original sigue en su sitio",
    ),
    ("space_ended", "El espacio terminó"),
    (
        "space_emojis_unavailable",
        "Todavía no hay emojis que comparar con esa persona",
    ),
    (
        "space_emojis_mismatch",
        "Los emojis no coinciden: no la marques como verificada y habla con ella por otro medio",
    ),
    ("space_join_rejected", "No te admitieron en el espacio"),
    (
        "space_join_expired",
        "La invitación caducó antes de que te admitieran; pide otra",
    ),
    ("space_join_cancelled", "La solicitud para entrar se canceló"),
    ("space_join_failed", "No se pudo entrar al espacio"),
    (
        "space_join_timeout",
        "Aún no has entrado; la solicitud sigue por su cuenta",
    ),
    (
        "channel_not_listed",
        "Telegram aún no muestra este espacio en tu cuenta; inténtalo más tarde",
    ),
    (
        "vault_not_ready",
        "Tu nube aún se está preparando; inténtalo en un momento",
    ),
    ("avatar_not_found", "Esa persona no tiene foto"),
    ("disk_full", "No hay espacio suficiente en el disco"),
    ("integrity_failed", "El archivo original está dañado"),
    (
        "storage_unavailable",
        "No se pudo leer desde Telegram; inténtalo más tarde",
    ),
];

pub static ERRORS_EN: &[(&str, &str)] = &[
    ("upgrade_unreachable", "Could not check the Bento releases ({reason})"),
    (
        "upgrade_failed",
        "The update did not finish ({reason}); your current version is still installed",
    ),
    (
        "address_in_use",
        "Could not listen on {address} (port in use? pick another with --port)",
    ),
    ("webdav_failed", "The WebDAV server stopped because of an error"),
    ("path_not_found", "Not found: {path}"),
    ("path_ambiguous", "Several items match {path}; use id:"),
    ("path_exists", "Already exists: {path}"),
    ("not_a_folder", "Not a folder: {path}"),
    ("not_a_file", "Not a file: {path}"),
    ("validation_failed", "Invalid value"),
    ("usage_error", "{message}"),
    ("confirmation_required", "This cannot be undone: add --yes to confirm"),
    ("bento_unreachable", "Cannot connect to Bento"),
    ("desktop_not_running", "The Bento desktop app is not running"),
    (
        "daemon_not_running",
        "Bento is not running for this profile (use `bento daemon start`)",
    ),
    ("daemon_start_failed", "Bento could not start; see `bento daemon logs`"),
    ("daemon_already_running", "Bento is already running for this profile"),
    ("signed_out", "Bento is not connected to Telegram"),
    ("telegram_not_authorized", "Bento is not connected to Telegram"),
    ("no_vault", "Your Bento cloud does not exist yet"),
    ("vault_not_found", "Your Bento cloud does not exist yet"),
    ("locked", "This device has no access to your cloud yet"),
    ("vault_locked", "This device has no access to your cloud yet"),
    (
        "key_locked",
        "This device's key is protected by a passphrase. Run `bento daemon start` in a terminal to type it",
    ),
    (
        "key_passphrase_invalid",
        "That passphrase does not open this device's key",
    ),
    ("key_passphrase_too_short", "The passphrase needs at least 8 characters"),
    ("device_removed", "Another device removed this one from your cloud"),
    ("telegram_not_available", "This installation cannot use Telegram"),
    ("telegram_not_configured", "Telegram is not configured in this Bento"),
    ("telegram_flood_wait", "Telegram asked to wait {retry_after_seconds} s"),
    ("telegram_network", "Cannot reach Telegram"),
    ("telegram_login_expired", "The sign-in expired; try again"),
    ("telegram_code_invalid", "The Telegram code is not valid"),
    ("telegram_password_invalid", "The password is not correct"),
    ("telegram_phone_invalid", "The phone number is not valid"),
    ("asset_not_found", "File not found"),
    ("folder_not_found", "Folder not found"),
    ("album_not_found", "Album not found"),
    ("album_ambiguous", "Several albums have that name; use id:"),
    ("trash_item_not_found", "Not in the trash: {input}"),
    ("trash_item_ambiguous", "Several trashed items have that name; use id:"),
    ("invalid_folder_move", "A folder cannot be moved into itself"),
    (
        "endpoint_not_available",
        "This Bento version does not have that feature; update Bento",
    ),
    ("pairing_expired", "The code expired; create another with `bento pair`"),
    ("pairing_rejected", "The other device rejected the pairing"),
    ("pairing_cancelled", "The pairing was cancelled"),
    ("pairing_not_found", "Pairing session not found (did Bento restart?)"),
    ("pairing_room_not_found", "That code does not exist or has expired"),
    (
        "pairing_relay_unavailable",
        "The pairing service is not answering; try `bento pair request`",
    ),
    ("pairing_request_taken", "Another device answered this request"),
    ("setting_not_found", "Unknown setting: {key}"),
    ("addon_not_found", "Unknown add-on: {addon}"),
    (
        "addon_install_failed",
        "The {addon} add-on could not be installed: {error}",
    ),
    (
        "addon_install_timeout",
        "{addon} is still installing; check `bento addons list`",
    ),
    ("upload_too_large", "The file is too large"),
    ("interrupted", "Interrupted"),
    ("cancelled", "Cancelled"),
    ("spaces_disabled", "Shared spaces are not turned on in this Bento"),
    (
        "space_not_found",
        "That space was not found, or is no longer on this device (`bento spaces`)",
    ),
    ("space_ambiguous", "Several spaces have that name; use the id"),
    (
        "space_not_ready",
        "Access to this space is still on its way; try again in a moment",
    ),
    (
        "space_mismatch",
        "The items are in another space: use --space, or `bento spaces transfer` to copy or move between spaces",
    ),
    (
        "space_limit_reached",
        "You are already in the maximum number of shared spaces",
    ),
    (
        "space_members_limit",
        "The space already has the maximum number of people",
    ),
    ("space_invites_limit", "There are too many open invitations; cancel one"),
    ("space_owner_required", "Only the organizer of the space can do this"),
    (
        "space_owner_cannot_leave",
        "The organizer cannot leave: delete the space with `bento spaces delete`",
    ),
    (
        "space_owner_cannot_be_removed",
        "The organizer cannot be removed from the space",
    ),
    (
        "space_confirm_mismatch",
        "The name in --confirm is not the name of the space",
    ),
    (
        "space_purge_not_allowed",
        "Only whoever added it or the organizer can delete it forever",
    ),
    (
        "space_invite_invalid",
        "The invitation link is not valid or is incomplete",
    ),
    ("space_invite_expired", "The invitation expired; ask for a new one"),
    (
        "space_invite_revoked",
        "The invitation was cancelled; ask for a new one",
    ),
    ("space_invite_used", "The invitation was already used"),
    (
        "space_invite_stale",
        "The invitation no longer works because the space changed; ask for a new one",
    ),
    (
        "space_request_not_found",
        "That invitation has no request from that person (`bento spaces invites`)",
    ),
    (
        "space_request_changed",
        "It does not match what is there now: look at the request and the emojis again",
    ),
    (
        "space_readmission_unconfirmed",
        "This person is already in the space and asks for access again: compare the emojis together and confirm with --emojis",
    ),
    ("space_already_member", "Already in this space"),
    (
        "space_former_member",
        "Somebody who left a space, or was removed, cannot join it again",
    ),
    (
        "space_grant_invalid",
        "The access received could not be checked; ask for a new invitation",
    ),
    (
        "space_keys_unreadable",
        "This device cannot open the space yet; wait for another device of yours or the organizer",
    ),
    (
        "space_keys_missing",
        "Part of the access to this space is missing: the organizer has to repair it (`bento spaces repair`)",
    ),
    (
        "space_sync_pending",
        "The space is still saving changes; try again in a moment",
    ),
    ("space_access_lost", "You no longer have access to that space"),
    (
        "space_member_not_found",
        "That person is not in the space (`bento spaces members`)",
    ),
    (
        "space_uploads_pending",
        "This device has not sent everything to the space yet; wait, or use --discard-pending to lose it",
    ),
    (
        "space_transfer_not_found",
        "That transfer was not found (they are forgotten after 7 days)",
    ),
    (
        "space_transfer_upload_failed",
        "the copy is there, but its upload failed; retry it with `bento jobs retry` (`bento jobs --state failed`)",
    ),
    (
        "space_transfer_copy_gone",
        "somebody sent the copy to the trash before the end",
    ),
    (
        "space_transfer_copy_unverified",
        "the space already had a copy that is not the same file; the original is still in its place",
    ),
    ("space_ended", "The space ended"),
    (
        "space_emojis_unavailable",
        "There are no emojis to compare with that person yet",
    ),
    (
        "space_emojis_mismatch",
        "The emojis do not match: do not mark them as verified, and talk to them some other way",
    ),
    ("space_join_rejected", "You were not let into the space"),
    (
        "space_join_expired",
        "The invitation expired before you were let in; ask for a new one",
    ),
    ("space_join_cancelled", "The request to join was cancelled"),
    ("space_join_failed", "The space could not be joined"),
    (
        "space_join_timeout",
        "You are not in yet; the request goes on by itself",
    ),
    (
        "channel_not_listed",
        "Telegram does not show this space in your account yet; try again later",
    ),
    (
        "vault_not_ready",
        "Your cloud is still getting ready; try again in a moment",
    ),
    ("avatar_not_found", "That person has no photo"),
    ("disk_full", "There is not enough disk space"),
    ("integrity_failed", "The original file is damaged"),
    (
        "storage_unavailable",
        "It could not be read from Telegram; try again later",
    ),
];

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    #[test]
    fn both_languages_have_the_same_keys() {
        let es: std::collections::BTreeSet<_> = ES.iter().map(|(key, _)| *key).collect();
        let en: std::collections::BTreeSet<_> = EN.iter().map(|(key, _)| *key).collect();
        assert_eq!(es, en);
        let es_err: std::collections::BTreeSet<_> = ERRORS_ES.iter().map(|(key, _)| *key).collect();
        let en_err: std::collections::BTreeSet<_> = ERRORS_EN.iter().map(|(key, _)| *key).collect();
        assert_eq!(es_err, en_err);
    }

    #[test]
    fn templates_format_and_missing_params_render_question_mark() {
        let es = Translator::new("es");
        assert_eq!(
            es.t_with("error.next", &[("command", "bento setup".into())]),
            "Siguiente paso: bento setup"
        );
        assert_eq!(es.t("error.next"), "Siguiente paso: ?");
        let en = Translator::new("en");
        assert_eq!(en.t("app.interrupted"), "Interrupted");
        assert_eq!(en.t("no.such.key"), "no.such.key");
        assert_eq!(Translator::new("fr").lang, "es");
    }

    #[test]
    fn values_render_as_display_strings() {
        assert_eq!(display_str(&json!(true)), "True");
        assert_eq!(display_str(&json!(null)), "None");
        assert_eq!(display_str(&json!(3)), "3");
        assert_eq!(display_str(&json!(1.5)), "1.5");
        assert_eq!(display_str(&json!(["a", 1])), "['a', 1]");
        assert_eq!(
            format_map("{a} {{x}}", &json!({"a": 1}).as_object().cloned().unwrap()),
            Some("1 {x}".into())
        );
        assert_eq!(format_map("{0}", &Map::new()), None);
    }

    #[test]
    fn error_messages_use_details_and_fallback() {
        let en = Translator::new("en");
        let details = json!({"key": "x"}).as_object().cloned().unwrap();
        assert_eq!(
            en.error_message("setting_not_found", "fallback", &details),
            "Unknown setting: x"
        );
        assert_eq!(en.error_message("unknown_code", "fallback", &details), "fallback");
        assert_eq!(en.error_message("unknown_code", "", &details), "unknown_code");
    }

    #[test]
    fn attention_falls_back_to_kind() {
        let en = Translator::new("en");
        assert_eq!(en.attention(&json!({"kind": "zzz_unknown"})), "zzz_unknown");
    }

    #[test]
    fn detect_lang_precedence() {
        assert_eq!(detect_lang(Some("en"), &env(&[("BENTO_LANG", "es")]), None), "en");
        assert_eq!(detect_lang(None, &env(&[("BENTO_LANG", "EN_us")]), None), "en");
        assert_eq!(detect_lang(None, &env(&[("LANG", "en_US.UTF-8")]), None), "en");
        assert_eq!(
            detect_lang(None, &env(&[("LC_ALL", "de_DE"), ("LANG", "en_US")]), None),
            "es"
        );
        assert_eq!(detect_lang(None, &env(&[]), None), "es");
    }
}
