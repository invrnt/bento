//! Command groups. Each module exposes `commands()` and one `async fn` per runnable command;
//! `registry()` is the catalog's single source and `dispatch()` runs the handler of a resolved command path.
pub mod account;
pub mod addons;
pub mod agent;
pub mod backup;
pub mod common;
pub mod devices;
pub mod drive;
pub mod key;
pub mod pairing;
pub mod photos;
pub mod runtime;
pub mod search;
pub mod serve;
pub mod settings;
pub mod setup;
pub mod space_scope;
pub mod space_transfers;
pub mod spaces;
pub mod sync;
pub mod takeout;
pub mod telegram;
pub mod telemetry;
#[cfg(test)]
pub mod test_support;
pub mod transfer_cmds;
pub mod trash;
pub mod upgrade;
pub mod vault;

use std::collections::BTreeSet;
use std::sync::OnceLock;

use serde_json::{Map, Value};

use crate::catalog::Command;
use crate::context::Context;
use crate::errors::{CliError, EXIT_USAGE};

/// Every command in catalog order (the order of the groups below, then each module's own order).
pub fn registry() -> &'static [Command] {
    static REGISTRY: OnceLock<Vec<Command>> = OnceLock::new();
    REGISTRY.get_or_init(build_registry).as_slice()
}

fn build_registry() -> Vec<Command> {
    let groups: [fn() -> Vec<Command>; 23] = [
        setup::commands,
        account::commands,
        vault::commands,
        pairing::commands,
        devices::commands,
        drive::commands,
        transfer_cmds::commands,
        serve::commands,
        search::commands,
        photos::commands,
        trash::commands,
        backup::commands,
        spaces::commands,
        space_transfers::commands,
        sync::commands,
        telegram::commands,
        takeout::commands,
        settings::commands,
        telemetry::commands,
        addons::commands,
        key::commands,
        runtime::commands,
        upgrade::commands,
        agent::commands,
    ];
    let commands: Vec<Command> = groups.iter().flat_map(|group| group()).collect();
    let mut seen = BTreeSet::new();
    let mut duplicates = BTreeSet::new();
    for command in &commands {
        if !seen.insert(command.path.clone()) {
            duplicates.insert(command.path.join(" "));
        }
    }
    assert!(duplicates.is_empty(), "duplicate commands: {duplicates:?}");
    commands
}

/// Run the handler of `path` (the parser already applied `default_child`).
pub async fn dispatch(path: &[&str], ctx: &mut Context) -> Result<i32, CliError> {
    space_scope::check_flag(ctx, path)?;
    match path {
        ["setup"] => setup::setup(ctx).await,
        // account
        ["status"] => account::status(ctx).await,
        ["login"] => account::login(ctx).await,
        ["logout"] => account::logout(ctx).await,
        ["whoami"] => account::whoami(ctx).await,
        // vault
        ["vault", "status"] => vault::status(ctx).await,
        ["vault", "create"] => vault::create(ctx).await,
        ["vault", "unlock"] => vault::unlock(ctx).await,
        ["vault", "recovery", "rotate"] => vault::rotate(ctx).await,
        ["vault", "recovery", "verify"] => vault::verify(ctx).await,
        ["vault", "recovery", "confirm"] => vault::confirm(ctx).await,
        // device key
        ["key", "status"] => key::status(ctx).await,
        ["key", "protect"] => key::protect(ctx).await,
        ["key", "unprotect"] => key::unprotect(ctx).await,
        // pairing
        ["pair"] => pairing::pair_host(ctx).await,
        ["pair", "status"] => pairing::pair_status(ctx).await,
        ["pair", "approve"] => pairing::pair_approve(ctx).await,
        ["pair", "reject"] => pairing::pair_reject(ctx).await,
        ["pair", "cancel"] => pairing::pair_cancel(ctx).await,
        ["pair", "confirm"] => pairing::pair_confirm(ctx).await,
        ["pair", "request"] => pairing::pair_request(ctx).await,
        ["pair", "show-code"] => pairing::pair_show_code(ctx).await,
        ["pair", "add"] => pairing::pair_add(ctx).await,
        ["pair", "requests"] => pairing::pair_requests(ctx).await,
        ["pair", "review"] => pairing::pair_review(ctx).await,
        ["pair", "accept"] => pairing::pair_accept(ctx).await,
        ["pair", "deny"] => pairing::pair_deny(ctx).await,
        ["join"] => pairing::join(ctx).await,
        // devices
        ["devices", "ls"] => devices::ls(ctx).await,
        ["devices", "rename"] => devices::rename(ctx).await,
        ["devices", "remove"] => devices::remove(ctx).await,
        ["devices", "ack"] => devices::ack(ctx).await,
        // drive
        ["ls"] => drive::ls(ctx).await,
        ["tree"] => drive::tree(ctx).await,
        ["stat"] => drive::stat(ctx).await,
        ["mkdir"] => drive::mkdir(ctx).await,
        ["mv"] => drive::mv(ctx).await,
        ["rename"] => drive::rename(ctx).await,
        ["rm"] => drive::rm(ctx).await,
        ["open"] => drive::open_item(ctx).await,
        // transfers
        ["upload"] => transfer_cmds::upload(ctx).await,
        ["download"] => transfer_cmds::download(ctx).await,
        ["cat"] => transfer_cmds::cat(ctx).await,
        // serve
        ["serve", "webdav"] => serve::webdav(ctx).await,
        // search
        ["find"] => search::find(ctx).await,
        // photos
        ["photos", "timeline"] => photos::timeline(ctx).await,
        ["albums", "ls"] => photos::albums_ls(ctx).await,
        ["albums", "create"] => photos::albums_create(ctx).await,
        ["albums", "show"] => photos::albums_show(ctx).await,
        ["albums", "add"] => photos::albums_add(ctx).await,
        ["albums", "remove"] => photos::albums_remove(ctx).await,
        ["favorite"] => photos::favorite(ctx).await,
        // trash
        ["trash", "ls"] => trash::ls(ctx).await,
        ["trash", "restore"] => trash::restore(ctx).await,
        ["trash", "purge"] => trash::purge(ctx).await,
        ["trash", "empty"] => trash::empty(ctx).await,
        // usage statistics
        ["telemetry", "status"] => telemetry::status(ctx).await,
        ["telemetry", "on"] => telemetry::on(ctx).await,
        ["telemetry", "off"] => telemetry::off(ctx).await,
        ["telemetry", "reset"] => telemetry::reset(ctx).await,
        ["telemetry", "delete"] => telemetry::delete(ctx).await,
        // backup
        ["backup", "ls"] => backup::ls(ctx).await,
        ["backup", "add"] => backup::add(ctx).await,
        ["backup", "remove"] => backup::remove(ctx).await,
        ["backup", "enable"] => backup::enable(ctx).await,
        ["backup", "disable"] => backup::disable(ctx).await,
        ["backup", "scan"] => backup::scan(ctx).await,
        ["backup", "suggestions"] => backup::suggestions(ctx).await,
        ["backup", "policy"] => backup::policy(ctx).await,
        // shared spaces
        ["spaces", "ls"] => spaces::ls(ctx).await,
        ["spaces", "create"] => spaces::create(ctx).await,
        ["spaces", "show"] => spaces::show(ctx).await,
        ["spaces", "rename"] => spaces::rename(ctx).await,
        ["spaces", "members"] => spaces::members(ctx).await,
        ["spaces", "remove"] => spaces::remove(ctx).await,
        ["spaces", "verify"] => spaces::verify(ctx).await,
        ["spaces", "invite"] => spaces::invite(ctx).await,
        ["spaces", "invites"] => spaces::invites(ctx).await,
        ["spaces", "approve"] => spaces::approve(ctx).await,
        ["spaces", "reject"] => spaces::reject(ctx).await,
        ["spaces", "revoke"] => spaces::revoke(ctx).await,
        ["spaces", "join"] => spaces::join(ctx).await,
        ["spaces", "joins"] => spaces::joins(ctx).await,
        ["spaces", "cancel-join"] => spaces::cancel_join(ctx).await,
        ["spaces", "leave"] => spaces::leave(ctx).await,
        ["spaces", "delete"] => spaces::delete(ctx).await,
        ["spaces", "dismiss"] => spaces::dismiss(ctx).await,
        ["spaces", "repair"] => spaces::repair(ctx).await,
        ["spaces", "transfer"] => space_transfers::transfer(ctx).await,
        ["spaces", "transfers", "ls"] => space_transfers::ls(ctx).await,
        ["spaces", "transfers", "show"] => space_transfers::show(ctx).await,
        ["spaces", "transfers", "undo"] => space_transfers::undo(ctx).await,
        ["spaces", "transfers", "cancel"] => space_transfers::cancel(ctx).await,
        // sync
        ["sync", "status"] => sync::sync_status(ctx).await,
        ["sync", "now"] => sync::sync_now(ctx).await,
        ["activity"] => sync::activity(ctx).await,
        ["jobs", "ls"] => sync::jobs_ls(ctx).await,
        ["jobs", "retry"] => sync::jobs_retry(ctx).await,
        ["reindex"] => sync::reindex(ctx).await,
        ["index", "repair"] => sync::index_repair(ctx).await,
        ["index", "cancel"] => sync::index_cancel(ctx).await,
        // telegram
        ["telegram", "chats"] => telegram::chats(ctx).await,
        ["share"] => telegram::share(ctx).await,
        ["import"] => telegram::import_media(ctx).await,
        ["import", "list"] => telegram::import_list(ctx).await,
        ["import", "takeout"] => takeout::import_takeout(ctx).await,
        // settings
        ["settings", "ls"] => settings::ls(ctx).await,
        ["settings", "get"] => settings::get(ctx).await,
        ["settings", "set"] => settings::set_values(ctx).await,
        ["settings", "schema"] => settings::schema(ctx).await,
        // addons
        ["addons", "list"] => addons::ls(ctx).await,
        ["addons", "install"] => addons::install(ctx).await,
        ["addons", "remove"] => addons::remove(ctx).await,
        // runtime
        ["daemon", "status"] => runtime::d_status(ctx).await,
        ["daemon", "start"] => runtime::d_start(ctx).await,
        ["daemon", "stop"] => runtime::d_stop(ctx).await,
        ["daemon", "restart"] => runtime::d_restart(ctx).await,
        ["daemon", "run"] => runtime::d_run(ctx).await,
        ["daemon", "logs"] => runtime::d_logs(ctx).await,
        ["daemon", "install-service"] => runtime::d_install(ctx).await,
        ["daemon", "uninstall-service"] => runtime::d_uninstall(ctx).await,
        ["doctor"] => runtime::doctor(ctx).await,
        ["version"] => runtime::version(ctx).await,
        ["completion"] => runtime::completion(ctx).await,
        ["config", "lang"] => runtime::config_lang(ctx).await,
        // upgrade
        ["upgrade"] | ["update"] => upgrade::upgrade(ctx).await,
        // agent
        ["commands"] => agent::commands_handler(ctx).await,
        ["guide"] => agent::guide(ctx).await,
        ["api"] => agent::api(ctx).await,
        _ => {
            let mut details = Map::new();
            details.insert("command".to_owned(), Value::String(path.join(" ")));
            Err(CliError::new(
                "usage_error",
                &ctx.t.t("app.subcommand_required"),
                details,
                Some(EXIT_USAGE),
            ))
        }
    }
}

/// Whether `dispatch` knows a handler for `path` (catalog `runnable` must agree).
pub fn has_handler(path: &[&str]) -> bool {
    registry()
        .iter()
        .any(|command| command.runnable && command.path.as_slice() == path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_has_no_duplicates_and_every_group_has_a_default_or_children() {
        let commands = registry();
        assert!(!commands.is_empty());
        for command in commands {
            if let Some(child) = command.default_child {
                let mut path = command.path.clone();
                path.push(child);
                assert!(
                    commands.iter().any(|other| other.path == path),
                    "missing default child {path:?}"
                );
            }
            if !command.runnable {
                let has_children = commands
                    .iter()
                    .any(|other| other.path.len() == command.path.len() + 1 && other.path.starts_with(&command.path));
                assert!(has_children, "group without children: {:?}", command.path);
            }
        }
    }

    #[test]
    fn every_parent_path_exists() {
        let commands = registry();
        for command in commands {
            if command.path.len() > 1 {
                let parent = &command.path[..command.path.len() - 1];
                assert!(
                    commands.iter().any(|other| other.path.as_slice() == parent),
                    "orphan {:?}",
                    command.path
                );
            }
        }
    }
}
