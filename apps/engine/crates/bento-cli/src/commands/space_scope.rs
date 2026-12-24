//! `--space`: which commands take it, which space it names, and the helpers every command about a space shares.
//!
//! Without the flag no request names a space, so the engine applies its default (the personal one) and scripts written
//! before shared spaces send exactly what they always sent.

use std::collections::HashMap;

use serde_json::{Map, Value, json};
use unicode_normalization::UnicodeNormalization;

use crate::commands::common::{get_str, list, map_of, opt, s, truthy};
use crate::context::Context;
use crate::errors::{CliError, EXIT_CONFLICT, usage};
use crate::i18n::Translator;

pub const PERSONAL: &str = "personal";
/// Every space at once: only the commands of [`ALL_COMMANDS`] take it.
pub const ALL: &str = "all";

/// The commands that act inside one space.
pub const SPACE_COMMANDS: &[&str] = &[
    "ls",
    "tree",
    "stat",
    "mkdir",
    "mv",
    "rename",
    "rm",
    "open",
    "upload",
    "download",
    "cat",
    "find",
    "photos timeline",
    "albums ls",
    "albums create",
    "albums show",
    "albums add",
    "albums remove",
    "favorite",
    "trash ls",
    "trash restore",
    "trash purge",
    "trash empty",
    "backup add",
    "activity",
    "share",
    "import",
    "spaces transfer",
];
pub const ALL_COMMANDS: &[&str] = &["find", "activity"];

pub fn accepts_space(command: &str) -> bool {
    SPACE_COMMANDS.contains(&command)
}

/// Refuses `--space` where it would be silently ignored.
pub fn check_flag(ctx: &Context, path: &[&str]) -> Result<(), CliError> {
    let Some(asked) = ctx.flag_str("space") else {
        return Ok(());
    };
    let command = path.join(" ");
    let details = map_of(vec![("command", s(command.clone()))]);
    if !accepts_space(&command) {
        return Err(usage(
            &ctx.t.t_with("space.not_allowed", &[("command", command)]),
            details,
        ));
    }
    let asked = asked.trim();
    if asked.is_empty() {
        return Err(usage(&ctx.t.t("space.empty"), details));
    }
    if asked == ALL && !ALL_COMMANDS.contains(&command.as_str()) {
        return Err(usage(&ctx.t.t("space.all_not_allowed"), details));
    }
    Ok(())
}

pub fn id_of(space: &Value) -> String {
    get_str(space, "id").unwrap_or_default()
}

pub fn is_shared(space: &Value) -> bool {
    !matches!(space.get("id").and_then(Value::as_str), None | Some(PERSONAL | ALL))
}

/// Text somebody else chose (a person's or a space's name), without what could rewrite the terminal around it.
pub fn safe_text(text: &str) -> String {
    text.chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(*c, '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
        })
        .collect()
}

/// What people read: the space's name, or "Mi espacio".
pub fn space_name(t: &Translator, space: &Value) -> String {
    match get_str(space, "name").filter(|name| !name.is_empty()) {
        Some(name) => safe_text(&name),
        None if is_shared(space) => id_of(space),
        None => t.t("space.personal"),
    }
}

pub async fn list_spaces(ctx: &mut Context) -> Result<Vec<Value>, CliError> {
    let data = ctx.api().await?.get("/spaces", None).await?;
    Ok(list(&data, "items"))
}

/// `id → name` of every space, for listings that mix them.
pub async fn space_names(ctx: &mut Context) -> Result<HashMap<String, String>, CliError> {
    let t = ctx.t;
    Ok(list_spaces(ctx)
        .await?
        .iter()
        .map(|space| (id_of(space), space_name(&t, space)))
        .collect())
}

fn is_mounted(space: &Value) -> bool {
    matches!(
        space.get("state").and_then(Value::as_str),
        Some("active" | "bootstrapping")
    )
}

/// The space `text` names: `personal`, an id (`spc_…`, also `id:spc_…`) or a name. A name is compared exactly first and
/// without case after, and a space that ended only counts when no open one has that name.
pub fn pick_space(spaces: &[Value], text: &str) -> Result<Value, CliError> {
    let asked = text.trim();
    let by_id = asked.strip_prefix("id:").unwrap_or(asked);
    if let Some(found) = spaces.iter().find(|space| id_of(space) == by_id) {
        return Ok(found.clone());
    }
    if by_id == PERSONAL {
        return Ok(json!({"id": PERSONAL, "kind": PERSONAL, "name": null}));
    }
    let exact: String = asked.nfc().collect();
    let folded = exact.to_lowercase();
    let mut matches: Vec<&Value> = Vec::new();
    for (mounted, same_case) in [(true, true), (true, false), (false, true), (false, false)] {
        matches = spaces
            .iter()
            .filter(|space| is_shared(space) && is_mounted(space) == mounted)
            .filter(|space| {
                let name: String = get_str(space, "name").unwrap_or_default().trim().nfc().collect();
                if same_case {
                    name == exact
                } else {
                    name.to_lowercase() == folded
                }
            })
            .collect();
        if !matches.is_empty() {
            break;
        }
    }
    match matches.as_slice() {
        [] => Err(CliError::new(
            "space_not_found",
            "Space not found",
            map_of(vec![("space", s(asked))]),
            None,
        )),
        [only] => Ok((*only).clone()),
        several => {
            let candidates = several
                .iter()
                .map(|space| {
                    json!({
                        "id": id_of(space),
                        "kind": "space",
                        "path": space.get("name").cloned().unwrap_or(Value::Null),
                        "created_at": space.get("created_at").cloned().unwrap_or(Value::Null),
                    })
                })
                .collect();
            Err(CliError::new(
                "space_ambiguous",
                "Several spaces have this name; use the id",
                map_of(vec![("space", s(asked)), ("candidates", Value::Array(candidates))]),
                None,
            ))
        }
    }
}

pub async fn find_space(ctx: &mut Context, text: &str) -> Result<Value, CliError> {
    let spaces = list_spaces(ctx).await?;
    let error = match pick_space(&spaces, text) {
        Ok(space) => return Ok(space),
        Err(error) => error,
    };
    if error.code == "space_not_found" {
        // With the feature off the list still answers, with the personal space alone: say that instead.
        if let Err(off) = ctx.api().await?.get("/spaces/joins", None).await {
            if off.code == "spaces_disabled" {
                return Err(off);
            }
        }
    }
    Err(error)
}

/// The space of `--space`; `None` when the flag was not given, and then no request may name one.
pub async fn chosen_space(ctx: &mut Context) -> Result<Option<Value>, CliError> {
    let Some(asked) = ctx.flag_str("space") else {
        return Ok(None);
    };
    if let Some(space) = &ctx.space {
        return Ok(Some(space.clone()));
    }
    let asked = asked.trim();
    let space = if asked == PERSONAL || asked == ALL {
        json!({"id": asked, "kind": asked, "name": null})
    } else {
        find_space(ctx, asked).await?
    };
    ctx.space = Some(space.clone());
    Ok(Some(space))
}

pub async fn chosen_space_id(ctx: &mut Context) -> Result<Option<String>, CliError> {
    Ok(chosen_space(ctx).await?.map(|space| id_of(&space)))
}

/// The value of a `space` query parameter: null (left out) without the flag.
pub async fn space_param(ctx: &mut Context) -> Result<Value, CliError> {
    Ok(opt(chosen_space_id(ctx).await?))
}

/// `body` with `space_id`, only when `--space` was given.
pub async fn with_space_id(ctx: &mut Context, body: Value) -> Result<Value, CliError> {
    let mut body = body;
    if let (Some(id), Value::Object(map)) = (chosen_space_id(ctx).await?, &mut body) {
        map.insert("space_id".to_owned(), s(id));
    }
    Ok(body)
}

/// An item read by its id must be in the space of `--space`.
pub async fn require_in_space(ctx: &mut Context, item: &Value) -> Result<(), CliError> {
    let Some(asked) = chosen_space_id(ctx).await? else {
        return Ok(());
    };
    let actual = get_str(item, "space_id").unwrap_or_else(|| PERSONAL.to_owned());
    if asked == actual {
        return Ok(());
    }
    Err(space_mismatch(&asked, &actual))
}

pub fn space_mismatch(asked: &str, actual: &str) -> CliError {
    CliError::new(
        "space_mismatch",
        "The item is in another space",
        map_of(vec![("space_id", s(asked)), ("item_space_id", s(actual))]),
        None,
    )
}

/// "Se guardará en Familia": said before anything is added to a shared space.
pub async fn note_destination(ctx: &mut Context) -> Result<(), CliError> {
    if let Some(space) = chosen_space(ctx).await?.filter(is_shared) {
        let text = ctx
            .t
            .t_with("space.saving_in", &[("space", space_name(&ctx.t, &space))]);
        ctx.out.note(&text);
    }
    Ok(())
}

/// Whether a question can be asked now.
pub fn can_ask(ctx: &Context) -> bool {
    ctx.out.interactive() && !ctx.out.json_mode
}

/// `confirmation_required` that says what has to be confirmed.
pub fn needs_confirmation(command: &str, message: &str, details: Map<String, Value>) -> CliError {
    let mut error = crate::errors::confirmation_required(command);
    error.message = message.to_owned();
    error.details.extend(details);
    error
}

pub fn cancelled(command: &str) -> CliError {
    CliError::new("cancelled", "Cancelled", map_of(vec![("command", s(command))]), Some(1))
}

/// Emojis as they can be compared: without the spaces and variation selectors a terminal or a chat may add.
fn plain_emojis(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_whitespace() && *c != '\u{FE0F}' && *c != ',')
        .collect()
}

/// `--emojis`: the caller says which ones were on both screens, so another key can never pass as the compared one.
pub fn check_compared(compared: &str, shown: &[String]) -> Result<(), CliError> {
    if !shown.is_empty() && plain_emojis(compared) == plain_emojis(&shown.concat()) {
        return Ok(());
    }
    Err(CliError::new(
        "space_request_changed",
        "The emojis are not the ones of this person now",
        map_of(vec![("safety_emojis", json!(shown))]),
        Some(EXIT_CONFLICT),
    ))
}

pub fn emoji_list(value: Option<&Value>) -> Vec<String> {
    value
        .filter(|value| truthy(value))
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).map(ToOwned::to_owned).collect())
        .unwrap_or_default()
}

/// Two rows of five, like every other client.
pub fn emoji_rows(emojis: &[String]) -> Vec<String> {
    emojis.chunks(5).map(|row| format!("    {}", row.join("   "))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::all_commands;
    use crate::commands::test_support::FakeApi;

    fn space(id: &str, name: &str, state: &str) -> Value {
        json!({"id": id, "kind": "shared", "name": name, "state": state, "created_at": "2026-12-01T00:00:00Z"})
    }

    #[test]
    fn every_space_command_exists() {
        for name in SPACE_COMMANDS.iter().chain(ALL_COMMANDS) {
            assert!(all_commands().iter().any(|c| c.name() == *name && c.runnable), "{name}");
        }
    }

    #[test]
    fn spaces_are_found_by_id_and_name() {
        let spaces = [
            json!({"id": "personal", "kind": "personal", "name": null, "state": "active"}),
            space("spc_1", "Familia", "active"),
            space("spc_2", "Familia", "left"),
            space("spc_3", "Viaje", "closed"),
        ];
        for text in ["spc_1", "id:spc_1", "Familia", " familia "] {
            assert_eq!(id_of(&pick_space(&spaces, text).unwrap()), "spc_1", "{text}");
        }
        assert_eq!(id_of(&pick_space(&spaces, "personal").unwrap()), "personal");
        assert_eq!(id_of(&pick_space(&spaces, "spc_2").unwrap()), "spc_2");
        assert_eq!(id_of(&pick_space(&spaces, "Viaje").unwrap()), "spc_3");
        let missing = pick_space(&spaces, "Nadie").unwrap_err();
        assert_eq!((missing.code.as_str(), missing.exit_code), ("space_not_found", 3));
    }

    #[test]
    fn an_ambiguous_name_lists_the_ids() {
        let spaces = [space("spc_1", "Casa", "active"), space("spc_2", "Casa", "active")];
        let error = pick_space(&spaces, "Casa").unwrap_err();
        assert_eq!((error.code.as_str(), error.exit_code), ("space_ambiguous", 4));
        assert_eq!(error.details["candidates"][1]["id"], "spc_2");
    }

    #[test]
    fn compared_emojis_must_be_the_shown_ones() {
        let shown: Vec<String> = ["🐙", "❤\u{FE0F}", "🚀"].iter().map(|e| e.to_string()).collect();
        assert!(check_compared("🐙 ❤ 🚀", &shown).is_ok());
        assert_eq!(
            check_compared("🐙 🚀 ❤", &shown).unwrap_err().code,
            "space_request_changed"
        );
        assert!(check_compared("", &[]).is_err());
    }

    #[test]
    fn names_cannot_move_the_cursor() {
        assert_eq!(safe_text("Ana\u{1b}[2K\n\u{202e}x"), "Ana[2Kx");
    }

    #[tokio::test]
    async fn commands_outside_a_space_refuse_the_flag_before_any_request() {
        let api = FakeApi::start().await;
        for argv in [
            &["devices", "--space", "Familia", "--json"][..],
            &["--space", "personal", "settings", "--json"],
            &["ls", "--space", "all", "--json"],
            &["ls", "--space", "", "--json"],
            &["import", "takeout", "/a.zip", "--space", "Familia", "--json"],
        ] {
            let result = api.cli(argv, "").await;
            assert_eq!(result.code, 2, "{argv:?}: {}", result.stderr);
            assert_eq!(result.error()["code"], "usage_error", "{argv:?}");
        }
        assert!(api.requests().is_empty());
    }
}
