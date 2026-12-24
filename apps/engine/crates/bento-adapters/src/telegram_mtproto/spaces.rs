//! `SpaceTransportPort` over MTProto: the channels, invitation links and members of shared spaces.
//!
//! Requests about people need their access hash. It arrives with every answer that lists them and is lost when the
//! process restarts, so an unknown person is looked up in the lists of the channel the request is about.
//!
//! Links and their hashes are never logged.

use std::future::Future;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use grammers_tl_types as tl;
use tracing::info;

use bento_domain::errors::DomainError;
use bento_domain::space_invites::{SPACE_INVITE_REVOKED, invite_error};
use bento_domain::vault::VaultLayout;
use bento_ports::spaces::{
    ChannelParticipant, ChannelRole, JoinLinkInfo, JoinRequestResult, JoinRequester, SpaceTransportPort,
    channel_not_listed,
};

use super::client::{MtprotoClient, input_channel, marked_channel_id, marked_peer_id};
use super::errors::{MtprotoError, rpc_error, storage_unavailable};
use super::messages::{timestamp, updates_entities};
use super::session::{MtprotoSession, account_from_user};
use super::space_channels::{SpaceChannel, check_space_id, space_layout};
use super::transport::{
    ARCHIVE_FOLDER_ID, add_to_folder, bento_channels, cosmetic, create_broadcast, download_location, mute,
    set_peer_folders,
};

/// Longest title Telegram accepts for an invitation link.
pub const MAX_LINK_TITLE_CHARS: usize = 32;
const PARTICIPANTS_BATCH: i32 = 200;
const REQUESTS_BATCH: i32 = 100;

pub struct MtprotoSpaceTransport {
    session: Arc<MtprotoSession>,
}

impl MtprotoSpaceTransport {
    pub fn new(session: Arc<MtprotoSession>) -> Self {
        Self { session }
    }

    async fn create_with(&self, client: &MtprotoClient, space_id: &str) -> Result<VaultLayout, MtprotoError> {
        let known = bento_channels(&self.session, client).await?;
        let mut channels = Vec::new();
        for channel in SpaceChannel::ALL {
            let existing = known
                .iter()
                .find(|(candidate, _)| SpaceChannel::of_about(&candidate.about, space_id) == Some(channel));
            let (id, peer) = match existing {
                Some((candidate, peer)) => (candidate.channel_id, peer.clone()),
                None => create_broadcast(client, channel.title(), channel.about(space_id)).await?,
            };
            self.session.remember_peer(id, peer.clone());
            channels.push((id, peer));
        }
        let peers: Vec<tl::enums::InputPeer> = channels.iter().map(|(_, peer)| peer.clone()).collect();
        tidy(&self.session, client, &peers).await?;
        Ok(space_layout(space_id, channels[0].0, channels[1].0))
    }
}

#[async_trait]
impl SpaceTransportPort for MtprotoSpaceTransport {
    async fn create_space_channels(&self, space_id: &str) -> Result<VaultLayout, DomainError> {
        check_space_id(space_id)?;
        self.session
            .call(|client| async move { self.create_with(&client, space_id).await })
            .await
    }

    async fn export_join_link(
        &self,
        channel_id: i64,
        title: &str,
        expires_at: DateTime<Utc>,
    ) -> Result<String, DomainError> {
        let session = &self.session;
        self.session
            .call(move |client| async move {
                let peer = session.input_peer(&client, channel_id).await?;
                let client = &client;
                let invite = with_channel(session, client, channel_id, peer, |peer| async move {
                    client
                        .invoke(&tl::functions::messages::ExportChatInvite {
                            legacy_revoke_permanent: false,
                            request_needed: true,
                            peer,
                            expire_date: Some(unix_seconds(expires_at)),
                            usage_limit: None,
                            title: Some(title.chars().take(MAX_LINK_TITLE_CHARS).collect()),
                            subscription_pricing: None,
                        })
                        .await
                })
                .await?;
                match invite {
                    tl::enums::ExportedChatInvite::ChatInviteExported(invite) => Ok(invite.link),
                    tl::enums::ExportedChatInvite::ChatInvitePublicJoinRequests => Err(storage_unavailable().into()),
                }
            })
            .await
    }

    async fn revoke_join_link(&self, channel_id: i64, link: &str) -> Result<(), DomainError> {
        let session = &self.session;
        self.session
            .call(move |client| async move {
                let peer = located(session.find_space_channel(&client, channel_id).await?)?;
                let client = &client;
                let revoked = with_channel(session, client, channel_id, peer, |peer| async move {
                    client
                        .invoke(&tl::functions::messages::EditExportedChatInvite {
                            revoked: true,
                            peer,
                            link: link.to_string(),
                            expire_date: None,
                            usage_limit: None,
                            request_needed: None,
                            title: None,
                        })
                        .await
                        .map(|_| ())
                })
                .await;
                match revoked {
                    Err(error) if is_dead_link(&error) => Ok(()),
                    other => done_when_gone(other),
                }
            })
            .await
    }

    async fn check_join_link(&self, hash: &str) -> Result<JoinLinkInfo, DomainError> {
        self.session
            .call(move |client| async move {
                let invite = client
                    .invoke(&tl::functions::messages::CheckChatInvite { hash: hash.to_string() })
                    .await
                    .map_err(link_error)?;
                // Later calls about the channel need its access hash.
                if let tl::enums::ChatInvite::Already(already) = &invite {
                    client.cache_entities(std::slice::from_ref(&already.chat), &[]);
                }
                Ok(join_link_info(&invite))
            })
            .await
    }

    async fn request_join(&self, hash: &str) -> Result<JoinRequestResult, DomainError> {
        self.session
            .call(move |client| async move {
                let joined = client
                    .invoke(&tl::functions::messages::ImportChatInvite { hash: hash.to_string() })
                    .await;
                match joined {
                    Ok(tl::enums::messages::ChatInviteJoinResult::Ok(joined)) => {
                        let (chats, users) = updates_entities(&joined.updates);
                        client.cache_entities(&chats, &users);
                        Ok(JoinRequestResult::AlreadyMember)
                    }
                    // A bot guards the channel: never one of ours.
                    Ok(tl::enums::messages::ChatInviteJoinResult::WebView(_)) => Err(storage_unavailable().into()),
                    Err(error) => join_refusal(error),
                }
            })
            .await
    }

    async fn list_join_requests(&self, channel_id: i64, link: &str) -> Result<Vec<JoinRequester>, DomainError> {
        let session = &self.session;
        self.session
            .call(move |client| async move {
                let peer = session.input_peer(&client, channel_id).await?;
                let client = &client;
                let waiting = with_channel(session, client, channel_id, peer, |peer| async move {
                    join_requests(client, &peer, Some(link)).await
                })
                .await;
                match waiting {
                    Err(error) if is_dead_link(&error) => Ok(Vec::new()),
                    other => other,
                }
            })
            .await
    }

    async fn decide_join_request(&self, channel_id: i64, user_id: i64, approve: bool) -> Result<bool, DomainError> {
        let session = &self.session;
        self.session
            .call(move |client| async move {
                let peer = session.input_peer(&client, channel_id).await?;
                let client = &client;
                let decided = with_channel(session, client, channel_id, peer, |peer| async move {
                    // Someone in none of the channel's lists has no request waiting either.
                    let Some(user) = find_user(client, &peer, user_id).await? else {
                        return Ok(false);
                    };
                    client
                        .invoke(&tl::functions::messages::HideChatJoinRequest {
                            approved: approve,
                            peer,
                            user_id: input_user(&user)?,
                        })
                        .await?;
                    Ok(true)
                })
                .await;
                match decided {
                    Err(error) if error.is("HIDE_REQUESTER_MISSING") || error.is("USER_ALREADY_PARTICIPANT") => {
                        Ok(false)
                    }
                    other => other,
                }
            })
            .await
    }

    async fn promote_member(&self, channel_id: i64, user_id: i64) -> Result<bool, DomainError> {
        let session = &self.session;
        self.session
            .call(move |client| async move {
                let peer = session.input_peer(&client, channel_id).await?;
                let client = &client;
                with_channel(session, client, channel_id, peer, |peer| async move {
                    let Some(user) = find_user(client, &peer, user_id).await? else {
                        return Ok(false);
                    };
                    // `editAdmin` can add people to a channel.
                    if !is_present(participant(client, &peer, user.clone()).await)? {
                        return Ok(false);
                    }
                    edit_admin(client, &peer, &user, admin_rights(true)).await?;
                    Ok(true)
                })
                .await
            })
            .await
    }

    async fn remove_member(&self, channel_id: i64, user_id: i64) -> Result<(), DomainError> {
        let session = &self.session;
        self.session
            .call(move |client| async move {
                take_out(session, &client, channel_id, user_id, 0).await?;
                Ok(())
            })
            .await
    }

    async fn put_out_member(&self, channel_id: i64, user_id: i64, until: DateTime<Utc>) -> Result<(), DomainError> {
        let session = &self.session;
        let until = unix_seconds(until);
        self.session
            .call(move |client| async move {
                let Some((peer, user)) = take_out(session, &client, channel_id, user_id, until).await? else {
                    return Ok(());
                };
                let lifted = edit_banned(&client, &peer, user, ban_rights(false, 0)).await;
                if lifted.is_err() {
                    info!("The ban of someone who may come back was not lifted now; it ends by itself");
                }
                Ok(())
            })
            .await
    }

    async fn my_role(&self, channel_id: i64) -> Result<ChannelRole, DomainError> {
        let session = &self.session;
        self.session
            .call(move |client| async move {
                let peer = located(session.find_space_channel(&client, channel_id).await?)?;
                let client = &client;
                let found = with_channel(session, client, channel_id, peer, |peer| async move {
                    participant(client, &peer, tl::enums::InputPeer::PeerSelf).await
                })
                .await;
                role_of(found)
            })
            .await
    }

    async fn participants(&self, channel_id: i64) -> Result<Vec<ChannelParticipant>, DomainError> {
        let session = &self.session;
        self.session
            .call(move |client| async move {
                let peer = session.input_peer(&client, channel_id).await?;
                let client = &client;
                let found = with_channel(session, client, channel_id, peer, |peer| async move {
                    let recent = tl::enums::ChannelParticipantsFilter::ChannelParticipantsRecent;
                    list_participants(client, &peer, recent).await
                })
                .await?;
                Ok(found.iter().filter_map(member_of).collect())
            })
            .await
    }

    async fn tidy_channel(&self, channel_id: i64) -> Result<(), DomainError> {
        let session = &self.session;
        self.session
            .call(move |client| async move {
                let peer = located(session.find_space_channel(&client, channel_id).await?)?;
                // What Telegram refuses, also for a channel that is gone, is skipped there.
                tidy(session, &client, std::slice::from_ref(&peer)).await
            })
            .await
    }

    async fn leave_channel(&self, channel_id: i64) -> Result<(), DomainError> {
        let session = &self.session;
        self.session
            .call(move |client| async move {
                let peer = located(session.find_space_channel(&client, channel_id).await?)?;
                let client = &client;
                let left = with_channel(session, client, channel_id, peer, |peer| async move {
                    client
                        .invoke(&tl::functions::channels::LeaveChannel {
                            channel: channel_of(&peer)?,
                        })
                        .await
                        .map(|_| ())
                })
                .await;
                done_when_gone(left)
            })
            .await
    }

    async fn delete_channel(&self, channel_id: i64) -> Result<(), DomainError> {
        let session = &self.session;
        self.session
            .call(move |client| async move {
                let peer = located(session.find_space_channel(&client, channel_id).await?)?;
                let client = &client;
                let deleted = with_channel(session, client, channel_id, peer, |peer| async move {
                    client
                        .invoke(&tl::functions::channels::DeleteChannel {
                            channel: channel_of(&peer)?,
                        })
                        .await
                        .map(|_| ())
                })
                .await;
                done_when_gone(deleted)
            })
            .await
    }

    async fn profile_photo(&self, user_id: i64) -> Result<Option<Vec<u8>>, DomainError> {
        let session = &self.session;
        let photo = self
            .session
            .call(move |client| async move {
                // Nobody this process has met since it started.
                let Some(peer) = session.find_peer(&client, user_id).await? else {
                    return Ok(None);
                };
                let users = client
                    .invoke(&tl::functions::users::GetUsers {
                        id: vec![input_user(&peer)?],
                    })
                    .await?;
                let Some((photo_id, dc_id)) = users.iter().find_map(shown_photo) else {
                    return Ok(None);
                };
                let location = tl::types::InputPeerPhotoFileLocation {
                    big: false,
                    peer,
                    photo_id,
                }
                .into();
                let mut buffer = Vec::new();
                let mut collect = |chunk: &[u8]| -> Result<bool, MtprotoError> {
                    buffer.extend_from_slice(chunk);
                    Ok(true)
                };
                download_location(&client, location, dc_id, 0, None, &mut collect).await?;
                Ok(Some(buffer))
            })
            .await?;
        Ok(photo.filter(|bytes| !bytes.is_empty()))
    }
}

/// Muted, archived and in the `Bento` folder; only flood waits and connection failures surface.
async fn tidy(
    session: &MtprotoSession,
    client: &MtprotoClient,
    peers: &[tl::enums::InputPeer],
) -> Result<(), MtprotoError> {
    for peer in peers {
        mute(client, peer).await?;
    }
    let folders = peers.iter().map(|peer| (peer.clone(), ARCHIVE_FOLDER_ID)).collect();
    set_peer_folders(client, folders).await?;
    let _guard = session.folder_lock.lock().await;
    cosmetic(add_to_folder(client, peers).await, "folder")
}

fn channel_of(peer: &tl::enums::InputPeer) -> Result<tl::enums::InputChannel, MtprotoError> {
    input_channel(peer).ok_or_else(|| MtprotoError::Domain(storage_unavailable()))
}

fn input_user(peer: &tl::enums::InputPeer) -> Result<tl::enums::InputUser, MtprotoError> {
    match peer {
        tl::enums::InputPeer::PeerSelf => Ok(tl::enums::InputUser::UserSelf),
        tl::enums::InputPeer::User(user) => Ok(tl::types::InputUser {
            user_id: user.user_id,
            access_hash: user.access_hash,
        }
        .into()),
        _ => Err(rpc_error(400, "USER_ID_INVALID", None)),
    }
}

/// The input peer of someone in `channel`, waiting to be let in, or banned from it.
async fn find_user(
    client: &MtprotoClient,
    channel: &tl::enums::InputPeer,
    user_id: i64,
) -> Result<Option<tl::enums::InputPeer>, MtprotoError> {
    if let Some(known) = client.get_input_entity(user_id) {
        return Ok(Some(known));
    }
    // Each of these answers fills the client's entity cache.
    join_requests(client, channel, None).await?;
    if let Some(known) = client.get_input_entity(user_id) {
        return Ok(Some(known));
    }
    let kicked = tl::types::ChannelParticipantsKicked { q: String::new() };
    for filter in [
        tl::enums::ChannelParticipantsFilter::ChannelParticipantsRecent,
        kicked.into(),
    ] {
        list_participants(client, channel, filter).await?;
        if let Some(known) = client.get_input_entity(user_id) {
            return Ok(Some(known));
        }
    }
    Ok(None)
}

/// Who waits for approval (through `link`, or any link), oldest first.
async fn join_requests(
    client: &MtprotoClient,
    channel: &tl::enums::InputPeer,
    link: Option<&str>,
) -> Result<Vec<JoinRequester>, MtprotoError> {
    let mut found: Vec<JoinRequester> = Vec::new();
    let mut offset_date = 0;
    let mut offset_user = tl::enums::InputUser::Empty;
    loop {
        let tl::enums::messages::ChatInviteImporters::Importers(page) = client
            .invoke(&tl::functions::messages::GetChatInviteImporters {
                requested: true,
                subscription_expired: false,
                peer: channel.clone(),
                link: link.map(str::to_string),
                q: None,
                offset_date,
                offset_user: offset_user.clone(),
                limit: REQUESTS_BATCH,
            })
            .await?;
        client.cache_entities(&[], &page.users);
        let before = found.len();
        for item in &page.importers {
            let tl::enums::ChatInviteImporter::Importer(importer) = item;
            if !found.iter().any(|known| known.user_id == importer.user_id) {
                found.push(requester(importer, &page.users));
            }
            offset_date = importer.date;
            offset_user = client
                .get_input_entity(importer.user_id)
                .and_then(|peer| input_user(&peer).ok())
                .unwrap_or(tl::enums::InputUser::Empty);
        }
        if found.len() == before || page.importers.len() < REQUESTS_BATCH as usize {
            break;
        }
    }
    found.sort_by_key(|item| (item.requested_at, item.user_id));
    Ok(found)
}

fn requester(importer: &tl::types::ChatInviteImporter, users: &[tl::enums::User]) -> JoinRequester {
    let user = users.iter().find_map(|user| match user {
        tl::enums::User::User(user) if user.id == importer.user_id => Some(user),
        _ => None,
    });
    let account = user.map(account_from_user);
    JoinRequester {
        user_id: importer.user_id,
        name: account
            .as_ref()
            .map(|account| account.display_name.clone())
            .unwrap_or_default(),
        username: account
            .and_then(|account| account.username)
            .filter(|name| !name.is_empty()),
        is_contact: user.is_some_and(|user| user.contact),
        requested_at: timestamp(importer.date),
    }
}

async fn list_participants(
    client: &MtprotoClient,
    channel: &tl::enums::InputPeer,
    filter: tl::enums::ChannelParticipantsFilter,
) -> Result<Vec<tl::enums::ChannelParticipant>, MtprotoError> {
    let mut found = Vec::new();
    loop {
        let answer = client
            .invoke(&tl::functions::channels::GetParticipants {
                channel: channel_of(channel)?,
                filter: filter.clone(),
                offset: found.len() as i32,
                limit: PARTICIPANTS_BATCH,
                hash: 0,
            })
            .await?;
        let tl::enums::channels::ChannelParticipants::Participants(page) = answer else {
            break;
        };
        client.cache_entities(&page.chats, &page.users);
        let received = page.participants.len();
        found.extend(page.participants);
        if received == 0 || found.len() >= page.count.max(0) as usize {
            break;
        }
    }
    Ok(found)
}

async fn participant(
    client: &MtprotoClient,
    channel: &tl::enums::InputPeer,
    who: tl::enums::InputPeer,
) -> Result<tl::enums::ChannelParticipant, MtprotoError> {
    let tl::enums::channels::ChannelParticipant::Participant(found) = client
        .invoke(&tl::functions::channels::GetParticipant {
            channel: channel_of(channel)?,
            participant: who,
        })
        .await?;
    client.cache_entities(&found.chats, &found.users);
    Ok(found.participant)
}

/// `None` for someone who left or was banned.
fn member_of(participant: &tl::enums::ChannelParticipant) -> Option<ChannelParticipant> {
    let (user_id, role) = match participant {
        tl::enums::ChannelParticipant::Participant(member) => (member.user_id, ChannelRole::Subscriber),
        tl::enums::ChannelParticipant::ParticipantSelf(member) => (member.user_id, ChannelRole::Subscriber),
        tl::enums::ChannelParticipant::Creator(member) => (member.user_id, ChannelRole::Creator),
        tl::enums::ChannelParticipant::Admin(member) => {
            let tl::enums::ChatAdminRights::Rights(rights) = &member.admin_rights;
            let role = if rights.post_messages {
                ChannelRole::Admin
            } else {
                ChannelRole::Subscriber
            };
            (member.user_id, role)
        }
        tl::enums::ChannelParticipant::Banned(member) => {
            let tl::enums::ChatBannedRights::Rights(banned) = &member.banned_rights;
            if member.left || banned.view_messages {
                return None;
            }
            (marked_peer_id(&member.peer), ChannelRole::Subscriber)
        }
        tl::enums::ChannelParticipant::Left(_) => return None,
    };
    Some(ChannelParticipant { user_id, role })
}

/// Whether Telegram's answer about someone says they are in the channel.
fn is_present(found: Result<tl::enums::ChannelParticipant, MtprotoError>) -> Result<bool, MtprotoError> {
    match found {
        Ok(found) => Ok(member_of(&found).is_some()),
        Err(error) if error.is("USER_NOT_PARTICIPANT") => Ok(false),
        Err(error) => Err(error),
    }
}

async fn edit_admin(
    client: &MtprotoClient,
    channel: &tl::enums::InputPeer,
    user: &tl::enums::InputPeer,
    admin_rights: tl::enums::ChatAdminRights,
) -> Result<(), MtprotoError> {
    let edited = client
        .invoke(&tl::functions::channels::EditAdmin {
            channel: channel_of(channel)?,
            user_id: input_user(user)?,
            admin_rights,
            rank: None,
        })
        .await
        .map(|_| ());
    unless_not_modified(edited)
}

/// Members only post; without `post_messages`, no right at all.
fn admin_rights(post_messages: bool) -> tl::enums::ChatAdminRights {
    tl::types::ChatAdminRights {
        change_info: false,
        post_messages,
        edit_messages: false,
        delete_messages: false,
        ban_users: false,
        invite_users: false,
        pin_messages: false,
        add_admins: false,
        anonymous: false,
        manage_call: false,
        other: false,
        manage_topics: false,
        post_stories: false,
        edit_stories: false,
        delete_stories: false,
        manage_direct_messages: false,
        manage_ranks: false,
        manage_linked_peers: false,
        manage_welcome_messages: false,
    }
    .into()
}

/// Take someone's rights away and ban them from the channel until `until_date` (0: for good). Returns the channel and
/// the person, or `None` when there was nobody to ban.
async fn take_out(
    session: &MtprotoSession,
    client: &MtprotoClient,
    channel_id: i64,
    user_id: i64,
    until_date: i32,
) -> Result<Option<(tl::enums::InputPeer, tl::enums::InputPeer)>, MtprotoError> {
    let peer = located(session.find_space_channel(client, channel_id).await?)?;
    with_channel(session, client, channel_id, peer, |peer| async move {
        ban_from(client, peer, user_id, until_date).await
    })
    .await
}

async fn ban_from(
    client: &MtprotoClient,
    peer: tl::enums::InputPeer,
    user_id: i64,
    until_date: i32,
) -> Result<Option<(tl::enums::InputPeer, tl::enums::InputPeer)>, MtprotoError> {
    let Some(user) = find_user(client, &peer, user_id).await? else {
        // Not in the channel, and Telegram does not tell us how to name them in a ban. They have no access, and coming
        // back needs an approval.
        info!("A removed member is no longer in the channel; there is no one to ban");
        return Ok(None);
    };
    // `editAdmin` can add people to a channel, so it is only used on someone who is an administrator.
    let current = match participant(client, &peer, user.clone()).await {
        Ok(current) => Some(current),
        Err(error) if error.is("USER_NOT_PARTICIPANT") => None,
        Err(error) => return Err(error),
    };
    if matches!(current, Some(tl::enums::ChannelParticipant::Admin(_))) {
        edit_admin(client, &peer, &user, admin_rights(false)).await?;
    }
    edit_banned(client, &peer, user.clone(), ban_rights(true, until_date)).await?;
    Ok(Some((peer, user)))
}

async fn edit_banned(
    client: &MtprotoClient,
    channel: &tl::enums::InputPeer,
    user: tl::enums::InputPeer,
    banned_rights: tl::enums::ChatBannedRights,
) -> Result<(), MtprotoError> {
    let edited = client
        .invoke(&tl::functions::channels::EditBanned {
            channel: channel_of(channel)?,
            participant: user,
            banned_rights,
        })
        .await
        .map(|_| ());
    unless_not_modified(edited)
}

/// `out`: out of the channel until `until_date`. Telegram takes 0, less than 30 seconds and more than 366 days for ever.
/// Otherwise nothing is forbidden, which lifts a ban.
fn ban_rights(out: bool, until_date: i32) -> tl::enums::ChatBannedRights {
    tl::types::ChatBannedRights {
        view_messages: out,
        send_messages: false,
        send_media: false,
        send_stickers: false,
        send_gifs: false,
        send_games: false,
        send_inline: false,
        embed_links: false,
        send_polls: false,
        change_info: false,
        invite_users: false,
        pin_messages: false,
        manage_topics: false,
        send_photos: false,
        send_videos: false,
        send_roundvideos: false,
        send_audios: false,
        send_voices: false,
        send_docs: false,
        send_plain: false,
        edit_rank: false,
        send_reactions: false,
        manage_linked_peers: false,
        until_date,
    }
    .into()
}

fn unix_seconds(date: DateTime<Utc>) -> i32 {
    date.timestamp().clamp(0, i64::from(i32::MAX)) as i32
}

/// `(photo id, dc id)` of the profile photo a person shows this account.
fn shown_photo(user: &tl::enums::User) -> Option<(i64, i32)> {
    match user {
        tl::enums::User::User(user) => match user.photo.as_ref()? {
            tl::enums::UserProfilePhoto::Photo(photo) => Some((photo.photo_id, photo.dc_id)),
            tl::enums::UserProfilePhoto::Empty => None,
        },
        tl::enums::User::Empty(_) => None,
    }
}

fn join_link_info(invite: &tl::enums::ChatInvite) -> JoinLinkInfo {
    match invite {
        tl::enums::ChatInvite::Invite(invite) => JoinLinkInfo {
            already_member: false,
            channel_id: None,
            title: invite.title.clone(),
            broadcast: invite.broadcast,
            request_needed: invite.request_needed,
        },
        tl::enums::ChatInvite::Already(already) => {
            let (id, title, broadcast, inside) = chat_facts(&already.chat);
            JoinLinkInfo {
                already_member: inside,
                channel_id: id.filter(|_| inside),
                title,
                broadcast,
                // Telegram does not say it to someone who is in.
                request_needed: true,
            }
        }
        tl::enums::ChatInvite::Peek(peek) => {
            let (_, title, broadcast, _) = chat_facts(&peek.chat);
            JoinLinkInfo {
                already_member: false,
                channel_id: None,
                title,
                broadcast,
                request_needed: false,
            }
        }
    }
}

/// `(marked channel id, title, broadcast, whether this account is in it)`.
fn chat_facts(chat: &tl::enums::Chat) -> (Option<i64>, String, bool, bool) {
    match chat {
        tl::enums::Chat::Channel(channel) => (
            Some(marked_channel_id(channel.id)),
            channel.title.clone(),
            channel.broadcast,
            !channel.left,
        ),
        tl::enums::Chat::ChannelForbidden(channel) => (
            Some(marked_channel_id(channel.id)),
            channel.title.clone(),
            channel.broadcast,
            false,
        ),
        tl::enums::Chat::Chat(group) => (None, group.title.clone(), false, !group.left),
        _ => (None, String::new(), false, false),
    }
}

/// What a refused `importChatInvite` means.
fn join_refusal(error: MtprotoError) -> Result<JoinRequestResult, MtprotoError> {
    if error.is("INVITE_REQUEST_SENT") {
        Ok(JoinRequestResult::Requested)
    } else if error.is("USER_ALREADY_PARTICIPANT") {
        Ok(JoinRequestResult::AlreadyMember)
    } else {
        Err(link_error(error))
    }
}

fn is_dead_link(error: &MtprotoError) -> bool {
    error.is("INVITE_HASH_EXPIRED") || error.is("INVITE_HASH_INVALID") || error.is("INVITE_HASH_EMPTY")
}

fn link_error(error: MtprotoError) -> MtprotoError {
    if is_dead_link(&error) {
        invite_error(SPACE_INVITE_REVOKED).into()
    } else {
        error
    }
}

/// A channel that could not be located is not gone: only Telegram's refusal of a request that names it is.
fn located(peer: Option<tl::enums::InputPeer>) -> Result<tl::enums::InputPeer, MtprotoError> {
    peer.ok_or_else(|| MtprotoError::Domain(channel_not_listed()))
}

/// Run `request` with `peer`, the input peer of `channel_id`. When Telegram refuses its access hash
/// (`CHANNEL_INVALID`), the hash is learned again and the request runs once more; with nothing else to try, the refusal
/// is returned as it came. It is never taken for a channel that is gone ([`is_gone`]).
async fn with_channel<T, F, Fut>(
    session: &MtprotoSession,
    client: &MtprotoClient,
    channel_id: i64,
    peer: tl::enums::InputPeer,
    request: F,
) -> Result<T, MtprotoError>
where
    F: Fn(tl::enums::InputPeer) -> Fut + Send + Sync,
    Fut: Future<Output = Result<T, MtprotoError>> + Send,
    T: Send,
{
    let refusal = match request(peer.clone()).await {
        Err(error) if error.is("CHANNEL_INVALID") => error,
        other => return other,
    };
    match session.relearn_channel(client, channel_id, &peer).await? {
        Some(learned) => request(learned).await,
        None => Err(refusal),
    }
}

/// Telegram refused a request that named the channel by its access hash: this account is not in it, or it was deleted.
/// Not `CHANNEL_INVALID`: that is the answer to a hash that is not this account's.
fn is_gone(error: &MtprotoError) -> bool {
    error.is("CHANNEL_PRIVATE") || error.is("USER_NOT_PARTICIPANT")
}

/// `CHANNEL_INVALID` as the [`channel_not_listed`] it amounts to: this account cannot name the channel.
fn named<T>(result: Result<T, MtprotoError>) -> Result<T, MtprotoError> {
    result.map_err(|error| {
        if error.is("CHANNEL_INVALID") {
            MtprotoError::Domain(channel_not_listed())
        } else {
            error
        }
    })
}

/// This account's role from Telegram's answer about itself.
fn role_of(found: Result<tl::enums::ChannelParticipant, MtprotoError>) -> Result<ChannelRole, MtprotoError> {
    match found {
        Ok(found) => Ok(member_of(&found).map_or(ChannelRole::None, |member| member.role)),
        Err(error) if is_gone(&error) => Ok(ChannelRole::None),
        Err(error) => named(Err(error)),
    }
}

fn done_when_gone(result: Result<(), MtprotoError>) -> Result<(), MtprotoError> {
    match result {
        Err(error) if !is_gone(&error) => named(Err(error)),
        _ => Ok(()),
    }
}

fn unless_not_modified(result: Result<(), MtprotoError>) -> Result<(), MtprotoError> {
    match result {
        Err(error) if !error.is("CHAT_NOT_MODIFIED") => Err(error),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::security::InMemoryKeyStore;
    use crate::telegram_mtproto::client::ClientOptions;
    use crate::telegram_mtproto::session::ClientFactory;
    use bento_ports::key_store::{KeyStorePort, TELEGRAM_SPACE_CHANNELS};
    use bento_ports::spaces::CHANNEL_NOT_LISTED;

    fn user(id: i64, first: &str, username: Option<&str>, contact: bool) -> tl::enums::User {
        tl::types::User {
            is_self: false,
            contact,
            mutual_contact: false,
            deleted: false,
            bot: false,
            bot_chat_history: false,
            bot_nochats: false,
            verified: false,
            restricted: false,
            min: false,
            bot_inline_geo: false,
            support: false,
            scam: false,
            apply_min_photo: false,
            fake: false,
            bot_attach_menu: false,
            premium: false,
            attach_menu_enabled: false,
            bot_can_edit: false,
            close_friend: false,
            stories_hidden: false,
            stories_unavailable: false,
            contact_require_premium: false,
            bot_business: false,
            bot_has_main_app: false,
            bot_forum_view: false,
            bot_forum_can_manage_topics: false,
            bot_can_manage_bots: false,
            bot_guestchat: false,
            bot_guard: false,
            bot_forum_sidebar: false,
            id,
            access_hash: Some(9),
            first_name: Some(first.to_string()),
            last_name: None,
            username: username.map(str::to_string),
            phone: None,
            photo: None,
            status: None,
            bot_info_version: None,
            restriction_reason: None,
            bot_inline_placeholder: None,
            lang_code: None,
            emoji_status: None,
            usernames: None,
            stories_max_id: None,
            color: None,
            profile_color: None,
            bot_active_users: None,
            bot_verification_icon: None,
            send_paid_messages_stars: None,
            linked_community_id: None,
        }
        .into()
    }

    fn channel(left: bool) -> tl::enums::Chat {
        tl::types::Channel {
            creator: false,
            left,
            broadcast: true,
            verified: false,
            megagroup: false,
            restricted: false,
            signatures: false,
            min: false,
            scam: false,
            has_link: false,
            has_geo: false,
            slowmode_enabled: false,
            call_active: false,
            call_not_empty: false,
            fake: false,
            gigagroup: false,
            noforwards: false,
            join_to_send: false,
            join_request: false,
            forum: false,
            stories_hidden: false,
            stories_hidden_min: false,
            stories_unavailable: false,
            signature_profiles: false,
            autotranslation: false,
            broadcast_messages_allowed: false,
            monoforum: false,
            forum_tabs: false,
            in_news: false,
            forum_sidebar: false,
            id: 5,
            access_hash: Some(9),
            title: "Bento".to_string(),
            username: None,
            photo: tl::enums::ChatPhoto::Empty,
            date: 0,
            restriction_reason: None,
            admin_rights: None,
            banned_rights: None,
            default_banned_rights: None,
            participants_count: None,
            usernames: None,
            stories_max_id: None,
            color: None,
            profile_color: None,
            emoji_status: None,
            level: None,
            subscription_until_date: None,
            bot_verification_icon: None,
            send_paid_messages_stars: None,
            linked_monoforum_id: None,
            linked_community_id: None,
            pinned_msg_id: None,
        }
        .into()
    }

    #[test]
    fn members_only_get_the_right_to_post() {
        let tl::enums::ChatAdminRights::Rights(rights) = admin_rights(true);
        assert!(rights.post_messages);
        let mut none = rights.clone();
        none.post_messages = false;
        assert_eq!(admin_rights(false), tl::enums::ChatAdminRights::Rights(none));
        assert!(!rights.edit_messages && !rights.delete_messages && !rights.invite_users && !rights.add_admins);
        let tl::enums::ChatBannedRights::Rights(ban) = ban_rights(true, 0);
        assert!(ban.view_messages);
        assert_eq!(ban.until_date, 0);
        let tl::enums::ChatBannedRights::Rights(ban) = ban_rights(true, 1_900_000_000);
        assert!(ban.view_messages);
        assert_eq!(ban.until_date, 1_900_000_000);
        let tl::enums::ChatBannedRights::Rights(lifted) = ban_rights(false, 0);
        assert!(!lifted.view_messages);
    }

    #[test]
    fn requesters_carry_what_telegram_shows_of_them() {
        let importer = |user_id: i64| tl::types::ChatInviteImporter {
            requested: true,
            via_chatlist: false,
            user_id,
            date: 1_700_000_000,
            about: None,
            approved_by: None,
        };
        let users = [user(7, "Marta", Some("marta"), true), user(8, "Luis", None, false)];
        let marta = requester(&importer(7), &users);
        assert_eq!((marta.user_id, marta.name.as_str()), (7, "Marta"));
        assert_eq!(marta.username.as_deref(), Some("marta"));
        assert!(marta.is_contact);
        assert_eq!(marta.requested_at.timestamp(), 1_700_000_000);
        let luis = requester(&importer(8), &users);
        assert!(luis.username.is_none() && !luis.is_contact);
        assert_eq!(requester(&importer(9), &users).name, "");
    }

    #[test]
    fn participants_map_to_roles() {
        let admin = |post: bool| -> tl::enums::ChannelParticipant {
            tl::types::ChannelParticipantAdmin {
                can_edit: true,
                is_self: false,
                user_id: 7,
                inviter_id: None,
                promoted_by: 1,
                date: 0,
                admin_rights: admin_rights(post),
                rank: None,
            }
            .into()
        };
        let role = |participant: &tl::enums::ChannelParticipant| member_of(participant).map(|member| member.role);
        assert_eq!(role(&admin(true)), Some(ChannelRole::Admin));
        assert_eq!(role(&admin(false)), Some(ChannelRole::Subscriber));
        let creator = tl::types::ChannelParticipantCreator {
            user_id: 1,
            admin_rights: admin_rights(true),
            rank: None,
        };
        assert_eq!(role(&creator.into()), Some(ChannelRole::Creator));
        let myself = tl::types::ChannelParticipantSelf {
            via_request: true,
            user_id: 7,
            inviter_id: 1,
            date: 0,
            subscription_until_date: None,
            rank: None,
        };
        assert_eq!(role(&myself.into()), Some(ChannelRole::Subscriber));
        let peer: tl::enums::Peer = tl::types::PeerUser { user_id: 7 }.into();
        let banned = tl::types::ChannelParticipantBanned {
            left: true,
            peer: peer.clone(),
            kicked_by: 1,
            date: 0,
            banned_rights: ban_rights(true, 0),
            rank: None,
        };
        assert_eq!(role(&banned.into()), None);
        let left: tl::enums::ChannelParticipant = tl::types::ChannelParticipantLeft { peer }.into();
        assert_eq!(role(&left), None);

        // Nobody else may be promoted: Telegram would add them.
        assert!(is_present(Ok(admin(false))).unwrap());
        assert!(!is_present(Ok(left)).unwrap());
        assert!(!is_present(Err(rpc_error(400, "USER_NOT_PARTICIPANT", None))).unwrap());
        assert!(is_present(Err(rpc_error(400, "CHANNEL_PRIVATE", None))).is_err());
    }

    #[test]
    fn a_link_of_a_joined_channel_names_it() {
        let already =
            |left: bool| -> tl::enums::ChatInvite { tl::types::ChatInviteAlready { chat: channel(left) }.into() };
        let info = join_link_info(&already(false));
        assert!(info.already_member && info.broadcast && info.request_needed);
        assert_eq!(info.channel_id, Some(-1_000_000_000_005));
        let info = join_link_info(&already(true));
        assert!(!info.already_member);
        assert_eq!(info.channel_id, None);
        let peek = tl::types::ChatInvitePeek {
            chat: channel(true),
            expires: 0,
        };
        assert!(!join_link_info(&peek.into()).request_needed);
    }

    #[test]
    fn refusals_are_told_apart() {
        let code = |error: MtprotoError| super::super::errors::to_domain_error(&error).code;
        for name in ["INVITE_HASH_EXPIRED", "INVITE_HASH_INVALID"] {
            assert!(is_dead_link(&rpc_error(400, name, None)));
            assert_eq!(code(link_error(rpc_error(400, name, None))), SPACE_INVITE_REVOKED);
        }
        assert_eq!(
            join_refusal(rpc_error(400, "INVITE_REQUEST_SENT", None)).unwrap(),
            JoinRequestResult::Requested
        );
        assert_eq!(
            join_refusal(rpc_error(400, "USER_ALREADY_PARTICIPANT", None)).unwrap(),
            JoinRequestResult::AlreadyMember
        );
        assert_eq!(
            code(join_refusal(rpc_error(400, "CHANNELS_TOO_MUCH", None)).unwrap_err()),
            "storage_unavailable"
        );
        for error in [
            rpc_error(400, "CHANNEL_PRIVATE", None),
            rpc_error(406, "CHANNEL_PRIVATE", None),
            rpc_error(400, "USER_NOT_PARTICIPANT", None),
        ] {
            assert!(done_when_gone(Err(error)).is_ok());
        }
        for error in [
            rpc_error(400, "USER_CREATOR", None),
            rpc_error(400, "CHANNEL_INVALID", None),
            rpc_error(420, "FLOOD_WAIT_5", None),
            MtprotoError::Timeout,
            storage_unavailable().into(),
            channel_not_listed().into(),
        ] {
            assert!(done_when_gone(Err(error)).is_err());
        }
        assert!(unless_not_modified(Err(rpc_error(400, "CHAT_NOT_MODIFIED", None))).is_ok());
        assert!(unless_not_modified(Err(rpc_error(400, "CHAT_ADMIN_REQUIRED", None))).is_err());
    }

    #[test]
    fn only_a_refusal_means_out_of_the_channel() {
        for name in ["CHANNEL_PRIVATE", "USER_NOT_PARTICIPANT"] {
            assert_eq!(role_of(Err(rpc_error(400, name, None))).unwrap(), ChannelRole::None);
        }
        let peer: tl::enums::Peer = tl::types::PeerUser { user_id: 7 }.into();
        let left = tl::types::ChannelParticipantLeft { peer };
        assert_eq!(role_of(Ok(left.into())).unwrap(), ChannelRole::None);

        let unlisted = located(None).unwrap_err();
        let wrong_hash = role_of(Err(rpc_error(400, "CHANNEL_INVALID", None))).unwrap_err();
        for error in [&unlisted, &wrong_hash] {
            assert!(matches!(error, MtprotoError::Domain(error) if error.code == CHANNEL_NOT_LISTED));
        }
        for error in [
            unlisted,
            storage_unavailable().into(),
            rpc_error(400, "CHAT_ADMIN_REQUIRED", None),
            MtprotoError::Timeout,
        ] {
            assert!(role_of(Err(error)).is_err());
        }
        assert!(located(Some(tl::enums::InputPeer::PeerSelf)).is_ok());
    }

    #[test]
    fn people_are_named_by_their_access_hash() {
        let peer: tl::enums::InputPeer = tl::types::InputPeerUser {
            user_id: 7,
            access_hash: 9,
        }
        .into();
        assert!(matches!(input_user(&peer), Ok(tl::enums::InputUser::User(user)) if user.access_hash == 9));
        assert!(matches!(
            input_user(&tl::enums::InputPeer::PeerSelf),
            Ok(tl::enums::InputUser::UserSelf)
        ));
        assert!(input_user(&tl::enums::InputPeer::Empty).is_err());
        assert_eq!(shown_photo(&user(7, "Marta", None, false)), None);
    }

    struct NoClients;

    #[async_trait]
    impl ClientFactory for NoClients {
        async fn create(&self, _session_string: &str) -> Result<MtprotoClient, DomainError> {
            Err(storage_unavailable())
        }
    }

    const CHANNEL: i64 = -1_000_000_000_005;

    fn channel_with(access_hash: i64) -> tl::enums::InputPeer {
        tl::types::InputPeerChannel {
            channel_id: 5,
            access_hash,
        }
        .into()
    }

    fn session_with(store: &Arc<InMemoryKeyStore>) -> MtprotoSession {
        let store: Arc<dyn KeyStorePort> = store.clone();
        MtprotoSession::new(Arc::new(NoClients), store, None, None)
    }

    fn offline_client() -> MtprotoClient {
        let options = ClientOptions {
            api_id: 42,
            api_hash: "0123abcd".to_string(),
            device_model: "Bento (a1b2c3)".to_string(),
            system_version: "Linux 6.8".to_string(),
            app_version: "0.1.0".to_string(),
            use_ipv6: false,
        };
        MtprotoClient::new("", options).unwrap()
    }

    /// Telegram as far as access hashes go: only 9 names the channel.
    async fn answer(peer: tl::enums::InputPeer) -> Result<i64, MtprotoError> {
        match peer {
            tl::enums::InputPeer::Channel(channel) if channel.access_hash == 9 => Ok(channel.access_hash),
            _ => Err(rpc_error(400, "CHANNEL_INVALID", None)),
        }
    }

    #[tokio::test]
    async fn a_refused_access_hash_is_learned_again() {
        let store = Arc::new(InMemoryKeyStore::default());
        store
            .put(TELEGRAM_SPACE_CHANNELS, br#"{"-1000000000005":3,"-1000000000006":4}"#)
            .await
            .unwrap();
        let session = session_with(&store);
        let client = offline_client();
        let stale = session.find_space_channel(&client, CHANNEL).await.unwrap().unwrap();
        assert_eq!(stale, channel_with(3));

        // A later answer of Telegram carried the channel.
        client.cache_entities(&[channel(false)], &[]);
        let answered = with_channel(&session, &client, CHANNEL, stale, answer).await;
        assert_eq!(answered.unwrap(), 9);

        // Both survive a restart, and the other channel kept its own.
        let restarted = session_with(&store);
        for (channel_id, hash) in [(CHANNEL, 9), (CHANNEL - 1, 4)] {
            let peer = restarted.find_space_channel(&client, channel_id).await.unwrap();
            let Some(tl::enums::InputPeer::Channel(found)) = peer else {
                panic!("a channel");
            };
            assert_eq!(found.access_hash, hash);
        }
        assert!(!client.is_connected());
    }

    #[tokio::test]
    async fn a_hash_nothing_replaced_does_not_walk_the_dialogs_each_time() {
        let session = session_with(&Arc::new(InMemoryKeyStore::default()));
        let client = offline_client();
        let refused = |hash| {
            let (session, client) = (&session, &client);
            async move {
                let result = with_channel(session, client, CHANNEL, channel_with(hash), answer).await;
                result.unwrap_err()
            }
        };
        // The walk that found nothing. Another one would fail here: this client is offline.
        session.note_refused(CHANNEL, &channel_with(3));
        assert!(refused(3).await.is("CHANNEL_INVALID"));
        // What Telegram says later is taken without waiting.
        client.cache_entities(&[channel(false)], &[]);
        let answered = with_channel(&session, &client, CHANNEL, channel_with(3), answer).await;
        assert_eq!(answered.unwrap(), 9);
        assert!(!client.is_connected());
    }

    #[tokio::test]
    async fn only_a_refused_hash_runs_the_request_again() {
        let session = session_with(&Arc::new(InMemoryKeyStore::default()));
        let client = offline_client();
        client.cache_entities(&[channel(false)], &[]);
        for name in ["CHANNEL_PRIVATE", "USER_NOT_PARTICIPANT", "CHAT_ADMIN_REQUIRED"] {
            let runs = AtomicUsize::new(0);
            let refused = with_channel(&session, &client, CHANNEL, channel_with(3), |_| async {
                runs.fetch_add(1, Ordering::SeqCst);
                Err::<(), _>(rpc_error(400, name, None))
            })
            .await;
            assert!(refused.unwrap_err().is(name));
            assert_eq!(runs.load(Ordering::SeqCst), 1);
        }
        // The new hash is refused too: once more and no further, and still not "gone".
        let runs = AtomicUsize::new(0);
        let refused = with_channel(&session, &client, CHANNEL, channel_with(3), |_| async {
            runs.fetch_add(1, Ordering::SeqCst);
            Err::<(), _>(rpc_error(400, "CHANNEL_INVALID", None))
        })
        .await;
        assert_eq!(runs.load(Ordering::SeqCst), 2);
        let error = done_when_gone(refused).unwrap_err();
        assert!(matches!(error, MtprotoError::Domain(error) if error.code == CHANNEL_NOT_LISTED));
    }
}
