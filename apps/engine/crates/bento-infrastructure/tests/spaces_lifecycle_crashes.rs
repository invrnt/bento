//! Stage 35a: creating, admitting, removing, leaving and deleting survive a crash or a lost reply at every call the
//! lifecycle makes to Telegram and to the key store.
//!
//! Each test repeats one journey in a new world, breaking its first call, then its second, and so on until the journey
//! ends before the planned one. After the break nothing answers until the device starts again.

mod spaces_lifecycle_support;
mod spaces_support;
mod sync_support;

use bento_domain::errors::TELEGRAM_NETWORK;
use bento_domain::space_invites::{InviteResult, InviteState, JoinState, RequestState};
use bento_domain::spaces::{PERSONAL_SPACE_ID, SpaceState};
use bento_domain::sync_state::{SPACE_HELLO_PREFIX, SPACE_STEPS};
use bento_ports::spaces::SpaceRegistryPort;
use bento_ports::vault::VaultSessionPort;
use spaces_lifecycle_support::*;
use spaces_support::{ANA, CARLOS};

/// More calls than any journey makes.
const MAX_CALLS: usize = 80;
/// More passes than any journey needs.
const MAX_PASSES: usize = 8;

/// What one pass of a device left.
struct Pass {
    pending: bool,
    /// A call broke: from here on only a restart helps.
    down: bool,
}

/// [`Device::cycle`] of a device whose calls may break.
async fn pass(device: &Device) -> Pass {
    device.clock.tick();
    let personal = device.vault.require().await.unwrap();
    let mut down = device
        .engine(PERSONAL_SPACE_ID)
        .sync_once(personal, true)
        .await
        .is_err_and(|error| error.code == TELEGRAM_NETWORK);
    device.reconcile().await;
    for space_id in device.mounted().await {
        down |= device
            .sync_space(&space_id)
            .await
            .is_err_and(|error| error.code == TELEGRAM_NETWORK);
    }
    let report = device.reconcile().await;
    down |= report.failures.iter().any(|(_, code)| code == TELEGRAM_NETWORK);
    down |= !device.spaces().purge_ended().await.unwrap();
    Pass {
        pending: report.pending,
        down,
    }
}

/// Passes of `device` alone until it is done or something breaks. Returns whether it is done.
async fn work(device: &Device) -> bool {
    for _ in 0..MAX_PASSES {
        let pass = pass(device).await;
        if pass.down {
            return false;
        }
        if !pass.pending {
            return true;
        }
    }
    false
}

/// The organizer admits whoever waits.
async fn approve_waiting(owner: &Device, space_id: &str) {
    for view in owner.spaces().invites(space_id).await.unwrap() {
        let waiting = view
            .requests
            .iter()
            .find(|request| request.state == RequestState::Pending);
        if let (InviteState::Open, Some(request)) = (view.invite.state, waiting) {
            let approval = as_shown(owner, space_id, &view.invite.id, request.user_id).await;
            owner
                .spaces()
                .approve_request(space_id, &view.invite.id, &approval)
                .await
                .unwrap();
        }
    }
}

/// Nothing is under way on `device`, and no secret of an invitation or a join is left on it.
async fn assert_idle(device: &Device, when: &str) {
    let name = &device.name;
    assert_eq!(
        device.state_value(PERSONAL_SPACE_ID, SPACE_STEPS).await,
        None,
        "{name}, {when}"
    );
    let secrets: Vec<String> = device
        .key_store
        .names()
        .into_iter()
        .filter(|key| key.starts_with("space.invite.") || key.starts_with("space.join."))
        .collect();
    assert!(secrets.is_empty(), "{name}, {when}: {secrets:?}");
    let joins = device.count("SELECT count(*) FROM sync_state WHERE key LIKE 'space.join.%'");
    let invites = device.count(&format!(
        "SELECT count(*) FROM space_sync_state WHERE key LIKE '{SPACE_HELLO_PREFIX}%'"
    ));
    assert_eq!((joins, invites), (0, 0), "{name}, {when}: progress left");
}

/// Ana and Carlos share `space_id`, each once and with the same keys, and the invitation is spent.
async fn assert_admitted(world: &World, ana: &Device, carlos: &Device, space_id: &str, when: &str) {
    for device in [ana, carlos] {
        let name = &device.name;
        assert_eq!(device.mounted().await, vec![space_id.to_string()], "{name}, {when}");
        assert_eq!(device.members(space_id).await, vec![ANA, CARLOS], "{name}, {when}");
        assert_eq!(device.epoch(space_id).await, 1, "{name}, {when}");
        assert_eq!(world.channels_of(device.user_id, space_id).len(), 2, "{name}, {when}");
        assert_idle(device, when).await;
    }
    let (hers, his) = (ana.context(space_id).await, carlos.context(space_id).await);
    assert!(hers.keyring == his.keyring, "the keys agree, {when}");
    assert_eq!(hers.layout, his.layout, "{when}");
    let joins = carlos.spaces().joins().await.unwrap();
    let states: Vec<JoinState> = joins.iter().map(|join| join.state).collect();
    assert_eq!(states, vec![JoinState::Completed], "{when}");
    assert!(ana.spaces().invites(space_id).await.unwrap().is_empty(), "{when}");
    for channel_id in world.channels_of(ANA, space_id) {
        let waiting = world.cloud.join_requests(channel_id, None, Some(ANA)).unwrap();
        assert!(waiting.is_empty(), "nobody waits, {when}");
    }
}

/// Carlos is out for everyone, and the keys changed once.
async fn assert_out(world: &World, ana: &Device, space_id: &str, when: &str) {
    assert!(world.channels_of(CARLOS, space_id).is_empty(), "{when}");
    assert_eq!(world.channels_of(ANA, space_id).len(), 2, "{when}");
    assert_eq!(ana.members(space_id).await, vec![ANA], "{when}");
    let everyone = ana.shared.repository.members(space_id, true).await.unwrap();
    let carlos = everyone.iter().find(|member| member.user_id == CARLOS).unwrap();
    assert!(carlos.removed_at.is_some(), "{when}");
    assert_eq!(ana.epoch(space_id).await, 2, "{when}");
    assert!(ana.overview(space_id).await.pending_removals.is_empty(), "{when}");
    assert_idle(ana, when).await;
}

/// The space ended on `device` as `state` and left nothing but its notice, which can be dismissed.
async fn assert_ended(world: &World, device: &Device, space_id: &str, state: SpaceState, when: &str) {
    let name = &device.name;
    assert!(!device.is_mounted(space_id).await, "{name}, {when}");
    assert_eq!(device.overview(space_id).await.info.state, state, "{name}, {when}");
    assert_eq!(device.leftovers(space_id), Vec::<String>::new(), "{name}, {when}");
    assert!(world.channels_of(device.user_id, space_id).is_empty(), "{name}, {when}");
    assert_idle(device, when).await;
    device.spaces().dismiss(space_id).await.unwrap();
    assert!(device.spaces().overview().await.unwrap().is_empty(), "{name}, {when}");
}

/// Ana's space with Carlos in it.
async fn family(world: &World) -> (Device, Device, String) {
    let ana = world.person("ana", ANA).await;
    let carlos = world.person("carlos", CARLOS).await;
    let space_id = create_space(&ana).await;
    admit(&ana, &carlos, &space_id).await;
    (ana, carlos, space_id)
}

// Create -------------------------------------------------------------------------------------------------------

/// `ask_again`: the person repeats the request after the restart; otherwise the device finishes it by itself.
/// `id`: the client names the creation, and asks once more when it is over.
async fn create_broken_at(at: usize, fault: Fault, ask_again: bool, id: Option<&str>) -> bool {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let mut ana = world.person("ana", ANA).await;
    let when = format!("{fault:?} call {at}, asking again: {ask_again}, id: {id:?}");

    ana.faults.plan(at, fault);
    let created = ana.spaces().create("Familia", "green", id).await;
    let hit = ana.faults.heal();
    assert_eq!(created.is_err(), hit, "{when}");
    ana.restart();
    let asked = match created {
        Ok(info) => Some(info.space_id),
        Err(_) if ask_again => Some(ana.spaces().create("Familia", "green", id).await.unwrap().space_id),
        Err(_) => None,
    };
    settle(&[&ana]).await;

    let mounted = ana.mounted().await;
    assert_eq!(mounted.len(), 1, "{when}");
    let space_id = &mounted[0];
    assert!(asked.is_none_or(|asked| asked == *space_id), "{when}");
    if id.is_some() {
        // The answer was lost, the device finished it, and only then the client asks again.
        ana.restart();
        let again = ana.spaces().create("Familia", "green", id).await.unwrap();
        assert_eq!(again.space_id, *space_id, "{when}");
        settle(&[&ana]).await;
    }
    assert_eq!(world.channels_of(ANA, space_id).len(), 2, "{when}");
    assert_eq!(world.channels_of(ANA, "bento:v1:space-").len(), 2, "{when}");
    assert_eq!(
        ana.count("SELECT count(*) FROM spaces WHERE kind = 'shared'"),
        1,
        "{when}"
    );
    assert_eq!(ana.members(space_id).await, vec![ANA], "{when}");
    assert_eq!(ana.epoch(space_id).await, 1, "{when}");
    assert_eq!(
        ana.overview(space_id).await.info.name.as_deref(),
        Some("Familia"),
        "{when}"
    );
    assert_idle(&ana, &when).await;
    hit
}

async fn create_survives(fault: Fault) {
    for at in 0..MAX_CALLS {
        if !create_broken_at(at, fault, true, None).await {
            assert!(at >= 5, "only {at} calls were broken");
            return;
        }
        create_broken_at(at, fault, false, None).await;
        for ask_again in [true, false] {
            create_broken_at(at, fault, ask_again, Some("creation-1")).await;
        }
    }
    panic!("creating never ends");
}

#[tokio::test]
async fn create_survives_calls_that_fail() {
    create_survives(Fault::Before).await;
}

#[tokio::test]
async fn create_survives_lost_replies() {
    create_survives(Fault::After).await;
}

#[tokio::test]
async fn each_creation_id_is_one_space() {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let create = async |id: Option<&'static str>| ana.spaces().create("Familia", "green", id).await.unwrap().space_id;

    // A creation under way is only taken over by a request that has no id, or when it has none.
    ana.faults.plan(3, Fault::Before);
    assert!(ana.spaces().create("Familia", "green", Some("first")).await.is_err());
    assert!(ana.faults.heal());
    let second = create(Some("second")).await;
    let first = create(Some("first")).await;
    assert_ne!(first, second);
    assert_eq!(create(Some("second")).await, second);
    settle(&[&ana]).await;
    assert_eq!(ana.mounted().await.len(), 2);

    // Changed meanwhile, or asked for with something else: it is still that one.
    ana.spaces().update(&first, Some("La familia"), None).await.unwrap();
    assert_eq!(create(Some("first")).await, first);
    let row = ana.spaces().create("Otra", "shu", Some("first")).await.unwrap();
    assert_eq!(
        (row.space_id.as_str(), row.name.as_deref()),
        (first.as_str(), Some("La familia"))
    );
    // Without an id, one more, as always.
    let third = create(None).await;
    assert!(third != first && third != second);
    settle(&[&ana]).await;
    assert_eq!(ana.mounted().await.len(), 3);
}

// Admit --------------------------------------------------------------------------------------------------------

/// The organizer's device breaks from the approval on.
async fn approve_broken_at(at: usize, fault: Fault) -> bool {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let mut ana = world.person("ana", ANA).await;
    let carlos = world.person("carlos", CARLOS).await;
    let space_id = create_space(&ana).await;
    let view = ask_to_join(&ana, &carlos, &space_id).await;
    let when = format!("{fault:?} call {at} of the organizer");

    ana.faults.plan(at, fault);
    // The decision is written down first: from there on nothing has to be asked again.
    approve(&ana, &carlos, &space_id, &view.invite.id).await;
    let mut done = false;
    for _ in 0..MAX_PASSES {
        carlos.cycle().await;
        let pass = pass(&ana).await;
        done = !pass.down && !pass.pending;
        if pass.down || done {
            break;
        }
    }
    let hit = ana.faults.heal();
    assert!(hit || done, "the whole journey was covered, {when}");
    ana.restart();
    settle(&[&ana, &carlos]).await;

    assert_admitted(&world, &ana, &carlos, &space_id, &when).await;
    hit
}

async fn approve_survives(fault: Fault) {
    for at in 0..MAX_CALLS {
        if !approve_broken_at(at, fault).await {
            assert!(at >= 12, "only {at} calls were broken");
            return;
        }
    }
    panic!("admitting never ends");
}

#[tokio::test]
async fn admitting_survives_calls_of_the_organizer_that_fail() {
    approve_survives(Fault::Before).await;
}

#[tokio::test]
async fn admitting_survives_lost_replies_to_the_organizer() {
    approve_survives(Fault::After).await;
}

/// Someone was approved and never opened Bento: the organizer cancels, or the days pass, and her device breaks while it
/// puts them out.
async fn put_out_broken_at(at: usize, fault: Fault, cancel: bool) -> bool {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let mut ana = world.person("ana", ANA).await;
    let carlos = world.person("carlos", CARLOS).await;
    let space_id = create_space(&ana).await;
    let view = ask_to_join(&ana, &carlos, &space_id).await;
    approve(&ana, &carlos, &space_id, &view.invite.id).await;
    ana.cycle().await;
    let when = format!("{fault:?} call {at}, cancelled: {cancel}");
    assert_eq!(world.channels_of(CARLOS, &space_id).len(), 2, "{when}");

    if !cancel {
        world.clock.advance(8.0 * 86_400.0);
    }
    ana.faults.plan(at, fault);
    if cancel {
        ana.spaces().revoke_invite(&space_id, &view.invite.id).await.unwrap();
    }
    let mut done = false;
    for _ in 0..MAX_PASSES {
        let pass = pass(&ana).await;
        done = !pass.down && !pass.pending;
        if pass.down || done {
            break;
        }
    }
    let hit = ana.faults.heal();
    assert!(hit || done, "the whole journey was covered, {when}");
    ana.restart();
    settle(&[&ana]).await;

    assert!(world.channels_of(CARLOS, &space_id).is_empty(), "{when}");
    assert_eq!(ana.members(&space_id).await, vec![ANA], "{when}");
    let ended = ana.spaces().invite(&space_id, &view.invite.id).await.unwrap();
    let expected = if cancel {
        InviteResult::Cancelled
    } else {
        InviteResult::Expired
    };
    assert_eq!(ended.outcome.map(|outcome| outcome.result), Some(expected), "{when}");
    // Whatever broke, a new invitation lets them in.
    settle(&[&ana, &carlos]).await;
    admit(&ana, &carlos, &space_id).await;
    hit
}

async fn put_out_survives(fault: Fault, cancel: bool) {
    for at in 0..MAX_CALLS {
        if !put_out_broken_at(at, fault, cancel).await {
            assert!(at >= 6, "only {at} calls were broken");
            return;
        }
    }
    panic!("putting out never ends");
}

#[tokio::test]
async fn putting_out_survives_calls_that_fail() {
    put_out_survives(Fault::Before, true).await;
    put_out_survives(Fault::Before, false).await;
}

#[tokio::test]
async fn putting_out_survives_lost_replies() {
    put_out_survives(Fault::After, true).await;
    put_out_survives(Fault::After, false).await;
}

/// The guest's device breaks from the moment it opens the link.
async fn join_broken_at(at: usize, fault: Fault) -> bool {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let ana = world.person("ana", ANA).await;
    let mut carlos = world.person("carlos", CARLOS).await;
    let space_id = create_space(&ana).await;
    let view = ana.spaces().create_invite(&space_id).await.unwrap();
    let link = view.web_link.unwrap();
    let when = format!("{fault:?} call {at} of the guest");

    carlos.faults.plan(at, fault);
    let joined = carlos.spaces().join(&link).await;
    let mut done = false;
    if joined.is_ok() {
        for _ in 0..MAX_PASSES {
            let waiting = ana.cycle().await.pending;
            approve_waiting(&ana, &space_id).await;
            let pass = pass(&carlos).await;
            done = !pass.down && !pass.pending && !waiting && carlos.is_mounted(&space_id).await;
            if pass.down || done {
                break;
            }
        }
    }
    let hit = carlos.faults.heal();
    assert!(hit || done, "the whole journey was covered, {when}");
    carlos.restart();
    if joined.is_err() {
        carlos.spaces().join(&link).await.unwrap();
    }
    for _ in 0..3 {
        ana.cycle().await;
        approve_waiting(&ana, &space_id).await;
        carlos.cycle().await;
    }
    settle(&[&ana, &carlos]).await;

    assert_admitted(&world, &ana, &carlos, &space_id, &when).await;
    hit
}

async fn join_survives(fault: Fault) {
    for at in 0..MAX_CALLS {
        if !join_broken_at(at, fault).await {
            assert!(at >= 20, "only {at} calls were broken");
            return;
        }
    }
    panic!("joining never ends");
}

#[tokio::test]
async fn joining_survives_calls_of_the_guest_that_fail() {
    join_survives(Fault::Before).await;
}

#[tokio::test]
async fn joining_survives_lost_replies_to_the_guest() {
    join_survives(Fault::After).await;
}

// Remove -------------------------------------------------------------------------------------------------------

async fn remove_broken_at(at: usize, fault: Fault) -> bool {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let (mut ana, carlos, space_id) = family(&world).await;
    let when = format!("{fault:?} call {at} of a removal");

    ana.faults.plan(at, fault);
    ana.spaces().remove_member(&space_id, CARLOS).await.unwrap();
    let done = work(&ana).await;
    let hit = ana.faults.heal();
    assert!(hit || done, "the whole journey was covered, {when}");
    ana.restart();
    settle(&[&ana]).await;
    assert_out(&world, &ana, &space_id, &when).await;

    // Out of the channel he cannot read why: his device concludes it after three refusals in ten minutes.
    for _ in 0..4 {
        world.clock.advance(300.0);
        carlos.cycle().await;
    }
    assert_ended(&world, &carlos, &space_id, SpaceState::Removed, &when).await;
    hit
}

async fn remove_survives(fault: Fault) {
    for at in 0..MAX_CALLS {
        if !remove_broken_at(at, fault).await {
            assert!(at >= 5, "only {at} calls were broken");
            return;
        }
    }
    panic!("removing never ends");
}

#[tokio::test]
async fn removing_survives_calls_that_fail() {
    remove_survives(Fault::Before).await;
}

#[tokio::test]
async fn removing_survives_lost_replies() {
    remove_survives(Fault::After).await;
}

// Leave --------------------------------------------------------------------------------------------------------

async fn leave_broken_at(at: usize, fault: Fault) -> bool {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let (ana, mut carlos, space_id) = family(&world).await;
    let when = format!("{fault:?} call {at} of leaving");

    carlos.faults.plan(at, fault);
    carlos.spaces().leave(&space_id, false).await.unwrap();
    let done = work(&carlos).await;
    let hit = carlos.faults.heal();
    assert!(hit || done, "the whole journey was covered, {when}");
    carlos.restart();
    settle(&[&carlos, &ana]).await;

    assert_ended(&world, &carlos, &space_id, SpaceState::Left, &when).await;
    assert_out(&world, &ana, &space_id, &when).await;
    hit
}

async fn leave_survives(fault: Fault) {
    for at in 0..MAX_CALLS {
        if !leave_broken_at(at, fault).await {
            assert!(at >= 5, "only {at} calls were broken");
            return;
        }
    }
    panic!("leaving never ends");
}

#[tokio::test]
async fn leaving_survives_calls_that_fail() {
    leave_survives(Fault::Before).await;
}

#[tokio::test]
async fn leaving_survives_lost_replies() {
    leave_survives(Fault::After).await;
}

// Delete -------------------------------------------------------------------------------------------------------

async fn delete_broken_at(at: usize, fault: Fault) -> bool {
    let tmp = tempfile::tempdir().unwrap();
    let world = World::new(tmp.path());
    let (mut ana, carlos, space_id) = family(&world).await;
    // An invitation nobody used yet goes with the space.
    ana.spaces().create_invite(&space_id).await.unwrap();
    let when = format!("{fault:?} call {at} of deleting");

    ana.faults.plan(at, fault);
    ana.spaces().delete(&space_id, "Familia").await.unwrap();
    // Carlos hears of it before the channels go.
    ana.sync_space(&space_id).await.unwrap();
    carlos.cycle().await;
    assert!(
        carlos.is_mounted(&space_id).await,
        "the channels are still there, {when}"
    );
    let done = work(&ana).await;
    let hit = ana.faults.heal();
    assert!(hit || done, "the whole journey was covered, {when}");
    ana.restart();
    settle(&[&ana]).await;
    for _ in 0..2 {
        carlos.cycle().await;
    }

    for device in [&ana, &carlos] {
        assert_ended(&world, device, &space_id, SpaceState::Closed, &when).await;
    }
    hit
}

async fn delete_survives(fault: Fault) {
    for at in 0..MAX_CALLS {
        if !delete_broken_at(at, fault).await {
            assert!(at >= 6, "only {at} calls were broken");
            return;
        }
    }
    panic!("deleting never ends");
}

#[tokio::test]
async fn deleting_survives_calls_that_fail() {
    delete_survives(Fault::Before).await;
}

#[tokio::test]
async fn deleting_survives_lost_replies() {
    delete_survives(Fault::After).await;
}
