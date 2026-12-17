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
            self.t_map(&key, &params)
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
        "Escribe el último grupo del código para confirmar que lo guardaste (Enter para más tarde):",
    ),
    ("recovery.confirm_mismatch", "No coincide. Revisa el último grupo."),
    (
        "recovery.confirm_later",
        "Puedes confirmarlo después con `bento vault recovery confirm ÚLTIMO_GRUPO`.",
    ),
    (
        "recovery.confirm_rotate",
        "¿Generar un código de recuperación nuevo? El anterior dejará de funcionar.",
    ),
    ("recovery.rotated", "Código de recuperación nuevo generado."),
    ("recovery.valid", "El código es válido."),
    ("recovery.invalid", "El código no es válido."),
    ("recovery.confirmed", "Kit de recuperación confirmado."),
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
        "guardada en un archivo (no hay llavero del sistema en este equipo)",
    ),
    ("doctor.detail.not_configured", "sin configurar"),
    ("doctor.detail.configured", "configurado"),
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
        "Type the last group of the code to confirm you saved it (Enter for later):",
    ),
    ("recovery.confirm_mismatch", "It does not match. Check the last group."),
    (
        "recovery.confirm_later",
        "You can confirm it later with `bento vault recovery confirm LAST_GROUP`.",
    ),
    (
        "recovery.confirm_rotate",
        "Generate a new recovery code? The old one will stop working.",
    ),
    ("recovery.rotated", "New recovery code generated."),
    ("recovery.valid", "The code is valid."),
    ("recovery.invalid", "The code is not valid."),
    ("recovery.confirmed", "Recovery kit confirmed."),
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
        "stored in a file (no OS keychain on this machine)",
    ),
    ("doctor.detail.not_configured", "not configured"),
    ("doctor.detail.configured", "configured"),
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
];

pub static ERRORS_EN: &[(&str, &str)] = &[
    ("upgrade_unreachable", "Could not check the Bento releases ({reason})"),
    (
        "upgrade_failed",
        "The update did not finish ({reason}); your current version is still installed",
    ),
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
