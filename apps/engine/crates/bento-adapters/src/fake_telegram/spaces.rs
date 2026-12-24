//! `SpaceTransportPort` over the fake cloud: the channels, invitation links and members of shared spaces.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde_json::Value;

use bento_domain::errors::DomainError;
use bento_domain::space_invites::{SPACE_INVITE_REVOKED, invite_error, telegram_invite_hash};
use bento_domain::telegram::TelegramChatKind;
use bento_domain::vault::{CHAT_FOLDER_TITLE, VaultLayout};
use bento_ports::spaces::{
    ChannelParticipant, ChannelRole, JoinLinkInfo, JoinRequestResult, JoinRequester, SpaceTransportPort,
    channel_not_listed,
};

use super::cloud::{ExportInviteOptions, FakeCloud};
use super::model::{
    CHANNEL_PRIVATE, ChatRole, FakeAdminRights, HIDE_REQUESTER_MISSING, INVITE_HASH_EXPIRED, INVITE_HASH_INVALID,
    INVITE_REQUEST_SENT, USER_ALREADY_PARTICIPANT, USER_NOT_PARTICIPANT,
};
use super::session::FakeTelegramSession;
use crate::telegram_mtproto::space_channels::{SpaceChannel, check_space_id, space_layout};

pub struct FakeSpaceTransport {
    session: Arc<FakeTelegramSession>,
}

impl FakeSpaceTransport {
    pub fn new(session: Arc<FakeTelegramSession>) -> Self {
        Self { session }
    }
}

#[async_trait]
impl SpaceTransportPort for FakeSpaceTransport {
    async fn create_space_channels(&self, space_id: &str) -> Result<VaultLayout, DomainError> {
        check_space_id(space_id)?;
        let space_id = space_id.to_owned();
        self.session
            .call_as(move |cloud, actor| create_locked(cloud, &space_id, actor))
            .await
    }

    async fn export_join_link(
        &self,
        channel_id: i64,
        title: &str,
        expires_at: DateTime<Utc>,
    ) -> Result<String, DomainError> {
        let options = ExportInviteOptions {
            request_needed: true,
            expire_date: Some(expires_at),
            usage_limit: None,
            title: Some(title.to_owned()),
        };
        let invite = self
            .session
            .call_as(move |cloud, actor| cloud.export_chat_invite(channel_id, &options, Some(actor)))
            .await?;
        Ok(invite.link())
    }

    async fn revoke_join_link(&self, channel_id: i64, link: &str) -> Result<(), DomainError> {
        let Some(hash) = telegram_invite_hash(link) else {
            return Ok(());
        };
        let revoked = self
            .session
            .call_as(move |cloud, actor| cloud.revoke_chat_invite(channel_id, &hash, Some(actor)))
            .await;
        match located(revoked) {
            Ok(_) => Ok(()),
            Err(error) if is_dead_link(&error) || is_gone(&error) => Ok(()),
            Err(error) => Err(error),
        }
    }

    async fn check_join_link(&self, hash: &str) -> Result<JoinLinkInfo, DomainError> {
        let hash = hash.to_owned();
        let check = self
            .session
            .call_as(move |cloud, actor| cloud.check_chat_invite(&hash, Some(actor)))
            .await
            .map_err(link_error)?;
        Ok(JoinLinkInfo {
            already_member: check.already_member,
            channel_id: check.chat_id,
            title: check.title,
            broadcast: check.broadcast,
            request_needed: check.already_member || check.request_needed,
        })
    }

    async fn request_join(&self, hash: &str) -> Result<JoinRequestResult, DomainError> {
        let hash = hash.to_owned();
        let joined = self
            .session
            .call_as(move |cloud, actor| cloud.import_chat_invite(&hash, Some(actor)))
            .await;
        match joined {
            Ok(_) => Ok(JoinRequestResult::AlreadyMember),
            Err(error) if has_reason(&error, INVITE_REQUEST_SENT) => Ok(JoinRequestResult::Requested),
            Err(error) if has_reason(&error, USER_ALREADY_PARTICIPANT) => Ok(JoinRequestResult::AlreadyMember),
            Err(error) => Err(link_error(error)),
        }
    }

    async fn list_join_requests(&self, channel_id: i64, link: &str) -> Result<Vec<JoinRequester>, DomainError> {
        let Some(hash) = telegram_invite_hash(link) else {
            return Ok(Vec::new());
        };
        self.session
            .call_as(move |cloud, actor| {
                let revoked = cloud.chat_invites(channel_id, true, Some(actor))?;
                if revoked.iter().any(|invite| invite.hash == hash) {
                    return Ok(Vec::new());
                }
                let mut requesters = Vec::new();
                // The cloud answers newest first.
                for row in cloud
                    .join_requests(channel_id, Some(&hash), Some(actor))?
                    .into_iter()
                    .rev()
                {
                    let person = cloud.person(row.user_id)?;
                    requesters.push(JoinRequester {
                        user_id: row.user_id,
                        name: person.name,
                        username: Some(person.username).filter(|name| !name.is_empty()),
                        is_contact: row.contact,
                        requested_at: row.date,
                    });
                }
                Ok(requesters)
            })
            .await
    }

    async fn decide_join_request(&self, channel_id: i64, user_id: i64, approve: bool) -> Result<bool, DomainError> {
        let decided = self
            .session
            .call_as(move |cloud, actor| cloud.hide_join_request(channel_id, user_id, approve, Some(actor)))
            .await;
        match decided {
            Ok(()) => Ok(true),
            Err(error) if has_reason(&error, HIDE_REQUESTER_MISSING) => Ok(false),
            Err(error) => Err(error),
        }
    }

    async fn promote_member(&self, channel_id: i64, user_id: i64) -> Result<bool, DomainError> {
        let rights = FakeAdminRights {
            post: true,
            ..FakeAdminRights::default()
        };
        self.session
            .call_as(move |cloud, actor| {
                let people = cloud.participants(channel_id, Some(actor))?;
                if !people.iter().any(|person| person.user_id == user_id) {
                    return Ok(false);
                }
                cloud.edit_admin(channel_id, user_id, Some(&rights), Some(actor))?;
                Ok(true)
            })
            .await
    }

    async fn remove_member(&self, channel_id: i64, user_id: i64) -> Result<(), DomainError> {
        let removed = self
            .session
            .call_as(move |cloud, actor| {
                match cloud.edit_admin(channel_id, user_id, None, Some(actor)) {
                    Ok(_) => {}
                    Err(error) if has_reason(&error, USER_NOT_PARTICIPANT) => {}
                    Err(error) => return Err(error),
                }
                cloud.edit_banned(channel_id, user_id, true, None, Some(actor))
            })
            .await;
        located(removed)
    }

    async fn put_out_member(&self, channel_id: i64, user_id: i64, until: DateTime<Utc>) -> Result<(), DomainError> {
        let put_out = self
            .session
            .call_as(move |cloud, actor| {
                match cloud.edit_admin(channel_id, user_id, None, Some(actor)) {
                    Ok(_) => {}
                    Err(error) if has_reason(&error, USER_NOT_PARTICIPANT) => {}
                    Err(error) => return Err(error),
                }
                cloud.edit_banned(channel_id, user_id, true, Some(until), Some(actor))?;
                cloud.edit_banned(channel_id, user_id, false, None, Some(actor))
            })
            .await;
        located(put_out)
    }

    async fn my_role(&self, channel_id: i64) -> Result<ChannelRole, DomainError> {
        let chat = self
            .session
            .call_as(move |cloud, actor| cloud.chat(channel_id, Some(actor)))
            .await;
        match located(chat) {
            Ok(chat) => Ok(channel_role(chat.role, chat.admin_rights.as_ref())),
            Err(error) if is_gone(&error) => Ok(ChannelRole::None),
            Err(error) => Err(error),
        }
    }

    async fn participants(&self, channel_id: i64) -> Result<Vec<ChannelParticipant>, DomainError> {
        let participants = self
            .session
            .call_as(move |cloud, actor| cloud.participants(channel_id, Some(actor)))
            .await?;
        Ok(participants
            .iter()
            .map(|item| ChannelParticipant {
                user_id: item.user_id,
                role: channel_role(Some(item.role), item.admin_rights.as_ref()),
            })
            .collect())
    }

    async fn tidy_channel(&self, channel_id: i64) -> Result<(), DomainError> {
        let tidied = self
            .session
            .call_as(move |cloud, actor| {
                cloud.update_chat(channel_id, Some(true), Some(true), Some(actor))?;
                cloud.add_to_folder(CHAT_FOLDER_TITLE, &[channel_id], Some(actor))
            })
            .await;
        match located(tidied) {
            Err(error) if error.code != "storage_unavailable" => Err(error),
            _ => Ok(()),
        }
    }

    async fn leave_channel(&self, channel_id: i64) -> Result<(), DomainError> {
        let left = self
            .session
            .call_as(move |cloud, actor| cloud.leave_channel(channel_id, Some(actor)))
            .await;
        done_when_gone(located(left))
    }

    async fn delete_channel(&self, channel_id: i64) -> Result<(), DomainError> {
        let deleted = self
            .session
            .call_as(move |cloud, actor| cloud.delete_channel(channel_id, Some(actor)))
            .await;
        done_when_gone(located(deleted))
    }

    async fn profile_photo(&self, user_id: i64) -> Result<Option<Vec<u8>>, DomainError> {
        self.session
            .call_as(move |cloud, _| {
                if !cloud.people()?.iter().any(|person| person.user_id == user_id) {
                    return Ok(None);
                }
                cloud.profile_photo(Some(user_id))
            })
            .await
    }
}

/// One locked section, so two devices that create the same space end with the same two channels.
fn create_locked(cloud: &dyn FakeCloud, space_id: &str, actor: i64) -> Result<VaultLayout, DomainError> {
    let _lock = cloud.locked()?;
    let dialogs = cloud.dialogs(Some(actor))?;
    let mut ids = Vec::new();
    for channel in SpaceChannel::ALL {
        let existing = dialogs.iter().find(|chat| {
            chat.kind == TelegramChatKind::Channel
                && chat.creator
                && SpaceChannel::of_about(&chat.about, space_id) == Some(channel)
        });
        let id = match existing {
            Some(chat) => chat.id,
            None => {
                cloud
                    .create_channel(channel.title(), &channel.about(space_id), true, Some(actor))?
                    .id
            }
        };
        cloud.update_chat(id, Some(true), Some(true), Some(actor))?;
        ids.push(id);
    }
    cloud.add_to_folder(CHAT_FOLDER_TITLE, &ids, Some(actor))?;
    Ok(space_layout(space_id, ids[0], ids[1]))
}

fn channel_role(role: Option<ChatRole>, rights: Option<&FakeAdminRights>) -> ChannelRole {
    match role {
        Some(ChatRole::Creator) => ChannelRole::Creator,
        Some(ChatRole::Admin) if rights.is_some_and(|rights| rights.post) => ChannelRole::Admin,
        Some(ChatRole::Admin | ChatRole::Subscriber) => ChannelRole::Subscriber,
        None => ChannelRole::None,
    }
}

fn reason(error: &DomainError) -> Option<&str> {
    error.details.get("reason").and_then(Value::as_str)
}

fn has_reason(error: &DomainError, name: &str) -> bool {
    reason(error) == Some(name)
}

fn is_dead_link(error: &DomainError) -> bool {
    has_reason(error, INVITE_HASH_EXPIRED) || has_reason(error, INVITE_HASH_INVALID)
}

/// The cloud gives no reason for a chat id it never had, which is not a refusal (a deleted channel is
/// `CHANNEL_PRIVATE`).
fn located<T>(result: Result<T, DomainError>) -> Result<T, DomainError> {
    result.map_err(|error| {
        if error.code == "storage_unavailable" && reason(&error).is_none() {
            channel_not_listed()
        } else {
            error
        }
    })
}

/// This account is not in the channel, or it was deleted.
fn is_gone(error: &DomainError) -> bool {
    has_reason(error, CHANNEL_PRIVATE) || has_reason(error, USER_NOT_PARTICIPANT)
}

fn link_error(error: DomainError) -> DomainError {
    if is_dead_link(&error) {
        invite_error(SPACE_INVITE_REVOKED)
    } else {
        error
    }
}

fn done_when_gone(result: Result<(), DomainError>) -> Result<(), DomainError> {
    match result {
        Err(error) if !is_gone(&error) => Err(error),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake_telegram::account::tests::{Device, make_device, sign_in};
    use crate::fake_telegram::cloud::tests::{ANA, BETO, CARLOS, DANI, ManualClock, START, note, text};
    use crate::fake_telegram::transport::FakeVaultTransport;
    use bento_domain::sync::{SYNC_MESSAGE_MISSING, SyncMessageKind};
    use bento_ports::spaces::CHANNEL_NOT_LISTED;
    use chrono::Duration;
    use std::path::Path;

    const SPACE: &str = "spc_AAAAAAAAAAAAAAAAAAAAAA";
    const CARLOS_PHONE: &str = "+57 300 000 0002";
    const BETO_PHONE: &str = "+57 300 000 0003";

    async fn person(directory: &Path, clock: &ManualClock, phone: Option<&str>) -> (Device, FakeSpaceTransport) {
        let device = make_device(directory, clock, "laptop", |options| {
            options.poll_interval_seconds = 0.01
        });
        sign_in(&device, phone).await;
        let spaces = FakeSpaceTransport::new(Arc::clone(&device.session));
        (device, spaces)
    }

    fn in_a_day() -> DateTime<Utc> {
        DateTime::from_timestamp(START as i64, 0).unwrap() + Duration::days(1)
    }

    fn hash_of(link: &str) -> String {
        telegram_invite_hash(link).unwrap()
    }

    async fn admit(owner: &FakeSpaceTransport, member: &FakeSpaceTransport, channel_id: i64, user_id: i64) {
        let link = owner.export_join_link(channel_id, "Bento", in_a_day()).await.unwrap();
        member.request_join(&hash_of(&link)).await.unwrap();
        assert!(owner.decide_join_request(channel_id, user_id, true).await.unwrap());
        assert!(owner.promote_member(channel_id, user_id).await.unwrap());
    }

    #[tokio::test]
    async fn creating_the_channels_twice_finds_the_first_ones() {
        let directory = tempfile::tempdir().unwrap();
        let clock = ManualClock::new(START);
        let (device, spaces) = person(directory.path(), &clock, None).await;
        assert_eq!(
            spaces.create_space_channels("vlt_x").await.unwrap_err().code,
            "validation_failed"
        );
        let layout = spaces.create_space_channels(SPACE).await.unwrap();
        assert_eq!(layout.vault_id, SPACE);
        assert_eq!(layout.inbox_channel_id, 0);
        assert_eq!(spaces.create_space_channels(SPACE).await.unwrap(), layout);
        for (id, title, marker) in [
            (layout.files_channel_id, "Bento · Compartido · Archivos", "space-files"),
            (layout.sync_channel_id, "Bento · Compartido · Sync", "space-sync"),
        ] {
            let chat = device
                .session
                .call_as(move |cloud, actor| cloud.chat(id, Some(actor)))
                .await
                .unwrap();
            assert_eq!(chat.title, title);
            assert!(chat.about.starts_with(&format!("bento:v1:{marker}:{SPACE}\n")));
            assert!(chat.muted && chat.archived && chat.broadcast);
        }
        let folders = device
            .session
            .call_as(|cloud, actor| cloud.folders(Some(actor)))
            .await
            .unwrap();
        assert_eq!(
            folders[CHAT_FOLDER_TITLE],
            vec![layout.files_channel_id, layout.sync_channel_id]
        );
        let vaults = FakeVaultTransport::new(Arc::clone(&device.session));
        assert!(vaults.find_vaults().await.unwrap().is_empty());
        assert_eq!(
            spaces.my_role(layout.sync_channel_id).await.unwrap(),
            ChannelRole::Creator
        );
    }

    #[tokio::test]
    async fn someone_asks_is_approved_posts_and_is_removed() {
        let directory = tempfile::tempdir().unwrap();
        let clock = ManualClock::new(START);
        let (_ana, owner) = person(directory.path(), &clock, None).await;
        let (carlos, member) = person(directory.path(), &clock, Some(CARLOS_PHONE)).await;
        let (_beto, other) = person(directory.path(), &clock, Some(BETO_PHONE)).await;
        let sync = owner.create_space_channels(SPACE).await.unwrap().sync_channel_id;
        let link = owner.export_join_link(sync, "Bento", in_a_day()).await.unwrap();
        let hash = hash_of(&link);

        let info = member.check_join_link(&hash).await.unwrap();
        assert!(!info.already_member && info.broadcast && info.request_needed);
        assert_eq!(info.channel_id, None);
        assert_eq!(member.my_role(sync).await.unwrap(), ChannelRole::None);
        for _ in 0..2 {
            assert_eq!(member.request_join(&hash).await.unwrap(), JoinRequestResult::Requested);
        }
        clock.advance(5.0);
        other.request_join(&hash).await.unwrap();
        let waiting = owner.list_join_requests(sync, &link).await.unwrap();
        assert_eq!(
            waiting.iter().map(|item| item.user_id).collect::<Vec<_>>(),
            vec![CARLOS, BETO]
        );
        assert_eq!(waiting[0].name, "Carlos Ruiz");

        assert!(owner.decide_join_request(sync, CARLOS, true).await.unwrap());
        assert!(!owner.decide_join_request(sync, CARLOS, true).await.unwrap());
        assert!(owner.decide_join_request(sync, BETO, false).await.unwrap());
        assert!(owner.list_join_requests(sync, &link).await.unwrap().is_empty());
        assert_eq!(member.my_role(sync).await.unwrap(), ChannelRole::Subscriber);
        for _ in 0..2 {
            assert!(owner.promote_member(sync, CARLOS).await.unwrap());
        }
        assert!(!owner.promote_member(sync, BETO).await.unwrap());
        assert_eq!(other.my_role(sync).await.unwrap(), ChannelRole::None);
        assert_eq!(member.my_role(sync).await.unwrap(), ChannelRole::Admin);
        assert_eq!(
            member.request_join(&hash).await.unwrap(),
            JoinRequestResult::AlreadyMember
        );
        let info = member.check_join_link(&hash).await.unwrap();
        assert!(info.already_member && info.request_needed);
        assert_eq!(info.channel_id, Some(sync));

        let mut people = owner.participants(sync).await.unwrap();
        people.sort_by_key(|item| item.user_id);
        assert_eq!(
            people,
            vec![
                ChannelParticipant {
                    user_id: ANA,
                    role: ChannelRole::Creator
                },
                ChannelParticipant {
                    user_id: CARLOS,
                    role: ChannelRole::Admin
                },
            ]
        );
        for _ in 0..2 {
            member.tidy_channel(sync).await.unwrap();
        }
        let chat = carlos
            .session
            .call_as(move |cloud, actor| {
                cloud.post_message(sync, &text("hola"), Some(actor))?;
                cloud.chat(sync, Some(actor))
            })
            .await
            .unwrap();
        assert!(chat.muted && chat.archived);

        for _ in 0..2 {
            owner.remove_member(sync, CARLOS).await.unwrap();
        }
        assert_eq!(member.my_role(sync).await.unwrap(), ChannelRole::None);
        assert!(member.request_join(&hash).await.is_err());
        member.tidy_channel(sync).await.unwrap();
        member.leave_channel(sync).await.unwrap();
    }

    #[tokio::test]
    async fn someone_put_out_may_ask_again_and_someone_removed_may_not() {
        let directory = tempfile::tempdir().unwrap();
        let clock = ManualClock::new(START);
        let (_ana, owner) = person(directory.path(), &clock, None).await;
        let (_carlos, member) = person(directory.path(), &clock, Some(CARLOS_PHONE)).await;
        let sync = owner.create_space_channels(SPACE).await.unwrap().sync_channel_id;
        admit(&owner, &member, sync, CARLOS).await;
        for _ in 0..2 {
            owner.put_out_member(sync, CARLOS, in_a_day()).await.unwrap();
        }
        assert!(!owner.promote_member(sync, CARLOS).await.unwrap());
        assert_eq!(member.my_role(sync).await.unwrap(), ChannelRole::None);
        admit(&owner, &member, sync, CARLOS).await;
        assert_eq!(member.my_role(sync).await.unwrap(), ChannelRole::Admin);

        owner.remove_member(sync, CARLOS).await.unwrap();
        let link = owner.export_join_link(sync, "Bento", in_a_day()).await.unwrap();
        clock.advance(3600.0);
        assert!(member.request_join(&hash_of(&link)).await.is_err());
    }

    #[tokio::test]
    async fn dead_links_are_reported_as_revoked() {
        let directory = tempfile::tempdir().unwrap();
        let clock = ManualClock::new(START);
        let (_ana, owner) = person(directory.path(), &clock, None).await;
        let (_carlos, member) = person(directory.path(), &clock, Some(CARLOS_PHONE)).await;
        let sync = owner.create_space_channels(SPACE).await.unwrap().sync_channel_id;
        let revoked = owner.export_join_link(sync, "Bento", in_a_day()).await.unwrap();
        let expired = owner.export_join_link(sync, "Bento", in_a_day()).await.unwrap();
        member.request_join(&hash_of(&revoked)).await.unwrap();
        for _ in 0..2 {
            owner.revoke_join_link(sync, &revoked).await.unwrap();
        }
        assert!(owner.list_join_requests(sync, &revoked).await.unwrap().is_empty());
        clock.advance(2.0 * 86_400.0);
        for hash in [hash_of(&revoked), hash_of(&expired), "desconocido".to_owned()] {
            assert_eq!(
                member.check_join_link(&hash).await.unwrap_err().code,
                SPACE_INVITE_REVOKED
            );
            assert_eq!(member.request_join(&hash).await.unwrap_err().code, SPACE_INVITE_REVOKED);
        }
        owner.revoke_join_link(sync, &expired).await.unwrap();
        owner.revoke_join_link(sync, "https://t.me/+desconocido").await.unwrap();
        owner.delete_channel(sync).await.unwrap();
        owner.revoke_join_link(sync, &expired).await.unwrap();
        assert_eq!(
            member.check_join_link(&hash_of(&expired)).await.unwrap_err().code,
            SPACE_INVITE_REVOKED
        );
    }

    #[tokio::test]
    async fn leaving_and_deleting_may_be_repeated() {
        let directory = tempfile::tempdir().unwrap();
        let clock = ManualClock::new(START);
        let (_ana, owner) = person(directory.path(), &clock, None).await;
        let (_carlos, member) = person(directory.path(), &clock, Some(CARLOS_PHONE)).await;
        let sync = owner.create_space_channels(SPACE).await.unwrap().sync_channel_id;
        admit(&owner, &member, sync, CARLOS).await;
        assert!(owner.leave_channel(sync).await.is_err());
        assert!(member.delete_channel(sync).await.is_err());
        for _ in 0..2 {
            member.leave_channel(sync).await.unwrap();
        }
        assert_eq!(member.my_role(sync).await.unwrap(), ChannelRole::None);
        // Someone who left on their own can still be banned.
        owner.remove_member(sync, CARLOS).await.unwrap();
        for _ in 0..2 {
            owner.delete_channel(sync).await.unwrap();
        }
        assert_eq!(owner.my_role(sync).await.unwrap(), ChannelRole::None);
        // Everyone else is refused too, whether or not they had left.
        assert_eq!(member.my_role(sync).await.unwrap(), ChannelRole::None);
        member.leave_channel(sync).await.unwrap();
        member.tidy_channel(sync).await.unwrap();
    }

    #[tokio::test]
    async fn a_channel_that_cannot_be_located_is_not_gone() {
        let directory = tempfile::tempdir().unwrap();
        let clock = ManualClock::new(START);
        let (_ana, owner) = person(directory.path(), &clock, None).await;
        for error in [
            owner.my_role(-1).await.unwrap_err(),
            owner.leave_channel(-1).await.unwrap_err(),
            owner.delete_channel(-1).await.unwrap_err(),
            owner.tidy_channel(-1).await.unwrap_err(),
            owner
                .revoke_join_link(-1, "https://t.me/+desconocido")
                .await
                .unwrap_err(),
            owner.remove_member(-1, CARLOS).await.unwrap_err(),
            owner.put_out_member(-1, CARLOS, in_a_day()).await.unwrap_err(),
        ] {
            assert_eq!(error.code, CHANNEL_NOT_LISTED);
        }
    }

    #[tokio::test]
    async fn a_revoked_link_is_revoked_for_members_too() {
        let directory = tempfile::tempdir().unwrap();
        let clock = ManualClock::new(START);
        let (_ana, owner) = person(directory.path(), &clock, None).await;
        let sync = owner.create_space_channels(SPACE).await.unwrap().sync_channel_id;
        let revoked = owner.export_join_link(sync, "Bento", in_a_day()).await.unwrap();
        let expired = owner.export_join_link(sync, "Bento", in_a_day()).await.unwrap();
        assert!(owner.check_join_link(&hash_of(&revoked)).await.unwrap().already_member);
        owner.revoke_join_link(sync, &revoked).await.unwrap();
        clock.advance(2.0 * 86_400.0);
        assert_eq!(
            owner.check_join_link(&hash_of(&revoked)).await.unwrap_err().code,
            SPACE_INVITE_REVOKED
        );
        assert!(owner.check_join_link(&hash_of(&expired)).await.unwrap().already_member);
    }

    #[tokio::test]
    async fn outages_and_unknown_photos() {
        let directory = tempfile::tempdir().unwrap();
        let clock = ManualClock::new(START);
        let (ana, owner) = person(directory.path(), &clock, None).await;
        assert!(
            owner
                .profile_photo(CARLOS)
                .await
                .unwrap()
                .unwrap()
                .starts_with(&[0xFF, 0xD8])
        );
        assert_eq!(owner.profile_photo(DANI).await.unwrap(), None);
        assert_eq!(owner.profile_photo(5).await.unwrap(), None);
        ana.session
            .run(|cloud| cloud.inject_fault("network", 60.0))
            .await
            .unwrap();
        for error in [
            owner.my_role(-1).await.unwrap_err(),
            owner.leave_channel(-1).await.unwrap_err(),
            owner.tidy_channel(-1).await.unwrap_err(),
        ] {
            assert_eq!(error.code, "telegram_network");
        }
    }

    #[tokio::test]
    async fn space_documents_travel_and_deleted_ones_are_missing() {
        let directory = tempfile::tempdir().unwrap();
        let clock = ManualClock::new(START);
        let (ana, owner) = person(directory.path(), &clock, None).await;
        let (carlos, member) = person(directory.path(), &clock, Some(CARLOS_PHONE)).await;
        let layout = owner.create_space_channels(SPACE).await.unwrap();
        admit(&owner, &member, layout.sync_channel_id, CARLOS).await;
        let theirs = FakeVaultTransport::new(Arc::clone(&carlos.session));
        let ours = FakeVaultTransport::new(Arc::clone(&ana.session));
        let hello = theirs
            .post_sync_document(&layout, SyncMessageKind::Invite, b"hello")
            .await
            .unwrap();
        let listed = ours.list_sync_messages(&layout, 0, 100).await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].kind, SyncMessageKind::Invite);
        assert_eq!(
            ours.download_sync_document(&layout, hello.message_id, None)
                .await
                .unwrap(),
            b"hello"
        );
        theirs.delete_sync_messages(&layout, &[hello.message_id]).await.unwrap();
        for id in [hello.message_id, 999] {
            let error = ours.download_sync_document(&layout, id, None).await.unwrap_err();
            assert_eq!(error.code, SYNC_MESSAGE_MISSING);
        }
        owner.remove_member(layout.sync_channel_id, CARLOS).await.unwrap();
        let error = theirs
            .download_sync_document(&layout, hello.message_id, None)
            .await
            .unwrap_err();
        assert_eq!(error.code, "storage_unavailable");
    }

    #[tokio::test]
    async fn each_space_wakes_its_own_waiter() {
        let directory = tempfile::tempdir().unwrap();
        let clock = ManualClock::new(START);
        let (ana, owner) = person(directory.path(), &clock, None).await;
        let first = owner.create_space_channels(SPACE).await.unwrap();
        let second = owner.create_space_channels("spc_BBBBBBBBBBBBBBBBBBBBBB").await.unwrap();
        let transport = FakeVaultTransport::new(Arc::clone(&ana.session));
        for layout in [&first, &second] {
            transport.list_sync_messages(layout, 0, 100).await.unwrap();
        }
        let post = |channel_id: i64| {
            ana.session
                .call_as(move |cloud, actor| cloud.post_message(channel_id, &note("a.bsync"), Some(actor)))
        };
        let (woken, quiet, posted) = tokio::join!(
            transport.wait_for_activity(&first, 5.0),
            transport.wait_for_activity(&second, 0.3),
            post(first.sync_channel_id),
        );
        posted.unwrap();
        assert!(woken.unwrap());
        assert!(!quiet.unwrap());
        let (one, two, posted, posted_too) = tokio::join!(
            transport.wait_for_activity(&first, 5.0),
            transport.wait_for_activity(&second, 5.0),
            post(first.sync_channel_id),
            post(second.sync_channel_id),
        );
        posted.unwrap();
        posted_too.unwrap();
        assert!(one.unwrap() && two.unwrap());
        assert!(!transport.wait_for_activity(&first, 0.05).await.unwrap());
    }
}
