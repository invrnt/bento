//! Shared spaces: the list, the people, invitations, joining and leaving (`docs/api/shared-spaces-contract.md` § 11).
//! Copy and move between spaces are in `space_transfers`; `--space` for the rest of the CLI, in `space_scope`.
//!
//! An invitation link is a secret: it goes to the terminal of whoever asked for it and never into an error.

use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::catalog::{Arg, ArgOptions, Command, arg};
use crate::commands::account::show_qr;
use crate::commands::common::{cell, date_text, get_str, get_truthy, list, map_of, merged, obj, s, size_text};
use crate::commands::space_scope::{
    can_ask, cancelled, check_compared, emoji_list, emoji_rows, find_space, id_of, is_shared, list_spaces,
    needs_confirmation, safe_text, space_name,
};
use crate::context::Context;
use crate::errors::{CliError, EXIT_CONFLICT, usage};
use crate::i18n::{Translator, display_str};
use crate::output::Output;

pub const COLORS: [&str; 4] = ["indigo", "shu", "green", "amber"];
/// Seconds between looks at a join (0 in tests).
const JOIN_POLL_SECONDS: f64 = if cfg!(test) { 0.0 } else { 2.0 };
/// Seconds between attempts while a new space is still being published.
const PUBLISH_POLL_SECONDS: f64 = if cfg!(test) { 0.0 } else { 1.0 };
/// Creating a space talks to Telegram several times; a short `--timeout` must not cut it in half.
const CREATE_TIMEOUT: f64 = 60.0;
/// A creation without a clear answer is asked for again with the same `creation_id`, which never makes two spaces.
const CREATE_ATTEMPTS: usize = 3;
const CREATE_RETRY_SECONDS: f64 = if cfg!(test) { 0.0 } else { 2.0 };
/// Refusals that leave nothing under way with the `creation_id` that was sent (or whose space is gone already).
const NOTHING_CREATED: [&str; 4] = [
    "validation_failed",
    "request_validation_failed",
    "space_limit_reached",
    "space_not_found",
];
/// Refusals that come before the engine looks for the creation: an earlier request with that id may be under way.
const NOT_LOOKED_AT: [&str; 6] = [
    "vault_not_ready",
    "spaces_disabled",
    "endpoint_not_available",
    "api_token_required",
    "desktop_auth_required",
    "desktop_origin_rejected",
];
/// How many times a request that changed while it was on screen is shown again.
const APPROVE_ROUNDS: usize = 5;

// Arguments and lookups ------------------------------------------------------------------------

/// The shared space a command is about.
async fn shared_space(ctx: &mut Context) -> Result<Value, CliError> {
    let text = ctx.flag_str("space_ref").unwrap_or_default();
    let space = find_space(ctx, &text).await?;
    if !is_shared(&space) {
        return Err(usage(&ctx.t.t("spaces.only_shared"), Map::new()));
    }
    Ok(space)
}

fn id_flag(ctx: &Context, name: &str) -> String {
    let value = ctx.flag_str(name).unwrap_or_default();
    value.strip_prefix("id:").unwrap_or(&value).to_owned()
}

/// "Ana (@ana)", or the Telegram id when the name has not arrived.
fn person(item: &Value) -> String {
    let name = match get_truthy(item, "name") {
        Some(name) => safe_text(&display_str(name)),
        None => format!("id {}", cell(item.get("user_id"))),
    };
    match get_truthy(item, "username") {
        Some(username) => format!("{name} (@{})", safe_text(&display_str(username))),
        None => name,
    }
}

/// People are named by Telegram id or `@username`; a display name is not unique, and anyone can choose it.
fn is_person(item: &Value, text: &str) -> bool {
    if let Some(username) = text.strip_prefix('@') {
        return get_str(item, "username").is_some_and(|found| found.eq_ignore_ascii_case(username));
    }
    get_str(item, "user_id").is_some_and(|id| id == text)
}

fn user_flag(ctx: &Context) -> Result<String, CliError> {
    let text = ctx.flag_str("user").unwrap_or_default().trim().to_owned();
    let valid = match text.strip_prefix('@') {
        Some(username) => !username.is_empty(),
        None => text.parse::<i64>().is_ok(),
    };
    if valid {
        Ok(text)
    } else {
        Err(usage(&ctx.t.t("spaces.user_format"), map_of(vec![("user", s(text))])))
    }
}

async fn find_member(ctx: &mut Context, space_id: &str, user: &str) -> Result<Value, CliError> {
    let data = ctx
        .api()
        .await?
        .get(&format!("/spaces/{space_id}/members"), None)
        .await?;
    list(&data, "items")
        .into_iter()
        .find(|member| is_person(member, user))
        .ok_or_else(|| {
            CliError::new(
                "space_member_not_found",
                "This person is not in the space",
                map_of(vec![("user", s(user))]),
                None,
            )
        })
}

// Rendering ------------------------------------------------------------------------------------

fn state_text(t: &Translator, space: &Value) -> String {
    for flag in ["leaving", "deleting", "repairing"] {
        if get_truthy(space, flag).is_some() {
            return t.t(&format!("spaces.state.{flag}"));
        }
    }
    if let Some(progress) = get_truthy(space, "bootstrap") {
        return t.t_with(
            "spaces.state.downloading",
            &[
                ("done", cell(progress.get("done"))),
                ("total", cell(progress.get("total"))),
            ],
        );
    }
    t.t(&format!("spaces.state.{}", cell(space.get("state"))))
}

fn role_text(t: &Translator, item: &Value) -> String {
    match item.get("role").and_then(Value::as_str) {
        Some(role @ ("owner" | "member")) => t.t(&format!("spaces.role.{role}")),
        _ => "-".to_owned(),
    }
}

fn error_text(t: &Translator, error: &Value) -> String {
    let details = error.get("details").cloned().map(obj).unwrap_or_default();
    t.error_message(&cell(error.get("code")), &cell(error.get("message")), &details)
}

fn render_spaces(out: &mut Output, data: &Value) {
    let t = out.t;
    let spaces = list(data, "items");
    let rows: Vec<Vec<String>> = spaces
        .iter()
        .map(|space| {
            let usage = space.get("usage").cloned().unwrap_or(Value::Null);
            vec![
                space_name(&t, space),
                role_text(&t, space),
                state_text(&t, space),
                cell(space.get("members_count")),
                cell(usage.get("files")),
                size_text(out, usage.get("bytes")),
                id_of(space),
            ]
        })
        .collect();
    let headers: Vec<String> = ["name", "role", "state", "people", "files", "size", "id"]
        .iter()
        .map(|name| t.t(&format!("col.{name}")))
        .collect();
    out.table(&headers, &rows, None);
    for space in &spaces {
        let name = space_name(&t, space);
        if get_truthy(space, "pending_requests").is_some() {
            out.note(&t.t_with(
                "spaces.pending_requests",
                &[
                    ("space", name.clone()),
                    ("count", cell(space.get("pending_requests"))),
                    ("id", id_of(space)),
                ],
            ));
        }
        if let Some(error) = get_truthy(space, "error") {
            out.note(&format!("{name}: {}", error_text(&t, error)));
        }
    }
}

fn render_space(out: &mut Output, space: &Value) {
    let t = out.t;
    let usage = space.get("usage").cloned().unwrap_or(Value::Null);
    let mut pairs = vec![
        (t.t("col.name"), Some(space_name(&t, space))),
        (t.t("col.id"), Some(id_of(space))),
        (t.t("col.state"), Some(state_text(&t, space))),
    ];
    if is_shared(space) {
        let color = cell(space.get("color"));
        pairs.push((t.t("col.role"), Some(role_text(&t, space))));
        pairs.push((t.t("spaces.owner"), get_truthy(space, "owner").map(person)));
        pairs.push((t.t("col.people"), Some(cell(space.get("members_count")))));
        pairs.push((t.t("spaces.color"), Some(color)));
        pairs.push((t.t("spaces.joined"), Some(date_text(space.get("joined_at")))));
        if get_truthy(space, "ended_at").is_some() {
            pairs.push((t.t("spaces.ended"), Some(date_text(space.get("ended_at")))));
        }
        if get_truthy(space, "pending_requests").is_some() {
            pairs.push((t.t("spaces.requests"), Some(cell(space.get("pending_requests")))));
        }
    }
    pairs.push((t.t("col.files"), Some(cell(usage.get("files")))));
    pairs.push((t.t("col.size"), Some(size_text(out, usage.get("bytes")))));
    if let Some(error) = get_truthy(space, "error") {
        pairs.push((t.t("col.error"), Some(error_text(&t, error))));
    }
    out.fields(&pairs);
}

fn render_members(out: &mut Output, data: &Value) {
    let t = out.t;
    let rows: Vec<Vec<String>> = list(data, "items")
        .iter()
        .map(|member| {
            let me = if get_truthy(member, "me").is_some() {
                format!(" ({})", t.t("spaces.me"))
            } else {
                String::new()
            };
            let mark = if get_truthy(member, "removed_at").is_some() {
                t.t("spaces.member.removed")
            } else if get_truthy(member, "left_at").is_some() {
                t.t("spaces.member.left")
            } else if get_truthy(member, "key_changed").is_some() {
                t.t("spaces.member.key_changed")
            } else if get_truthy(member, "verified").is_some() {
                t.t("spaces.member.verified")
            } else {
                String::new()
            };
            vec![
                format!("{}{me}", person(member)),
                role_text(&t, member),
                date_text(member.get("added_at")),
                mark,
                cell(member.get("user_id")),
            ]
        })
        .collect();
    let headers: Vec<String> = ["name", "role", "since", "notes", "user"]
        .iter()
        .map(|name| t.t(&format!("col.{name}")))
        .collect();
    out.table(&headers, &rows, None);
}

/// The exact key a request comes with, from `readmissions` or `introduced`; and whether it is a readmission.
fn key_of(invite: &Value, user_id: &Value) -> (Option<Value>, bool) {
    for (section, readmission) in [("readmissions", true), ("introduced", false)] {
        let found = list(invite, section)
            .into_iter()
            .find(|entry| entry.get("user_id") == Some(user_id));
        if found.is_some() {
            return (found, readmission);
        }
    }
    (None, false)
}

/// Whoever the engine names by id alone, with the name their request came with.
fn person_of(invite: &Value, user_id: &Value) -> String {
    let known = list(invite, "requests")
        .into_iter()
        .chain(get_truthy(invite, "approved").cloned())
        .find(|item| item.get("user_id") == Some(user_id));
    person(&known.unwrap_or_else(|| json!({"user_id": user_id})))
}

/// How an invitation ended, from `outcome` alone: only `granted` is somebody getting in, and it says who.
fn outcome_text(t: &Translator, invite: &Value) -> Option<String> {
    let outcome = get_truthy(invite, "outcome")?;
    let result = get_str(outcome, "result")?;
    let readmission = get_truthy(outcome, "readmission").is_some();
    if result == "granted" {
        let Some(user_id) = get_truthy(outcome, "user_id") else {
            return Some(t.t("spaces.outcome.used"));
        };
        let key = if readmission {
            "spaces.outcome.regained"
        } else {
            "spaces.outcome.granted"
        };
        return Some(t.t_with(key, &[("person", person_of(invite, user_id))]));
    }
    let guest = get_truthy(invite, "approved").map(person);
    let key = match (result.as_str(), guest.is_some(), readmission) {
        ("cancelled" | "expired", true, true) => format!("{result}_member"),
        ("cancelled" | "expired", true, false) => format!("{result}_guest"),
        ("keys_in_use" | "member_gone", true, _) | ("cancelled" | "expired" | "keys_changed" | "ended", ..) => {
            result.clone()
        }
        // What a newer engine may say.
        _ => return Some(safe_text(&result)),
    };
    let params = [("person", guest.unwrap_or_default())];
    Some(t.t_with(&format!("spaces.outcome.{key}"), &params))
}

fn render_invite(out: &mut Output, invite: &Value) {
    let t = out.t;
    let state = cell(invite.get("state"));
    let mut pairs = vec![
        (t.t("col.id"), Some(cell(invite.get("id")))),
        (t.t("col.state"), Some(t.t(&format!("spaces.invite.state.{state}")))),
        (t.t("spaces.expires"), Some(date_text(invite.get("expires_at")))),
    ];
    if let Some(link) = invite_link(invite) {
        pairs.push((t.t("spaces.link"), Some(link)));
    }
    if let Some(approved) = get_truthy(invite, "approved") {
        pairs.push((t.t("spaces.approved"), Some(person(approved))));
    }
    if let Some(outcome) = outcome_text(&t, invite) {
        pairs.push((t.t("spaces.outcome"), Some(outcome)));
    }
    out.fields(&pairs);
    if get_truthy(invite, "outcome").is_some() {
        // Requests nobody answered stay written down, but there is nothing left to answer.
        return;
    }
    for request in list(invite, "requests") {
        if request.get("state").and_then(Value::as_str) != Some("pending") {
            continue;
        }
        let user_id = request.get("user_id").cloned().unwrap_or(Value::Null);
        let (_, readmission) = key_of(invite, &user_id);
        let key = if readmission {
            "spaces.request.back"
        } else {
            "spaces.request.line"
        };
        let text = t.t_with(
            key,
            &[
                ("person", person(&request)),
                ("contact", contact_text(&t, &request)),
                ("user", display_str(&user_id)),
            ],
        );
        out.line(&text);
    }
}

fn contact_text(t: &Translator, request: &Value) -> String {
    t.t(match request.get("is_contact").and_then(Value::as_bool) {
        Some(true) => "spaces.contact.yes",
        Some(false) => "spaces.contact.no",
        None => "spaces.contact.unknown",
    })
}

fn invite_link(invite: &Value) -> Option<String> {
    get_truthy(invite, "web_link")
        .or_else(|| get_truthy(invite, "link"))
        .map(display_str)
}

fn render_invites(out: &mut Output, data: &Value, finished: bool) {
    let invites = list(data, "items");
    if invites.is_empty() {
        let text = out.t.t(if finished {
            "spaces.invites.none"
        } else {
            "spaces.invites.empty"
        });
        out.line(&text);
    }
    for (index, invite) in invites.iter().enumerate() {
        if index > 0 {
            out.line("");
        }
        render_invite(out, invite);
    }
}

fn join_space_name(join: &Value) -> String {
    let name = join.get("space").and_then(|space| get_str(space, "name"));
    safe_text(&name.unwrap_or_else(|| "?".to_owned()))
}

fn join_owner_name(join: &Value) -> String {
    let name = join.get("owner").and_then(|owner| get_str(owner, "name"));
    safe_text(&name.unwrap_or_else(|| "?".to_owned()))
}

/// Already in the space: the organizer compares the emojis before giving the access back.
fn is_readmission(join: &Value) -> bool {
    join.get("readmission").and_then(Value::as_bool) == Some(true)
}

fn join_state_text(t: &Translator, join: &Value) -> String {
    if join.get("state").and_then(Value::as_str) == Some("joining") && is_readmission(join) {
        return t.t("spaces.join.state.readmission");
    }
    t.t(&format!("spaces.join.state.{}", cell(join.get("state"))))
}

fn render_join(out: &mut Output, join: &Value) {
    let t = out.t;
    let mut pairs = vec![
        (t.t("col.space"), Some(join_space_name(join))),
        (t.t("spaces.owner"), Some(join_owner_name(join))),
        (t.t("col.state"), Some(join_state_text(&t, join))),
        (t.t("col.id"), Some(cell(join.get("id")))),
    ];
    if let Some(error) = get_truthy(join, "error") {
        pairs.push((t.t("col.error"), Some(error_text(&t, error))));
    }
    out.fields(&pairs);
}

fn render_joins(out: &mut Output, data: &Value) {
    let t = out.t;
    let rows: Vec<Vec<String>> = list(data, "items")
        .iter()
        .map(|join| {
            vec![
                join_space_name(join),
                join_owner_name(join),
                join_state_text(&t, join),
                date_text(join.get("expires_at")),
                get_truthy(join, "error")
                    .map(|error| error_text(&t, error))
                    .unwrap_or_default(),
                cell(join.get("id")),
            ]
        })
        .collect();
    let headers: Vec<String> = ["space", "organizer", "state", "expires", "notes", "id"]
        .iter()
        .map(|name| t.t(&format!("col.{name}")))
        .collect();
    let empty = t.t("spaces.joins.empty");
    out.table(&headers, &rows, Some(&empty));
}

// The space ------------------------------------------------------------------------------------

pub async fn ls(ctx: &mut Context) -> Result<i32, CliError> {
    let data = ctx.api().await?.get("/spaces", None).await?;
    ctx.out.result(&data, render_spaces);
    Ok(0)
}

/// The first color none of this person's spaces uses.
fn free_color(spaces: &[Value]) -> &'static str {
    COLORS
        .into_iter()
        .find(|color| {
            !spaces
                .iter()
                .any(|space| space.get("color").and_then(Value::as_str) == Some(*color))
        })
        .unwrap_or(COLORS[0])
}

/// No answer, or one that does not say what happened: worth asking again at once.
fn answer_unknown(error: &CliError) -> bool {
    error.code == "bento_unreachable" || error.status.is_some_and(|status| status >= 500)
}

pub async fn create(ctx: &mut Context) -> Result<i32, CliError> {
    let name = ctx.flag_str("name").unwrap_or_default().trim().to_owned();
    if name.is_empty() {
        return Err(usage(&ctx.t.t("spaces.name_required"), Map::new()));
    }
    let color = match ctx.flag_str("color") {
        Some(color) => color,
        None => free_color(&list_spaces(ctx).await?).to_owned(),
    };
    let given = ctx.flag_str("creation_id");
    // Whether an earlier request with this id may have left the creation under way.
    let mut asked_before = given.is_some();
    let creation_id = given.unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());
    let timeout = ctx.timeout().max(CREATE_TIMEOUT);
    let body = json!({"name": name, "color": color, "creation_id": creation_id});
    let api = ctx.api().await?;
    let mut attempt = 1;
    let mut told = false;
    let space = loop {
        match api
            .request("POST", "/spaces", None, Some(body.clone()), Some(timeout))
            .await
        {
            Ok(space) => break space,
            Err(mut error) => {
                let refused = NOTHING_CREATED.contains(&error.code.as_str())
                    || (!asked_before && NOT_LOOKED_AT.contains(&error.code.as_str()));
                if refused {
                    return Err(error);
                }
                asked_before = true;
                if !told {
                    // Now, not after the last attempt: whoever stops waiting needs it to go on with this creation.
                    told = true;
                    ctx.out.event("space_creation", json!({"creation_id": creation_id}));
                    if !ctx.out.json_mode {
                        let text = ctx.t.t_with("spaces.create_unknown", &[("id", creation_id.clone())]);
                        ctx.out.write_stderr(&format!("{text}\n"));
                    }
                }
                // A wait that Telegram asks for (429) is for the person to decide.
                if attempt == CREATE_ATTEMPTS || !answer_unknown(&error) {
                    error.details.insert("creation_id".to_owned(), s(creation_id));
                    return Err(error);
                }
                attempt += 1;
                tokio::time::sleep(Duration::from_secs_f64(CREATE_RETRY_SECONDS)).await;
            }
        }
    };
    ctx.out.result(&space, |out, space| {
        let params = [("space", space_name(&out.t, space)), ("id", id_of(space))];
        let text = out.t.t_with("spaces.created", &params);
        out.line(&text);
        let hint = out.t.t_with("spaces.created_hint", &params);
        out.note(&hint);
    });
    Ok(0)
}

pub async fn show(ctx: &mut Context) -> Result<i32, CliError> {
    let text = ctx.flag_str("space_ref").unwrap_or_default();
    let space = find_space(ctx, &text).await?;
    ctx.out.result(&space, render_space);
    Ok(0)
}

pub async fn rename(ctx: &mut Context) -> Result<i32, CliError> {
    let name = ctx.flag_str("name").unwrap_or_default().trim().to_owned();
    if name.is_empty() {
        return Err(usage(&ctx.t.t("spaces.name_required"), Map::new()));
    }
    let id = id_of(&shared_space(ctx).await?);
    let space = ctx
        .api()
        .await?
        .patch(&format!("/spaces/{id}"), Some(json!({"name": name})))
        .await?;
    ctx.out.result(&space, |out, space| {
        let text = out.t.t_with("spaces.renamed", &[("space", space_name(&out.t, space))]);
        out.line(&text);
    });
    Ok(0)
}

pub async fn delete(ctx: &mut Context) -> Result<i32, CliError> {
    let space = shared_space(ctx).await?;
    let (id, name) = (id_of(&space), space_name(&ctx.t, &space));
    // `--confirm NAME` is the confirmation: the engine compares it with the name.
    let confirm = ctx.flag_str("confirm").unwrap_or_default();
    let data = ctx
        .api()
        .await?
        .delete(&format!("/spaces/{id}"), Some(json!({"confirm_name": confirm})))
        .await?;
    ended(ctx, data, &id, "spaces.deleted", &name)
}

/// Prints an answer that only says it was done, with the id of the space.
fn ended(ctx: &mut Context, data: Value, id: &str, key: &str, name: &str) -> Result<i32, CliError> {
    let document = Value::Object(merged(obj(data), map_of(vec![("space_id", s(id))])));
    let text = ctx.t.t_with(key, &[("space", name.to_owned())]);
    ctx.out.result(&document, |out, _| out.line(&text));
    Ok(0)
}

pub async fn leave(ctx: &mut Context) -> Result<i32, CliError> {
    let space = shared_space(ctx).await?;
    let (id, name) = (id_of(&space), space_name(&ctx.t, &space));
    let question = ctx.t.t_with("spaces.leave_question", &[("space", name.clone())]);
    ctx.require_confirmation("spaces leave", &question)?;
    let path = format!("/spaces/{id}/leave");
    let discard = ctx.flag_bool("discard_pending");
    let api = ctx.api().await?;
    let data = match api.post(&path, Some(json!({"discard_pending": discard}))).await {
        // `--yes` confirms leaving, not losing what this device has not sent: that is asked, or said with the flag.
        Err(error) if error.code == "space_uploads_pending" && can_ask(ctx) => {
            let question = ctx.t.t_with(
                "spaces.discard_question",
                &[
                    ("space", name.clone()),
                    ("uploads", cell(error.details.get("uploads"))),
                    ("changes", cell(error.details.get("changes"))),
                ],
            );
            if !ctx.out.confirm(&question, false)? {
                return Err(error);
            }
            api.post(&path, Some(json!({"discard_pending": true}))).await?
        }
        other => other?,
    };
    ended(ctx, data, &id, "spaces.left", &name)
}

pub async fn dismiss(ctx: &mut Context) -> Result<i32, CliError> {
    let space = shared_space(ctx).await?;
    let (id, name) = (id_of(&space), space_name(&ctx.t, &space));
    let data = ctx.api().await?.post(&format!("/spaces/{id}/dismiss"), None).await?;
    ended(ctx, data, &id, "spaces.dismissed", &name)
}

/// What a repair costs while a key is missing, for the organizer: `Some(null)` when the engine does not say.
fn repair_forecast(space: &Value) -> Option<Value> {
    let error = get_truthy(space, "error")?;
    let missing = get_str(error, "code").as_deref() == Some("space_keys_missing");
    let owner = get_str(space, "role").as_deref() == Some("owner");
    (missing && owner).then(|| {
        error
            .get("details")
            .and_then(|details| details.get("repair"))
            .cloned()
            .unwrap_or(Value::Null)
    })
}

fn repair_question(t: &Translator, space: &Value, forecast: &Value) -> String {
    let name = ("space", space_name(t, space));
    let who = match forecast.get("removes") {
        Some(Value::Null) => t.t_with("spaces.repair.nobody", &[name]),
        Some(removes) => t.t_with("spaces.repair.removes", &[name, ("person", person(removes))]),
        None => t.t_with("spaces.repair.someone", &[name]),
    };
    // Without a forecast the worst case is what has to be said.
    let content = match forecast.get("may_lose_content").and_then(Value::as_bool) {
        Some(false) => String::new(),
        _ => format!(" {}", t.t("spaces.repair.content")),
    };
    format!("{who}{content} {}", t.t("spaces.repair.question"))
}

pub async fn repair(ctx: &mut Context) -> Result<i32, CliError> {
    const COMMAND: &str = "spaces repair";
    let space = shared_space(ctx).await?;
    let id = id_of(&space);
    if let Some(forecast) = repair_forecast(&space).filter(|_| !ctx.yes()) {
        if !can_ask(ctx) {
            return Err(needs_confirmation(
                COMMAND,
                "A key of the space is missing: repairing may remove a person for good and lose content; \
                 see details.repair and pass --yes",
                map_of(vec![("space_id", s(id)), ("repair", forecast)]),
            ));
        }
        let question = repair_question(&ctx.t, &space, &forecast);
        if !ctx.out.confirm(&question, false)? {
            return Err(cancelled(COMMAND));
        }
    }
    let space = ctx.api().await?.post(&format!("/spaces/{id}/repair"), None).await?;
    ctx.out.result(&space, |out, space| {
        let key = if get_truthy(space, "repairing").is_some() {
            "spaces.repairing"
        } else {
            "spaces.repaired"
        };
        let text = out.t.t_with(key, &[("space", space_name(&out.t, space))]);
        out.line(&text);
    });
    Ok(0)
}

// People ---------------------------------------------------------------------------------------

pub async fn members(ctx: &mut Context) -> Result<i32, CliError> {
    let id = id_of(&shared_space(ctx).await?);
    let params = ctx.flag_bool("former").then(|| json!({"include_former": true}));
    let data = ctx.api().await?.get(&format!("/spaces/{id}/members"), params).await?;
    ctx.out.result(&data, render_members);
    Ok(0)
}

pub async fn remove(ctx: &mut Context) -> Result<i32, CliError> {
    let user = user_flag(ctx)?;
    let space = shared_space(ctx).await?;
    let (id, name) = (id_of(&space), space_name(&ctx.t, &space));
    let member = find_member(ctx, &id, &user).await?;
    let question = ctx.t.t_with(
        "spaces.remove_question",
        &[("person", person(&member)), ("space", name.clone())],
    );
    ctx.require_confirmation("spaces remove", &question)?;
    let user_id = member.get("user_id").cloned().unwrap_or(Value::Null);
    let api = ctx.api().await?;
    let data = api
        .delete(&format!("/spaces/{id}/members/{}", display_str(&user_id)), None)
        .await?;
    // The answer only says that it was written down: it is done when the space no longer lists the person.
    let pending = match api.get(&format!("/spaces/{id}"), None).await {
        Ok(space) => list(&space, "pending_removals").contains(&user_id),
        Err(_) => true,
    };
    let document = Value::Object(merged(obj(data), map_of(vec![("pending", Value::Bool(pending))])));
    let key = if pending {
        "spaces.remove_pending"
    } else {
        "spaces.removed"
    };
    let text = ctx.t.t_with(key, &[("person", person(&member)), ("space", name)]);
    ctx.out.result(&document, |out, _| out.line(&text));
    Ok(0)
}

pub async fn verify(ctx: &mut Context) -> Result<i32, CliError> {
    let user = user_flag(ctx)?;
    let id = id_of(&shared_space(ctx).await?);
    let member = find_member(ctx, &id, &user).await?;
    let user_id = member.get("user_id").cloned().unwrap_or(Value::Null);
    let path = format!("/spaces/{id}/members/{}/verify", display_str(&user_id));
    let name = person(&member);
    if ctx.flag_bool("clear") {
        let data = ctx.api().await?.post(&path, Some(json!({"verified": false}))).await?;
        let text = ctx.t.t_with("spaces.verify.cleared", &[("person", name)]);
        ctx.out.result(&data, |out, _| out.line(&text));
        return Ok(0);
    }
    if get_truthy(&member, "me").is_some() {
        return Err(usage(&ctx.t.t("spaces.verify.me"), Map::new()));
    }
    let emojis = emoji_list(member.get("safety_emojis"));
    if emojis.is_empty() {
        return Err(CliError::new(
            "space_emojis_unavailable",
            "There are no emojis to compare with this person yet",
            map_of(vec![("user_id", user_id)]),
            Some(EXIT_CONFLICT),
        ));
    }
    if let Some(compared) = ctx.flag_str("emojis") {
        check_compared(&compared, &emojis)?;
    } else {
        let how = ctx.t.t_with("spaces.verify.how", &[("person", name.clone())]);
        ctx.out.note(&how);
        if !can_ask(ctx) {
            // The human renderer is not reached: whoever reads the error compares, and repeats with `--emojis`.
            return Err(needs_confirmation(
                "spaces verify",
                "The person has to compare these emojis with the ones on the other screen; then pass them with --emojis",
                map_of(vec![("user_id", user_id), ("safety_emojis", json!(emojis))]),
            ));
        }
        let question = ctx.t.t("spaces.emojis_question");
        let text = format!("{}\n\n{question}", emoji_rows(&emojis).join("\n"));
        if !ctx.out.confirm(&text, false)? {
            return Err(CliError::new(
                "space_emojis_mismatch",
                "The emojis are not the same: do not trust this person's device",
                map_of(vec![("user_id", user_id)]),
                Some(EXIT_CONFLICT),
            ));
        }
    }
    let data = ctx
        .api()
        .await?
        .post(&path, Some(json!({"verified": true, "safety_emojis": emojis})))
        .await?;
    let text = ctx.t.t_with("spaces.verify.done", &[("person", name)]);
    ctx.out.result(&data, |out, _| out.line(&text));
    Ok(0)
}

// Invitations ----------------------------------------------------------------------------------

pub async fn invite(ctx: &mut Context) -> Result<i32, CliError> {
    let space = shared_space(ctx).await?;
    let (id, name) = (id_of(&space), space_name(&ctx.t, &space));
    let path = format!("/spaces/{id}/invites");
    let deadline = Instant::now() + Duration::from_secs_f64(ctx.timeout().max(0.0));
    let api = ctx.api().await?;
    let mut told = false;
    let invite = loop {
        match api.post(&path, None).await {
            // A space that was just created is still being published.
            Err(error) if error.code == "space_sync_pending" && Instant::now() < deadline => {
                if !told {
                    let text = ctx.t.t("spaces.publishing");
                    ctx.out.note(&text);
                    told = true;
                }
                tokio::time::sleep(Duration::from_secs_f64(PUBLISH_POLL_SECONDS)).await;
            }
            other => break other?,
        }
    };
    let mut event = Map::new();
    for key in ["id", "space_id", "link", "web_link", "expires_at"] {
        event.insert(key.to_owned(), invite.get(key).cloned().unwrap_or(Value::Null));
    }
    // Printed on purpose: the person who asked for it sends it to somebody.
    ctx.out.event("space_invite", Value::Object(event));
    let t = ctx.t;
    if !ctx.out.json_mode {
        ctx.out
            .line(&t.t_with("spaces.invite.title", &[("space", name.clone())]));
        ctx.out.line("");
        ctx.out
            .line(&format!("    {}", invite_link(&invite).unwrap_or_default()));
    }
    show_qr(ctx, invite.get("qr"), &t.t("spaces.invite.qr"), None);
    ctx.out.result(&invite, |out, invite| {
        out.line("");
        out.line(&t.t_with(
            "spaces.invite.expires",
            &[("time", date_text(invite.get("expires_at")))],
        ));
        out.note(&t.t_with("spaces.invite.next", &[("id", id_of_space(invite))]));
    });
    Ok(0)
}

fn id_of_space(invite: &Value) -> String {
    cell(invite.get("space_id"))
}

pub async fn invites(ctx: &mut Context) -> Result<i32, CliError> {
    let id = id_of(&shared_space(ctx).await?);
    let finished = ctx.flag_bool("finished");
    let params = finished.then(|| json!({"include_finished": true}));
    let data = ctx.api().await?.get(&format!("/spaces/{id}/invites"), params).await?;
    ctx.out.result(&data, |out, data| render_invites(out, data, finished));
    Ok(0)
}

/// A join request as it was shown: approving is bound to exactly this.
struct Shown {
    request: Value,
    /// `{user_id, sign_pub, safety_emojis}` when the other device introduced itself.
    key: Option<Value>,
    readmission: bool,
}

impl Shown {
    fn emojis(&self) -> Vec<String> {
        emoji_list(self.key.as_ref().and_then(|key| key.get("safety_emojis")))
    }

    fn sign_pub(&self) -> Value {
        self.key
            .as_ref()
            .and_then(|key| key.get("sign_pub"))
            .cloned()
            .unwrap_or(Value::Null)
    }
}

async fn read_request(ctx: &mut Context, space_id: &str, invite_id: &str, user: &str) -> Result<Shown, CliError> {
    let data = ctx
        .api()
        .await?
        .get(&format!("/spaces/{space_id}/invites"), None)
        .await?;
    let invite = list(&data, "items")
        .into_iter()
        .find(|invite| get_str(invite, "id").as_deref() == Some(invite_id))
        .unwrap_or(Value::Null);
    let request = list(&invite, "requests")
        .into_iter()
        .find(|request| is_person(request, user));
    let Some(request) = request else {
        return Err(CliError::new(
            "space_request_not_found",
            "This invitation has no request from this person",
            map_of(vec![("invite_id", s(invite_id)), ("user", s(user))]),
            None,
        ));
    };
    let user_id = request.get("user_id").cloned().unwrap_or(Value::Null);
    let (key, readmission) = key_of(&invite, &user_id);
    Ok(Shown {
        request,
        key,
        readmission,
    })
}

/// Who is asking, before any confirmation: always written, also with `--quiet` or `--yes`.
fn show_request(ctx: &mut Context, space: &Value, shown: &Shown) {
    let t = ctx.t;
    let emojis = shown.emojis();
    ctx.out.event(
        "space_request",
        json!({
            "space_id": id_of(space),
            "request": shown.request,
            "readmission": shown.readmission,
            "safety_emojis": emojis,
        }),
    );
    if ctx.out.json_mode {
        return;
    }
    let mut lines = vec![
        t.t_with(
            "spaces.request.asks",
            &[("person", person(&shown.request)), ("space", space_name(&t, space))],
        ),
        contact_text(&t, &shown.request),
    ];
    if shown.readmission {
        lines.push(t.t("spaces.request.readmission"));
    }
    if !emojis.is_empty() {
        lines.push(t.t("spaces.request.emojis"));
        lines.push(String::new());
        lines.extend(emoji_rows(&emojis));
        lines.push(String::new());
    }
    ctx.out.write_stderr(&format!("{}\n", lines.join("\n")));
}

/// Whether the person said that both screens show the same emojis; an error when this may not go on.
fn confirm_request(ctx: &mut Context, shown: &Shown) -> Result<bool, CliError> {
    const COMMAND: &str = "spaces approve";
    let emojis = shown.emojis();
    if let Some(compared) = ctx.flag_str("emojis") {
        check_compared(&compared, &emojis)?;
        return Ok(true);
    }
    if shown.readmission {
        // It replaces the keys of all their devices, so `--yes` is not enough: somebody has to have compared.
        if !can_ask(ctx) {
            return Err(CliError::new(
                "space_readmission_unconfirmed",
                "This person is already in the space and comes with new keys: they have to compare the emojis with you, \
                 and then pass them with --emojis",
                map_of(vec![
                    ("user_id", shown.request.get("user_id").cloned().unwrap_or(Value::Null)),
                    ("safety_emojis", json!(emojis)),
                ]),
                Some(EXIT_CONFLICT),
            ));
        }
        let question = ctx.t.t("spaces.emojis_question");
        return if ctx.out.confirm(&question, false)? {
            Ok(true)
        } else {
            Err(cancelled(COMMAND))
        };
    }
    if ctx.yes() {
        return Ok(false);
    }
    if !can_ask(ctx) {
        return Err(needs_confirmation(
            COMMAND,
            "Approving gives this person everything in the space; check who it is and pass --yes",
            map_of(vec![
                ("request", shown.request.clone()),
                ("safety_emojis", json!(emojis)),
            ]),
        ));
    }
    let question = ctx
        .t
        .t_with("spaces.approve_question", &[("person", person(&shown.request))]);
    if ctx.out.confirm(&question, false)? {
        Ok(false)
    } else {
        Err(cancelled(COMMAND))
    }
}

pub async fn approve(ctx: &mut Context) -> Result<i32, CliError> {
    let user = user_flag(ctx)?;
    let invite_id = id_flag(ctx, "invite");
    let space = shared_space(ctx).await?;
    let id = id_of(&space);
    // Somebody is answering questions, so a request that changed can be shown to them again.
    let asks = can_ask(ctx) && !ctx.yes() && ctx.flag_str("emojis").is_none();
    let mut round = 1;
    loop {
        let shown = read_request(ctx, &id, &invite_id, &user).await?;
        show_request(ctx, &space, &shown);
        let compared = confirm_request(ctx, &shown)?;
        let body = json!({
            "user_id": shown.request.get("user_id").cloned().unwrap_or(Value::Null),
            "sign_pub": shown.sign_pub(),
            "emojis_match": compared,
        });
        let answer = ctx
            .api()
            .await?
            .post(&format!("/spaces/{id}/invites/{invite_id}/approve"), Some(body))
            .await;
        match answer {
            Err(error)
                if asks
                    && round < APPROVE_ROUNDS
                    && matches!(
                        error.code.as_str(),
                        "space_request_changed" | "space_readmission_unconfirmed"
                    ) =>
            {
                round += 1;
                let text = ctx.t.t("spaces.request.changed");
                ctx.out.write_stderr(&format!("{text}\n"));
            }
            other => {
                let invite = other?;
                let text = ctx.t.t_with(
                    "spaces.approved_done",
                    &[
                        ("person", person(&shown.request)),
                        ("space", space_name(&ctx.t, &space)),
                    ],
                );
                ctx.out.result(&invite, |out, _| out.line(&text));
                return Ok(0);
            }
        }
    }
}

pub async fn reject(ctx: &mut Context) -> Result<i32, CliError> {
    let user = user_flag(ctx)?;
    let invite_id = id_flag(ctx, "invite");
    let id = id_of(&shared_space(ctx).await?);
    let shown = read_request(ctx, &id, &invite_id, &user).await?;
    let body = json!({"user_id": shown.request.get("user_id").cloned().unwrap_or(Value::Null)});
    let data = ctx
        .api()
        .await?
        .post(&format!("/spaces/{id}/invites/{invite_id}/reject"), Some(body))
        .await?;
    let text = ctx.t.t_with("spaces.rejected", &[("person", person(&shown.request))]);
    ctx.out.result(&data, |out, _| out.line(&text));
    Ok(0)
}

/// Taking the access away from somebody let in who is not in the space yet may shut their account out: asked first.
async fn confirm_revoke(ctx: &mut Context, space: &Value, invite_id: &str) -> Result<(), CliError> {
    const COMMAND: &str = "spaces revoke";
    let id = id_of(space);
    let api = ctx.api().await?;
    let invite = api.get(&format!("/spaces/{id}/invites/{invite_id}"), None).await?;
    if get_str(&invite, "state").as_deref() != Some("approved") {
        return Ok(());
    }
    let Some(approved) = get_truthy(&invite, "approved") else {
        return Ok(());
    };
    let user_id = approved.get("user_id");
    let members = api.get(&format!("/spaces/{id}/members"), None).await?;
    if list(&members, "items")
        .iter()
        .any(|member| member.get("user_id") == user_id)
    {
        // They only get their access back, and stay in the space either way.
        return Ok(());
    }
    let introduced = list(&invite, "introduced")
        .iter()
        .any(|keys| keys.get("user_id") == user_id);
    if !can_ask(ctx) {
        return Err(needs_confirmation(
            COMMAND,
            "This person was let in already: if their Bento answered (details.introduced), their Telegram account cannot \
             join this space any more; pass --yes to cancel their access",
            map_of(vec![
                ("space_id", s(id)),
                ("invite_id", s(invite_id)),
                ("approved", approved.clone()),
                ("introduced", Value::Bool(introduced)),
            ]),
        ));
    }
    let key = if introduced {
        "spaces.revoke_question_final"
    } else {
        "spaces.revoke_question"
    };
    let params = [("person", person(approved)), ("space", space_name(&ctx.t, space))];
    let question = ctx.t.t_with(key, &params);
    if ctx.out.confirm(&question, false)? {
        Ok(())
    } else {
        Err(cancelled(COMMAND))
    }
}

pub async fn revoke(ctx: &mut Context) -> Result<i32, CliError> {
    let invite_id = id_flag(ctx, "invite");
    let space = shared_space(ctx).await?;
    let id = id_of(&space);
    if !ctx.yes() {
        confirm_revoke(ctx, &space, &invite_id).await?;
    }
    let data = ctx
        .api()
        .await?
        .delete(&format!("/spaces/{id}/invites/{invite_id}"), None)
        .await?;
    ctx.out.result(&data, |out, invite| {
        // With somebody let in already, what matters is whether they can still come.
        let guest = get_truthy(invite, "approved").and_then(|_| outcome_text(&out.t, invite));
        let text = guest.unwrap_or_else(|| out.t.t("spaces.revoked"));
        out.line(&text);
    });
    Ok(0)
}

// Joining --------------------------------------------------------------------------------------

pub async fn join(ctx: &mut Context) -> Result<i32, CliError> {
    let mut link = ctx.flag_str("link").unwrap_or_default();
    if link == "-" {
        link = ctx.out.read_stdin_line()?.unwrap_or_default();
    }
    let link = link.trim().to_owned();
    if link.is_empty() {
        return Err(usage(&ctx.t.t("spaces.join.link_required"), Map::new()));
    }
    let join = ctx
        .api()
        .await?
        .post("/spaces/joins", Some(json!({"link": link})))
        .await?;
    let t = ctx.t;
    let params = [("space", join_space_name(&join)), ("owner", join_owner_name(&join))];
    ctx.out.note(&t.t_with("spaces.join.asked", &params));
    let emojis = emoji_list(join.get("safety_emojis"));
    if !emojis.is_empty() {
        ctx.out.note(&format!(
            "{}\n\n{}\n",
            t.t_with(
                if is_readmission(&join) {
                    "spaces.join.readmission"
                } else {
                    "spaces.join.emojis"
                },
                &params
            ),
            emoji_rows(&emojis).join("\n")
        ));
    }
    if !ctx.flag_bool("wait") {
        ctx.out.result(&join, |out, join| {
            render_join(out, join);
            let hint = out.t.t("spaces.join.hint");
            out.note(&hint);
        });
        return Ok(0);
    }
    let join = follow_join(ctx, join).await?;
    ctx.out.result(&join, |out, join| {
        let text = out.t.t_with("spaces.join.done", &[("space", join_space_name(join))]);
        out.line(&text);
    });
    Ok(0)
}

fn join_event(join: &Value) -> Value {
    let mut event = Map::new();
    for key in [
        "id",
        "state",
        "space_id",
        "space",
        "owner",
        "expires_at",
        "safety_emojis",
        "readmission",
        "error",
    ] {
        event.insert(key.to_owned(), join.get(key).cloned().unwrap_or(Value::Null));
    }
    Value::Object(event)
}

fn join_error(join: &Value) -> CliError {
    let state = cell(join.get("state"));
    let error = join.get("error").cloned().unwrap_or(Value::Null);
    let code = get_truthy(&error, "code").map_or_else(|| format!("space_join_{state}"), display_str);
    let message = get_truthy(&error, "message").map_or_else(|| format!("Join {state}"), display_str);
    CliError::new(
        &code,
        &message,
        map_of(vec![
            ("join_id", join.get("id").cloned().unwrap_or(Value::Null)),
            ("state", s(state)),
        ]),
        Some(EXIT_CONFLICT),
    )
}

/// Until the space is here with everything downloaded. `--timeout` stops the wait, not the join.
async fn follow_join(ctx: &mut Context, mut join: Value) -> Result<Value, CliError> {
    let deadline = ctx
        .flag_f64("timeout")
        .filter(|limit| *limit > 0.0)
        .map(|limit| Instant::now() + Duration::from_secs_f64(limit));
    let join_id = cell(join.get("id"));
    let space_id = cell(join.get("space_id"));
    let api = ctx.api().await?;
    let mut last_event: Option<Value> = None;
    let mut last_state = String::new();
    let mut last_progress: Option<Value> = None;
    loop {
        let event = join_event(&join);
        if last_event.as_ref() != Some(&event) {
            ctx.out.event("space_join", event.clone());
            last_event = Some(event);
        }
        let state = cell(join.get("state"));
        if state != last_state {
            let text = join_state_text(&ctx.t, &join);
            ctx.out.note(&text);
            last_state = state.clone();
        }
        match state.as_str() {
            "rejected" | "expired" | "cancelled" | "failed" => return Err(join_error(&join)),
            "completed" => {
                let data = api.get("/spaces", None).await?;
                let space = list(&data, "items").into_iter().find(|space| id_of(space) == space_id);
                let Some(space) = space.filter(|space| {
                    !matches!(
                        space.get("state").and_then(Value::as_str),
                        Some("left" | "removed" | "closed")
                    )
                }) else {
                    return Err(CliError::new(
                        "space_access_lost",
                        "The space ended before its first download did",
                        map_of(vec![("join_id", s(join_id)), ("space_id", s(space_id))]),
                        Some(EXIT_CONFLICT),
                    ));
                };
                let progress = get_truthy(&space, "bootstrap").cloned();
                let Some(progress) = progress else {
                    return Ok(join);
                };
                if last_progress.as_ref() != Some(&progress) {
                    ctx.out
                        .event("space_download", json!({"space_id": space_id, "progress": progress}));
                    let text = state_text(&ctx.t, &space);
                    ctx.out.note(&text);
                    last_progress = Some(progress);
                }
            }
            _ => {}
        }
        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            return Err(CliError::new(
                "space_join_timeout",
                "Still waiting; the join goes on by itself",
                map_of(vec![
                    ("join_id", s(join_id)),
                    ("state", s(state)),
                    ("next", s("bento spaces joins")),
                ]),
                Some(1),
            ));
        }
        tokio::time::sleep(Duration::from_secs_f64(JOIN_POLL_SECONDS)).await;
        if state != "completed" {
            join = api.get(&format!("/spaces/joins/{join_id}"), None).await?;
        }
    }
}

pub async fn joins(ctx: &mut Context) -> Result<i32, CliError> {
    let data = ctx.api().await?.get("/spaces/joins", None).await?;
    ctx.out.result(&data, render_joins);
    Ok(0)
}

pub async fn cancel_join(ctx: &mut Context) -> Result<i32, CliError> {
    let id = id_flag(ctx, "join_id");
    let data = ctx.api().await?.delete(&format!("/spaces/joins/{id}"), None).await?;
    ctx.out.result(&data, |out, join| {
        let text = out
            .t
            .t_with("spaces.join.cancelled", &[("space", join_space_name(join))]);
        out.line(&text);
    });
    Ok(0)
}

// Catalog --------------------------------------------------------------------------------------

/// A positional argument.
pub fn positional(name: &'static str, metavar: &'static str, en: &'static str, es: &'static str) -> Arg {
    arg(
        &[name],
        en,
        es,
        ArgOptions {
            metavar: Some(metavar),
            ..Default::default()
        },
    )
}

/// `--flag` without a value.
pub fn switch(flag: &'static str, en: &'static str, es: &'static str) -> Arg {
    arg(
        &[flag],
        en,
        es,
        ArgOptions {
            action: Some("store_true"),
            ..Default::default()
        },
    )
}

/// `--flag METAVAR`.
pub fn option(flag: &'static str, metavar: &'static str, required: bool, en: &'static str, es: &'static str) -> Arg {
    arg(
        &[flag],
        en,
        es,
        ArgOptions {
            metavar: Some(metavar),
            required,
            ..Default::default()
        },
    )
}

pub fn command(
    path: Vec<&'static str>,
    summary_en: &'static str,
    summary_es: &'static str,
    args: Vec<Arg>,
    output: &'static str,
) -> Command {
    Command {
        path,
        summary_en,
        summary_es,
        runnable: true,
        args,
        output,
        ..Default::default()
    }
}

// `space` is the key of the global `--space`, so the positional has another one.
fn space_arg() -> Arg {
    positional(
        "space_ref",
        "SPACE",
        "Name or id of the space",
        "Nombre o id del espacio",
    )
}

fn user_arg() -> Arg {
    positional(
        "user",
        "USER",
        "Telegram id or @username (see `spaces members` and `spaces invites`)",
        "Id de Telegram o @usuario (los muestran `spaces members` y `spaces invites`)",
    )
}

fn invite_arg() -> Arg {
    positional("invite", "INVITE", "Invitation id", "Id de la invitación")
}

fn emojis_arg() -> Arg {
    option(
        "--emojis",
        "EMOJIS",
        false,
        "The emojis on the other person's screen, as they read them to you: states that they were compared",
        "Los emojis de la pantalla de la otra persona, tal como te los lee: afirma que se compararon",
    )
}

pub fn commands() -> Vec<Command> {
    vec![
        Command {
            path: vec!["spaces"],
            summary_en: "Shared spaces: people, invitations, copy and move",
            summary_es: "Espacios compartidos: personas, invitaciones, copiar y mover",
            default_child: Some("ls"),
            ..Default::default()
        },
        command(
            vec!["spaces", "ls"],
            "List your spaces",
            "Lista tus espacios",
            vec![],
            "SpaceList",
        ),
        command(
            vec!["spaces", "create"],
            "Create a shared space",
            "Crea un espacio compartido",
            vec![
                positional("name", "NAME", "Name of the space", "Nombre del espacio"),
                arg(
                    &["--color"],
                    "Color (default: the first one you do not use)",
                    "Color (por defecto: el primero que no uses)",
                    ArgOptions {
                        choices: Some(COLORS.to_vec()),
                        ..Default::default()
                    },
                ),
                option(
                    "--creation-id",
                    "ID",
                    false,
                    "Id of a creation that got no answer (the error shows it): it is not created twice",
                    "Id de una creación que quedó sin respuesta (lo muestra el error): no se crea dos veces",
                ),
            ],
            "Space",
        ),
        command(
            vec!["spaces", "show"],
            "Show a space",
            "Muestra un espacio",
            vec![space_arg()],
            "Space",
        ),
        command(
            vec!["spaces", "rename"],
            "Rename a space (organizer)",
            "Cambia el nombre de un espacio (quien organiza)",
            vec![space_arg(), positional("name", "NAME", "New name", "Nombre nuevo")],
            "Space",
        ),
        command(
            vec!["spaces", "members"],
            "List the people of a space",
            "Lista las personas de un espacio",
            vec![
                space_arg(),
                switch(
                    "--former",
                    "Also those who left or were removed",
                    "También quienes salieron o fueron quitados",
                ),
            ],
            "SpaceMembers",
        ),
        command(
            vec!["spaces", "remove"],
            "Remove a person from a space (organizer; needs confirmation)",
            "Quita a una persona de un espacio (quien organiza; pide confirmación)",
            vec![space_arg(), user_arg()],
            "SpaceMemberRemoved",
        ),
        command(
            vec!["spaces", "verify"],
            "Mark a person as verified after comparing the emojis",
            "Marca a una persona como verificada tras comparar los emojis",
            vec![
                space_arg(),
                user_arg(),
                emojis_arg(),
                switch("--clear", "Remove the mark", "Quita la marca"),
            ],
            "SpaceMember",
        ),
        command(
            vec!["spaces", "invite"],
            "Create an invitation link for one person (organizer)",
            "Crea un enlace de invitación para una persona (quien organiza)",
            vec![space_arg()],
            "SpaceInvite",
        ),
        command(
            vec!["spaces", "invites"],
            "List open invitations and who asks to join",
            "Lista las invitaciones abiertas y quién pide entrar",
            vec![
                space_arg(),
                switch(
                    "--finished",
                    "Also those that ended in the last 30 days, and how",
                    "También las que terminaron en los últimos 30 días, y cómo",
                ),
            ],
            "SpaceInvites",
        ),
        command(
            vec!["spaces", "approve"],
            "Approve a request to join, after showing who asks (organizer)",
            "Aprueba una solicitud para entrar, tras mostrar quién la hace (quien organiza)",
            vec![space_arg(), invite_arg(), user_arg(), emojis_arg()],
            "SpaceInvite",
        ),
        command(
            vec!["spaces", "reject"],
            "Reject a request to join (final for that invitation)",
            "Rechaza una solicitud para entrar (definitivo en esa invitación)",
            vec![space_arg(), invite_arg(), user_arg()],
            "SpaceInvite",
        ),
        command(
            vec!["spaces", "revoke"],
            "Cancel an invitation (needs confirmation when somebody was let in with it)",
            "Anula una invitación (pide confirmación si ya se admitió a alguien con ella)",
            vec![space_arg(), invite_arg()],
            "SpaceInvite",
        ),
        command(
            vec!["spaces", "join"],
            "Ask to join a space with an invitation link",
            "Pide entrar a un espacio con un enlace de invitación",
            vec![
                positional(
                    "link",
                    "LINK",
                    "Invitation link; - reads it from stdin",
                    "Enlace de invitación; - lo lee de la entrada estándar",
                ),
                switch(
                    "--wait",
                    "Wait until you are in and everything is downloaded (--timeout limits it)",
                    "Espera hasta que hayas entrado y esté todo descargado (--timeout lo limita)",
                ),
            ],
            "SpaceJoin",
        ),
        command(
            vec!["spaces", "joins"],
            "List the spaces you asked to join",
            "Lista los espacios a los que pediste entrar",
            vec![],
            "SpaceJoins",
        ),
        command(
            vec!["spaces", "cancel-join"],
            "Stop asking to join a space",
            "Deja de pedir entrar a un espacio",
            vec![positional(
                "join_id",
                "JOIN",
                "Id shown by `spaces joins`",
                "Id que muestra `spaces joins`",
            )],
            "SpaceJoin",
        ),
        command(
            vec!["spaces", "leave"],
            "Leave a space (needs confirmation)",
            "Sal de un espacio (pide confirmación)",
            vec![
                space_arg(),
                switch(
                    "--discard-pending",
                    "Also lose what this device has not sent to the space yet",
                    "Pierde también lo que este equipo aún no envió al espacio",
                ),
            ],
            "SpaceLeft",
        ),
        command(
            vec!["spaces", "delete"],
            "Delete a space for everyone (organizer)",
            "Elimina un espacio para todas las personas (quien organiza)",
            vec![
                space_arg(),
                option(
                    "--confirm",
                    "NAME",
                    true,
                    "The name of the space, to confirm",
                    "El nombre del espacio, para confirmar",
                ),
            ],
            "SpaceDeleted",
        ),
        command(
            vec!["spaces", "dismiss"],
            "Take a space that ended off the list",
            "Quita de la lista un espacio que terminó",
            vec![space_arg()],
            "SpaceDismissed",
        ),
        command(
            vec!["spaces", "repair"],
            "Repair access: new keys for the people who are in (organizer)",
            "Repara el acceso: claves nuevas para quienes están dentro (quien organiza)",
            vec![space_arg()],
            "Space",
        ),
    ]
}
