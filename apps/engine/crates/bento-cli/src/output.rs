//! Rendering: one JSON document on stdout (`--json`) or concise human output; progress and prompts on stderr.

use std::io::{self, BufRead, IsTerminal, Write};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use chrono::{DateTime, FixedOffset, Local, NaiveDateTime};
use serde_json::{Map, Value};

use crate::errors::CliError;
use crate::i18n::Translator;

pub fn is_tty_stdout() -> bool {
    io::stdout().is_terminal()
}

pub fn is_tty_stderr() -> bool {
    io::stderr().is_terminal()
}

pub fn is_tty_stdin() -> bool {
    io::stdin().is_terminal()
}

fn is_combining(c: char) -> bool {
    matches!(c as u32,
        0x0300..=0x036F | 0x0483..=0x0489 | 0x0591..=0x05BD | 0x05BF | 0x05C1..=0x05C2 | 0x05C4..=0x05C5
        | 0x05C7 | 0x0610..=0x061A | 0x064B..=0x065F | 0x0670 | 0x06D6..=0x06DC | 0x06DF..=0x06E4
        | 0x06E7..=0x06E8 | 0x06EA..=0x06ED | 0x0E31 | 0x0E34..=0x0E3A | 0x0E47..=0x0E4E
        | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0x302A..=0x302F | 0x3099..=0x309A
        | 0xFE20..=0xFE2F)
}

fn is_wide(c: char) -> bool {
    matches!(c as u32,
        0x1100..=0x115F | 0x231A..=0x231B | 0x2329..=0x232A | 0x23E9..=0x23EC | 0x23F0 | 0x23F3
        | 0x25FD..=0x25FE | 0x2614..=0x2615 | 0x2648..=0x2653 | 0x267F | 0x2693 | 0x26A1 | 0x26AA..=0x26AB
        | 0x26BD..=0x26BE | 0x26C4..=0x26C5 | 0x26CE | 0x26D4 | 0x26EA | 0x26F2..=0x26F3 | 0x26F5 | 0x26FA
        | 0x26FD | 0x2705 | 0x270A..=0x270B | 0x2728 | 0x274C | 0x274E | 0x2753..=0x2755 | 0x2757
        | 0x2795..=0x2797 | 0x27B0 | 0x27BF | 0x2B1B..=0x2B1C | 0x2B50 | 0x2B55 | 0x2E80..=0x303E
        | 0x3041..=0x33FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xA000..=0xA4CF | 0xA960..=0xA97F
        | 0xAC00..=0xD7A3 | 0xF900..=0xFAFF | 0xFE10..=0xFE19 | 0xFE30..=0xFE6F | 0xFF00..=0xFF60
        | 0xFFE0..=0xFFE6 | 0x16FE0..=0x16FE4 | 0x17000..=0x18AFF | 0x1B000..=0x1B2FF | 0x1F004 | 0x1F0CF
        | 0x1F18E | 0x1F191..=0x1F19A | 0x1F200..=0x1F202 | 0x1F210..=0x1F23B | 0x1F240..=0x1F248
        | 0x1F250..=0x1F251 | 0x1F260..=0x1F265 | 0x1F300..=0x1F320 | 0x1F32D..=0x1F335 | 0x1F337..=0x1F37C
        | 0x1F37E..=0x1F393 | 0x1F3A0..=0x1F3CA | 0x1F3CF..=0x1F3D3 | 0x1F3E0..=0x1F3F0 | 0x1F3F4
        | 0x1F3F8..=0x1F43E | 0x1F440 | 0x1F442..=0x1F4FC | 0x1F4FF..=0x1F53D | 0x1F54B..=0x1F54E
        | 0x1F550..=0x1F567 | 0x1F57A | 0x1F595..=0x1F596 | 0x1F5A4 | 0x1F5FB..=0x1F64F | 0x1F680..=0x1F6C5
        | 0x1F6CC | 0x1F6D0..=0x1F6D2 | 0x1F6D5..=0x1F6D7 | 0x1F6DC..=0x1F6DF | 0x1F6EB..=0x1F6EC
        | 0x1F6F4..=0x1F6FC | 0x1F7E0..=0x1F7EB | 0x1F7F0 | 0x1F90C..=0x1F93A | 0x1F93C..=0x1F945
        | 0x1F947..=0x1F9FF | 0x1FA70..=0x1FAFF | 0x20000..=0x2FFFD | 0x30000..=0x3FFFD)
}

/// Display columns of `text` (East Asian wide/fullwidth count 2, combining marks and ZWJ/VS16 count 0).
pub fn display_width(text: &str) -> usize {
    text.chars()
        .map(|c| {
            if is_combining(c) || c == '\u{200D}' || c == '\u{FE0F}' {
                0
            } else if is_wide(c) {
                2
            } else {
                1
            }
        })
        .sum()
}

/// Text somebody else chose (a file's, a person's or a space's name), without what could rewrite the terminal around
/// it.
pub fn safe_text(text: &str) -> String {
    text.chars().filter(|c| !is_steering(*c)).collect()
}

/// [`safe_text`] that keeps line breaks and tabs, for whole messages.
fn safe_lines(text: &str) -> String {
    text.chars()
        .filter(|c| matches!(c, '\n' | '\t') || !is_steering(*c))
        .collect()
}

/// Control characters and the ones that change the direction of the text.
fn is_steering(c: char) -> bool {
    c.is_control() || matches!(c, '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

pub fn pad(text: &str, width: usize) -> String {
    let mut padded = text.to_string();
    padded.push_str(&" ".repeat(width.saturating_sub(display_width(text))));
    padded
}

pub fn human_size(value: Option<i64>, lang: &str) -> String {
    let Some(value) = value else {
        return "-".into();
    };
    let mut size = value as f64;
    for unit in ["B", "KB", "MB", "GB", "TB"] {
        if size < 1024.0 || unit == "TB" {
            let text = if unit == "B" {
                format!("{} {unit}", size as i64)
            } else {
                format!("{size:.1} {unit}")
            };
            return if lang == "es" { text.replace('.', ",") } else { text };
        }
        size /= 1024.0;
    }
    value.to_string()
}

/// `YYYY-MM-DD HH:MM` in local time for ISO timestamps; anything unparsable is returned unchanged.
pub fn human_date(value: Option<&str>) -> String {
    let Some(value) = value.filter(|v| !v.is_empty()) else {
        return "-".into();
    };
    if let Ok(parsed) = DateTime::<FixedOffset>::parse_from_rfc3339(value) {
        return parsed.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string();
    }
    for format in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M",
    ] {
        if let Ok(parsed) = NaiveDateTime::parse_from_str(value, format) {
            return parsed.format("%Y-%m-%d %H:%M").to_string();
        }
    }
    if let Ok(parsed) = DateTime::parse_from_str(value, "%Y-%m-%d %H:%M:%S%.f%:z") {
        return parsed.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string();
    }
    if let Ok(date) = chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d") {
        return format!("{} 00:00", date.format("%Y-%m-%d"));
    }
    value.to_string()
}

/// A cloneable in-memory sink (tests and captured runs).
#[derive(Clone, Default, Debug)]
pub struct SharedBuffer(pub Arc<Mutex<Vec<u8>>>);

impl SharedBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn contents(&self) -> String {
        let guard = self.0.lock().unwrap_or_else(|poison| poison.into_inner());
        String::from_utf8_lossy(&guard).into_owned()
    }
}

impl Write for SharedBuffer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Where an `Output` writes and reads, plus whether each stream is a terminal.
pub struct Streams {
    pub stdout: Box<dyn Write + Send>,
    pub stderr: Box<dyn Write + Send>,
    pub stdin: Box<dyn BufRead + Send>,
    pub stdout_tty: bool,
    pub stderr_tty: bool,
    pub stdin_tty: bool,
}

impl Streams {
    pub fn process() -> Self {
        Self {
            stdout: Box::new(io::stdout()),
            stderr: Box::new(io::stderr()),
            stdin: Box::new(io::BufReader::new(io::stdin())),
            stdout_tty: is_tty_stdout(),
            stderr_tty: is_tty_stderr(),
            stdin_tty: is_tty_stdin(),
        }
    }

    /// Captured streams (no TTYs); returns the stdout and stderr buffers.
    pub fn captured(stdin: &str) -> (Self, SharedBuffer, SharedBuffer) {
        let stdout = SharedBuffer::new();
        let stderr = SharedBuffer::new();
        let streams = Self {
            stdout: Box::new(stdout.clone()),
            stderr: Box::new(stderr.clone()),
            stdin: Box::new(io::Cursor::new(stdin.as_bytes().to_vec())),
            stdout_tty: false,
            stderr_tty: false,
            stdin_tty: false,
        };
        (streams, stdout, stderr)
    }
}

pub struct Output {
    pub json_mode: bool,
    pub quiet: bool,
    pub t: Translator,
    pub emitted: bool,
    stdout: Box<dyn Write + Send>,
    stderr: Box<dyn Write + Send>,
    stdin: Box<dyn BufRead + Send>,
    stdout_tty: bool,
    stderr_tty: bool,
    stdin_tty: bool,
    /// Set when stdout is gone (`bento ls | head`): further writes are dropped silently.
    pub broken_pipe: bool,
}

impl Output {
    pub fn new(json_mode: bool, quiet: bool, translator: Translator) -> Self {
        Self::with_streams(json_mode, quiet, translator, Streams::process())
    }

    pub fn with_streams(json_mode: bool, quiet: bool, translator: Translator, streams: Streams) -> Self {
        Self {
            json_mode,
            quiet,
            t: translator,
            emitted: false,
            stdout: streams.stdout,
            stderr: streams.stderr,
            stdin: streams.stdin,
            stdout_tty: streams.stdout_tty,
            stderr_tty: streams.stderr_tty,
            stdin_tty: streams.stdin_tty,
            broken_pipe: false,
        }
    }

    pub fn lang(&self) -> &'static str {
        self.t.lang
    }

    /// Prompts are allowed only when both stdin and stderr are terminals.
    pub fn interactive(&self) -> bool {
        self.stdin_tty && self.stderr_tty
    }

    pub fn stderr_tty(&self) -> bool {
        self.stderr_tty
    }

    pub fn stdout_tty(&self) -> bool {
        self.stdout_tty
    }

    pub fn stdin_tty(&self) -> bool {
        self.stdin_tty
    }

    // Raw writes ------------------------------------------------------------------------------

    fn out_bytes(&mut self, bytes: &[u8]) {
        if self.broken_pipe {
            return;
        }
        if let Err(error) = self.stdout.write_all(bytes).and_then(|_| self.stdout.flush()) {
            if error.kind() == io::ErrorKind::BrokenPipe {
                self.broken_pipe = true;
            }
        }
    }

    fn err_text(&mut self, text: &str) {
        let _ = self.stderr.write_all(text.as_bytes());
        let _ = self.stderr.flush();
    }

    pub fn write_stdout(&mut self, text: &str) {
        self.out_bytes(text.as_bytes());
    }

    pub fn write_stdout_bytes(&mut self, bytes: &[u8]) {
        self.out_bytes(bytes);
    }

    pub fn write_stderr(&mut self, text: &str) {
        self.err_text(text);
    }

    pub fn stdout_write(&mut self, text: &str) {
        self.write_stdout(text);
    }

    pub fn stderr_write(&mut self, text: &str) {
        self.write_stderr(text);
    }

    /// One line from stdin without the trailing newline; `None` on EOF.
    pub fn read_stdin_line(&mut self) -> Result<Option<String>, CliError> {
        let mut line = String::new();
        let read = self
            .stdin
            .read_line(&mut line)
            .map_err(|error| CliError::new("stdin_unreadable", &error.to_string(), Map::new(), Some(1)))?;
        if read == 0 {
            return Ok(None);
        }
        Ok(Some(line.trim_end_matches(['\n', '\r']).to_string()))
    }

    /// Everything left on stdin.
    pub fn read_stdin_all(&mut self) -> Result<String, CliError> {
        let mut text = String::new();
        io::Read::read_to_string(&mut self.stdin, &mut text)
            .map_err(|error| CliError::new("stdin_unreadable", &error.to_string(), Map::new(), Some(1)))?;
        Ok(text)
    }

    // Results ---------------------------------------------------------------------------------

    pub fn result<F>(&mut self, data: &Value, human: F)
    where
        F: FnOnce(&mut Output, &Value),
    {
        self.emitted = true;
        if self.json_mode {
            self.json(data);
        } else {
            human(self, data);
        }
    }

    /// A result with no human renderer: always the JSON document.
    pub fn result_raw(&mut self, data: &Value) {
        self.emitted = true;
        self.json(data);
    }

    /// JSON on stdout, indented on a terminal and compact otherwise.
    pub fn json(&mut self, data: &Value) {
        self.json_with(data, None);
    }

    pub fn json_with(&mut self, data: &Value, compact: Option<bool>) {
        let use_compact = compact.unwrap_or(!self.stdout_tty);
        let text = dumps(data, use_compact);
        self.out_bytes(format!("{text}\n").as_bytes());
    }

    fn json_stderr(&mut self, data: &Value) {
        let text = dumps(data, true);
        self.err_text(&format!("{text}\n"));
    }

    /// Human result text (stdout).
    pub fn line(&mut self, text: &str) {
        self.out_bytes(format!("{}\n", safe_lines(text)).as_bytes());
    }

    /// Progress event for long-running commands: one compact NDJSON line on stderr in JSON mode
    /// (stdout still carries exactly one final document); nothing in human mode.
    pub fn event(&mut self, name: &str, data: Value) {
        if !self.json_mode {
            return;
        }
        let mut document = Map::new();
        document.insert("event".into(), Value::String(name.to_string()));
        if let Value::Object(fields) = data {
            for (key, value) in fields {
                document.insert(key, value);
            }
        }
        self.json_stderr(&Value::Object(document));
    }

    /// Human hints and status (stderr); silent with --json or --quiet.
    pub fn note(&mut self, text: &str) {
        if self.json_mode || self.quiet {
            return;
        }
        self.err_text(&format!("{}\n", safe_lines(text)));
    }

    pub fn table(&mut self, headers: &[String], rows: &[Vec<String>], empty: Option<&str>) {
        if rows.is_empty() {
            if let Some(empty) = empty.filter(|e| !e.is_empty()) {
                self.line(empty);
            }
            return;
        }
        let rows: Vec<Vec<String>> = rows
            .iter()
            .map(|row| row.iter().map(|cell| safe_text(cell)).collect())
            .collect();
        let mut widths: Vec<usize> = headers.iter().map(|h| display_width(h)).collect();
        for row in &rows {
            for (index, cell) in row.iter().enumerate() {
                if index >= widths.len() {
                    widths.push(0);
                }
                widths[index] = widths[index].max(display_width(cell));
            }
        }
        let render = |cells: &[String]| -> String {
            cells
                .iter()
                .enumerate()
                .map(|(i, cell)| pad(cell, widths[i]))
                .collect::<Vec<_>>()
                .join("  ")
                .trim_end()
                .to_string()
        };
        let header_line = render(headers);
        self.line(&header_line);
        for row in &rows {
            let text = render(row);
            self.line(&text);
        }
    }

    pub fn fields(&mut self, pairs: &[(String, Option<String>)]) {
        let width = pairs.iter().map(|(label, _)| display_width(label)).max().unwrap_or(0);
        for (label, value) in pairs {
            let shown = match value {
                None => "-".to_string(),
                Some(text) if text.is_empty() => "-".to_string(),
                Some(text) => text.clone(),
            };
            let text = format!("{} {}", pad(&format!("{label}:"), width + 1), shown);
            self.line(&text);
        }
    }

    pub fn error(&mut self, error: &CliError) {
        if self.json_mode {
            self.json_stderr(&error.to_json());
            return;
        }
        let message = self.t.error_message(&error.code, &error.message, &error.details);
        let prefix = self.t.t("error.prefix");
        let mut text = format!("{prefix}: {message}\n");
        if let Some(Value::Array(candidates)) = error.details.get("candidates") {
            if !candidates.is_empty() {
                text.push_str(&self.t.t("error.candidates"));
                text.push('\n');
                for candidate in candidates {
                    if let Value::Object(candidate) = candidate {
                        let field = |key: &str| match candidate.get(key) {
                            Some(Value::String(s)) => s.clone(),
                            Some(Value::Null) | None => String::new(),
                            Some(other) => other.to_string(),
                        };
                        let id = match candidate.get("id") {
                            Some(Value::String(s)) => s.clone(),
                            Some(Value::Null) | None => "None".to_string(),
                            Some(other) => other.to_string(),
                        };
                        let created = candidate.get("created_at").and_then(Value::as_str);
                        text.push_str(&format!(
                            "  id:{id}  {}  {}  {}\n",
                            field("kind"),
                            field("path"),
                            human_date(created)
                        ));
                    }
                }
            }
        }
        if let Some(Value::String(next)) = error.details.get("next") {
            text.push_str(&self.t.t_with("error.next", &[("command", next.clone())]));
            text.push('\n');
        }
        self.err_text(&safe_lines(&text));
    }

    // Prompts ---------------------------------------------------------------------------------

    pub fn prompt(&mut self, question: &str, secret: bool) -> Result<String, CliError> {
        self.err_text(&format!("{} ", safe_lines(question)));
        if secret && self.stdin_tty {
            return read_secret_line().map_err(|_| eof_error());
        }
        match self.read_stdin_line()? {
            Some(answer) => Ok(answer.trim().to_string()),
            None => Err(eof_error()),
        }
    }

    pub fn confirm(&mut self, question: &str, default: bool) -> Result<bool, CliError> {
        let suffix = if default {
            self.t.t("prompt.yes_no_default_yes")
        } else {
            self.t.t("prompt.yes_no")
        };
        let answer = self
            .prompt(&format!("{question} {suffix}"), false)?
            .trim()
            .to_lowercase();
        if answer.is_empty() {
            return Ok(default);
        }
        Ok(matches!(answer.as_str(), "s" | "si" | "sí" | "y" | "yes"))
    }

    pub fn progress(&self, total: i64, label: &str) -> Progress {
        let enabled = self.stderr_tty && !self.json_mode && !self.quiet;
        Progress::new(total, label, enabled, self.lang())
    }
}

fn eof_error() -> CliError {
    // End of input is reported as an interruption-like cancel.
    CliError::new("cancelled", "Cancelled", Map::new(), Some(1))
}

/// Reads a line from the terminal without echo where `stty` is available (POSIX); otherwise a plain read.
pub(crate) fn read_secret_line() -> io::Result<String> {
    #[cfg(unix)]
    {
        use std::process::{Command, Stdio};
        let tty_in = || std::fs::File::open("/dev/tty").map(Stdio::from);
        let disabled = tty_in()
            .and_then(|stdin| Command::new("stty").arg("-echo").stdin(stdin).status())
            .map(|status| status.success())
            .unwrap_or(false);
        let mut line = String::new();
        let result = io::stdin().read_line(&mut line);
        if disabled {
            let _ = tty_in().and_then(|stdin| Command::new("stty").arg("echo").stdin(stdin).status());
            let _ = io::stderr().write_all(b"\n");
        }
        result?;
        Ok(line.trim_end_matches(['\n', '\r']).to_string())
    }
    #[cfg(not(unix))]
    {
        let mut line = String::new();
        io::stdin().read_line(&mut line)?;
        Ok(line.trim_end_matches(['\n', '\r']).to_string())
    }
}

/// JSON with raw non-ASCII and the separators `", "`/`": "` compact,
/// two-space indentation otherwise.
pub fn dumps(data: &Value, compact: bool) -> String {
    let mut text = String::new();
    if compact {
        write_compact(data, &mut text);
        text
    } else {
        serde_json::to_string_pretty(data).unwrap_or_else(|_| "null".into())
    }
}

fn write_compact(value: &Value, out: &mut String) {
    match value {
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                write_compact(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            out.push('{');
            for (index, (key, item)) in map.iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                out.push_str(&serde_json::to_string(key).unwrap_or_default());
                out.push_str(": ");
                write_compact(item, out);
            }
            out.push('}');
        }
        other => out.push_str(&serde_json::to_string(other).unwrap_or_else(|_| "null".into())),
    }
}

struct ProgressState {
    total: i64,
    done: i64,
    last: Option<Instant>,
}

/// A single-line progress bar on stderr (TTY only). Cloneable so upload/download workers can advance it.
#[derive(Clone)]
pub struct Progress {
    state: Arc<Mutex<ProgressState>>,
    label: String,
    enabled: bool,
    lang: &'static str,
}

impl Progress {
    pub fn new(total: i64, label: &str, enabled: bool, lang: &'static str) -> Self {
        Self {
            state: Arc::new(Mutex::new(ProgressState {
                total: total.max(0),
                done: 0,
                last: None,
            })),
            label: label.to_string(),
            enabled,
            lang,
        }
    }

    pub fn total(&self) -> i64 {
        self.lock().total
    }

    pub fn done(&self) -> i64 {
        self.lock().done
    }

    pub fn set_total(&self, total: i64) {
        self.lock().total = total.max(0);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ProgressState> {
        self.state.lock().unwrap_or_else(|poison| poison.into_inner())
    }

    pub fn advance(&self, amount: i64) {
        self.lock().done += amount;
        self.render(false);
    }

    pub fn set_done(&self, done: i64) {
        self.lock().done = done;
        self.render(false);
    }

    pub fn render(&self, force: bool) {
        if !self.enabled {
            return;
        }
        let mut state = self.lock();
        let now = Instant::now();
        if !force {
            if let Some(last) = state.last {
                if now.duration_since(last).as_secs_f64() < 0.1 && state.done < state.total {
                    return;
                }
            }
        }
        state.last = Some(now);
        let columns = columns();
        let ratio = if state.total == 0 {
            1.0
        } else {
            (state.done as f64 / state.total as f64).min(1.0)
        };
        let bar_width = (columns.saturating_sub(40)).clamp(10, 30);
        let filled = (bar_width as f64 * ratio) as usize;
        let bar = format!("{}{}", "█".repeat(filled), "░".repeat(bar_width - filled));
        let mut text = format!("\r{} {} {:3}%", self.label, bar, (ratio * 100.0) as i64);
        if state.total > 0 {
            text.push_str(&format!(
                "  {}/{}",
                human_size(Some(state.done), self.lang),
                human_size(Some(state.total), self.lang)
            ));
        }
        let limit = columns.saturating_sub(1);
        let shown: String = text.chars().take(limit).collect();
        let mut stderr = io::stderr();
        let _ = stderr.write_all(shown.as_bytes());
        let _ = stderr.flush();
    }

    pub fn close(&self) {
        if self.enabled {
            self.render(true);
            let mut stderr = io::stderr();
            let _ = stderr.write_all(b"\n");
            let _ = stderr.flush();
        }
    }
}

fn columns() -> usize {
    std::env::var("COLUMNS")
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|c| *c > 0)
        .unwrap_or(80)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn output(json_mode: bool, lang: &str) -> (Output, SharedBuffer, SharedBuffer) {
        let (streams, stdout, stderr) = Streams::captured("");
        (
            Output::with_streams(json_mode, false, Translator::new(lang), streams),
            stdout,
            stderr,
        )
    }

    #[test]
    fn names_cannot_steer_the_terminal() {
        let name = "foto\u{1b}]52;c;eA==\u{7}\u{9b}2K\u{202e}gpj.jpg";
        let (mut out, stdout, stderr) = output(false, "es");
        out.line(&format!("{name}\n\tfin"));
        out.table(
            &["Nombre".into(), "B".into()],
            &[vec![format!("{name}\nfalsa"), "x".into()]],
            None,
        );
        out.fields(&[("Nombre".into(), Some(name.into()))]);
        out.note(name);
        out.error(&CliError::new("other", name, Map::new(), Some(1)));
        let shown = stdout.contents();
        assert!(shown.starts_with("foto]52;c;eA==2Kgpj.jpg\n\tfin\n"), "{shown:?}");
        assert!(
            shown.contains("gpj.jpgfalsa  x\n"),
            "a cell stays in its row: {shown:?}"
        );
        for text in [shown, stderr.contents()] {
            assert!(text.contains("gpj.jpg"));
            assert!(
                text.chars().all(|c| matches!(c, '\n' | '\t') || !is_steering(c)),
                "{text:?}"
            );
        }
        let (mut out, stdout, _) = output(false, "es");
        out.line("Año 2026 · 👨\u{200d}👩\u{200d}👧 日本");
        assert_eq!(stdout.contents(), "Año 2026 · 👨\u{200d}👩\u{200d}👧 日本\n");
    }

    #[test]
    fn sizes_follow_the_language() {
        assert_eq!(human_size(Some(512), "es"), "512 B");
        assert_eq!(human_size(Some(1536), "es"), "1,5 KB");
        assert_eq!(human_size(Some(1536), "en"), "1.5 KB");
        assert_eq!(human_size(Some(5 * 1024 * 1024 * 1024), "en"), "5.0 GB");
        assert_eq!(human_size(None, "en"), "-");
    }

    #[test]
    fn table_alignment_counts_wide_characters() {
        let (mut out, stdout, _) = output(false, "es");
        out.table(
            &["A".into(), "B".into()],
            &[vec!["🐙x".into(), "1".into()], vec!["ab".into(), "22".into()]],
            None,
        );
        let text = stdout.contents();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(display_width("🐙x"), 3);
        let columns: Vec<usize> = lines[1..]
            .iter()
            .zip(["1", "22"])
            .map(|(line, cell)| display_width(&line[..line.rfind(cell).unwrap()]))
            .collect();
        assert_eq!(columns, vec![5, 5]);
    }

    #[test]
    fn events_are_ndjson_on_stderr_only_in_json_mode() {
        let (mut out, stdout, stderr) = output(true, "es");
        out.event("pairing_code", json!({"code": "K7Q2-MXR9-T4WA"}));
        out.result_raw(&json!({"ok": true}));
        let event: Value = serde_json::from_str(stderr.contents().trim()).unwrap();
        assert_eq!(event, json!({"event": "pairing_code", "code": "K7Q2-MXR9-T4WA"}));
        let result: Value = serde_json::from_str(stdout.contents().trim()).unwrap();
        assert_eq!(result, json!({"ok": true}));
        let (mut human, human_out, human_err) = output(false, "es");
        human.event("pairing_code", json!({"code": "K7Q2-MXR9-T4WA"}));
        assert_eq!(human_out.contents(), "");
        assert_eq!(human_err.contents(), "");
    }

    #[test]
    fn json_errors_go_to_stderr() {
        let (mut out, stdout, stderr) = output(true, "en");
        out.error(&CliError::from_json(
            "path_not_found",
            "Path not found",
            json!({"path": "/x"}),
            None,
        ));
        assert_eq!(stdout.contents(), "");
        let document: Value = serde_json::from_str(stderr.contents().trim()).unwrap();
        assert_eq!(document["error"]["code"], "path_not_found");
        assert_eq!(document["error"]["exit_code"], 3);
    }

    #[test]
    fn compact_dumps_use_compact_separators() {
        assert_eq!(
            dumps(&json!({"a": [1, "é"], "b": null}), true),
            r#"{"a": [1, "é"], "b": null}"#
        );
    }

    #[test]
    fn human_dates() {
        assert_eq!(human_date(None), "-");
        assert_eq!(human_date(Some("not a date")), "not a date");
        assert_eq!(human_date(Some("2024-05-01T10:20:30")), "2024-05-01 10:20");
    }

    #[test]
    fn fields_use_dash_for_missing() {
        let (mut out, stdout, _) = output(false, "es");
        out.fields(&[("Nombre".into(), Some("x".into())), ("Id".into(), None)]);
        assert_eq!(stdout.contents(), "Nombre: x\nId:     -\n");
    }
}
