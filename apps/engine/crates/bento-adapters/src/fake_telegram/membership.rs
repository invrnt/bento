//! Channel membership for the fake cloud: participants, admin rights, bans, leaving, deletion, invite links and
//! join requests. It is a second `impl` block of `FakeTelegramCloud`.
//!
//! Rules (mirroring Telegram broadcast channels): the creator can do everything and cannot leave (`USER_CREATOR`);
//! admins act within their rights and may only edit or ban admins they promoted; subscribers can read and react.
//! Invite links (`request_needed`, `expire_date`, `usage_limit`, `title`) are exported by accounts with `invite`;
//! an import either joins directly or records a join request and answers `INVITE_REQUEST_SENT`.

use std::collections::HashSet;

use base64::Engine as _;
use chrono::{DateTime, Duration, Utc};
use serde_json::{Map, Value};

use bento_domain::errors::DomainError;
use bento_domain::telegram::TelegramChatKind;

use super::chatstate::{
    self, Payload, array, array_mut, date_of, isoformat, json_int, json_opt_int, json_opt_str, member_record, object,
    object_mut,
};
use super::cloud::{ExportInviteOptions, FakeTelegramCloud, accounts, actor_of};
use super::model::{
    CHANNEL_PRIVATE, CHAT_ADMIN_REQUIRED, CHAT_TYPE_INVALID, ChatRole, FakeAdminRights, FakeChat, FakeInvite,
    FakeInviteCheck, FakeInviteImporter, FakeParticipant, HIDE_REQUESTER_MISSING, INVITE_HASH_EXPIRED,
    INVITE_HASH_INVALID, INVITE_REQUEST_SENT, RIGHT_FORBIDDEN, USER_ADMIN_INVALID, USER_ALREADY_PARTICIPANT,
    USER_CREATOR, USER_ID_INVALID, USER_KICKED, USER_NOT_PARTICIPANT, missing_remote, telegram_error, truthy,
};

impl FakeTelegramCloud {
    // Participants and rights

    /// `channels.getParticipants`: admins (and the creator) of a broadcast channel only.
    pub fn participants(&self, chat_id: i64, actor: Option<i64>) -> Result<Vec<FakeParticipant>, DomainError> {
        let viewer = actor_of(actor);
        let payload = self.visible_payload(chat_id, viewer)?;
        if chatstate::is_broadcast(&payload) && chatstate::rights_of(&payload, viewer).is_none() {
            return Err(telegram_error(CHAT_ADMIN_REQUIRED));
        }
        let contacts = self.contacts_of(viewer)?;
        let mut rows: Vec<FakeParticipant> = object(&payload, "members")
            .into_iter()
            .flat_map(|members| members.keys())
            .filter_map(|key| key.parse::<i64>().ok())
            .filter_map(|user_id| participant(&payload, user_id, &contacts))
            .collect();
        rows.sort_by(|left, right| (left.date, left.user_id).cmp(&(right.date, right.user_id)));
        Ok(rows)
    }

    /// `channels.inviteToChannel`: needs `invite`; the people join as subscribers.
    pub fn invite_to_channel(
        &self,
        chat_id: i64,
        user_ids: &[i64],
        actor: Option<i64>,
    ) -> Result<FakeChat, DomainError> {
        let viewer = actor_of(actor);
        let _lock = self.locked()?;
        let mut payload = self.group_or_channel(chat_id, viewer)?;
        if !chatstate::can_invite(&payload, viewer) {
            return Err(telegram_error(CHAT_ADMIN_REQUIRED));
        }
        let now = isoformat(&self.now());
        for user_id in user_ids {
            self.require_account(*user_id)?;
            if chatstate::is_banned(&payload, *user_id, self.now()) {
                return Err(telegram_error(USER_KICKED));
            }
            if chatstate::member(&payload, *user_id).is_none() {
                object_mut(&mut payload, "requests").remove(&user_id.to_string());
                object_mut(&mut payload, "members").insert(
                    user_id.to_string(),
                    Value::Object(member_record(ChatRole::Subscriber, &now, None, Some(viewer), None)),
                );
            }
        }
        self.write_chat(&payload)?;
        Ok(chatstate::chat_view(&payload, viewer))
    }

    /// `channels.editAdmin`: promote a participant, change its rights, or demote it (None / no rights). As Telegram may,
    /// it adds whoever it promotes that is not in the chat, unless they are banned.
    ///
    /// Needs the creator or `add_admins`; an admin grants only rights it has and edits only admins it promoted.
    pub fn edit_admin(
        &self,
        chat_id: i64,
        user_id: i64,
        rights: Option<&FakeAdminRights>,
        actor: Option<i64>,
    ) -> Result<FakeParticipant, DomainError> {
        let viewer = actor_of(actor);
        let _lock = self.locked()?;
        let mut payload = self.group_or_channel(chat_id, viewer)?;
        let own = match chatstate::rights_of(&payload, viewer) {
            Some(own) if own.add_admins => own,
            _ => return Err(telegram_error(CHAT_ADMIN_REQUIRED)),
        };
        let target = chatstate::member(&payload, user_id);
        let joins = target.is_none();
        let target_role = target
            .and_then(|target| target.get("role"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let promoted_by = target.and_then(|target| json_opt_int(target.get("promoted_by")));
        if joins {
            if !rights.is_some_and(|rights| rights.any()) {
                return Err(telegram_error(USER_NOT_PARTICIPANT));
            }
            self.require_account(user_id)?;
            if chatstate::is_banned(&payload, user_id, self.now()) {
                return Err(telegram_error(USER_KICKED));
            }
            if !chatstate::can_invite(&payload, viewer) {
                return Err(telegram_error(CHAT_ADMIN_REQUIRED));
            }
        }
        if target_role == ChatRole::Creator.as_str() {
            return Err(telegram_error(USER_CREATOR));
        }
        let is_creator = chatstate::role_of(&payload, viewer) == Some(ChatRole::Creator);
        if !is_creator {
            if target_role == ChatRole::Admin.as_str() && promoted_by != Some(viewer) {
                return Err(telegram_error(CHAT_ADMIN_REQUIRED));
            }
            if rights.is_some_and(|rights| !own.covers(rights)) {
                return Err(telegram_error(RIGHT_FORBIDDEN));
            }
        }
        if joins {
            let now = isoformat(&self.now());
            object_mut(&mut payload, "requests").remove(&user_id.to_string());
            object_mut(&mut payload, "members").insert(
                user_id.to_string(),
                Value::Object(member_record(ChatRole::Subscriber, &now, None, Some(viewer), None)),
            );
        }
        if let Some(Value::Object(target)) = object_mut(&mut payload, "members").get_mut(&user_id.to_string()) {
            match rights.filter(|rights| rights.any()) {
                None => {
                    target.insert("role".to_owned(), Value::from(ChatRole::Subscriber.as_str()));
                    target.insert("rights".to_owned(), Value::Null);
                    target.insert("promoted_by".to_owned(), Value::Null);
                }
                Some(rights) => {
                    target.insert("role".to_owned(), Value::from(ChatRole::Admin.as_str()));
                    target.insert("rights".to_owned(), Value::Object(rights.to_json()));
                    target.insert("promoted_by".to_owned(), Value::from(viewer));
                }
            }
        }
        self.write_chat(&payload)?;
        let contacts = self.contacts_of(viewer)?;
        participant(&payload, user_id, &contacts).ok_or_else(|| telegram_error(USER_NOT_PARTICIPANT))
    }

    /// `channels.editBanned`: with `view_messages` remove and ban the account until `until` (`None`, less than 30
    /// seconds or more than 366 days: for good); without, lift the ban.
    pub fn edit_banned(
        &self,
        chat_id: i64,
        user_id: i64,
        view_messages: bool,
        until: Option<DateTime<Utc>>,
        actor: Option<i64>,
    ) -> Result<(), DomainError> {
        let viewer = actor_of(actor);
        let _lock = self.locked()?;
        let mut state = self.read_cloud()?;
        let mut payload = self.group_or_channel(chat_id, viewer)?;
        if !chatstate::has_right(&payload, viewer, "ban") {
            return Err(telegram_error(CHAT_ADMIN_REQUIRED));
        }
        let target_role = chatstate::role_of(&payload, user_id);
        if user_id == viewer || target_role == Some(ChatRole::Creator) {
            return Err(telegram_error(USER_ADMIN_INVALID));
        }
        let is_creator = chatstate::role_of(&payload, viewer) == Some(ChatRole::Creator);
        let promoted_by =
            chatstate::member(&payload, user_id).and_then(|target| json_opt_int(target.get("promoted_by")));
        if target_role == Some(ChatRole::Admin) && !is_creator && promoted_by != Some(viewer) {
            return Err(telegram_error(USER_ADMIN_INVALID));
        }
        let key = user_id.to_string();
        if view_messages {
            self.require_account(user_id)?;
            object_mut(&mut payload, "members").remove(&key);
            object_mut(&mut payload, "requests").remove(&key);
            object_mut(&mut payload, "views").remove(&key);
            let mut ban = Map::new();
            ban.insert("date".to_owned(), Value::from(isoformat(&self.now())));
            ban.insert("by".to_owned(), Value::from(viewer));
            let ahead = until.map(|until| until - self.now());
            if let Some(until) = until
                && ahead.is_some_and(|ahead| ahead >= Duration::seconds(30) && ahead <= Duration::days(366))
            {
                ban.insert("until".to_owned(), Value::from(isoformat(&until)));
            }
            object_mut(&mut payload, "banned").insert(key, Value::Object(ban));
            if drop_from_folders(&mut state, chat_id, &[user_id]) {
                self.write_cloud(&state)?;
            }
        } else {
            object_mut(&mut payload, "banned").remove(&key);
        }
        self.write_chat(&payload)
    }

    /// `channels.leaveChannel`. The creator cannot leave (`USER_CREATOR`); it deletes the channel instead.
    pub fn leave_channel(&self, chat_id: i64, actor: Option<i64>) -> Result<(), DomainError> {
        let viewer = actor_of(actor);
        let _lock = self.locked()?;
        let mut state = self.read_cloud()?;
        let mut payload = self.read_chat_payload(chat_id, viewer)?.ok_or_else(missing_remote)?;
        let banned = chatstate::is_banned(&payload, viewer, self.now());
        if chatstate::is_deleted(&payload) || banned {
            return Err(telegram_error(CHANNEL_PRIVATE));
        }
        match chatstate::role_of(&payload, viewer) {
            None => return Err(telegram_error(USER_NOT_PARTICIPANT)),
            Some(ChatRole::Creator) => return Err(telegram_error(USER_CREATOR)),
            Some(_) => {}
        }
        object_mut(&mut payload, "members").remove(&viewer.to_string());
        object_mut(&mut payload, "views").remove(&viewer.to_string());
        self.write_chat(&payload)?;
        if drop_from_folders(&mut state, chat_id, &[viewer]) {
            self.write_cloud(&state)?;
        }
        Ok(())
    }

    /// `channels.deleteChannel` by the creator: history and documents go; everyone gets `CHANNEL_PRIVATE`.
    pub fn delete_channel(&self, chat_id: i64, actor: Option<i64>) -> Result<(), DomainError> {
        let viewer = actor_of(actor);
        {
            let _lock = self.locked()?;
            let mut state = self.read_cloud()?;
            let mut payload = self.visible_payload(chat_id, viewer)?;
            if chatstate::chat_kind(&payload) != TelegramChatKind::Channel {
                return Err(telegram_error(CHAT_TYPE_INVALID));
            }
            if chatstate::role_of(&payload, viewer) != Some(ChatRole::Creator) {
                return Err(telegram_error(CHAT_ADMIN_REQUIRED));
            }
            let former: Vec<i64> = object(&payload, "members")
                .into_iter()
                .flat_map(|members| members.keys())
                .filter_map(|key| key.parse().ok())
                .collect();
            let hashes: Vec<String> = object(&payload, "invites")
                .into_iter()
                .flat_map(|invites| invites.keys().cloned())
                .collect();
            let index = object_mut(&mut state, "invites");
            for invite_hash in hashes {
                index.remove(&invite_hash);
            }
            payload.insert("deleted".to_owned(), Value::Bool(true));
            payload.insert("messages".to_owned(), Value::Array(Vec::new()));
            payload.insert("pinned_message_id".to_owned(), Value::Null);
            payload.insert("requests".to_owned(), Value::Object(Map::new()));
            payload.insert("views".to_owned(), Value::Object(Map::new()));
            payload.insert("invites".to_owned(), Value::Object(Map::new()));
            drop_from_folders(&mut state, chat_id, &former);
            self.write_chat(&payload)?;
            self.write_cloud(&state)?;
        }
        self.remove_documents(chat_id);
        Ok(())
    }

    // Invite links

    /// `messages.exportChatInvite`: needs `invite` (the creator has it).
    pub fn export_chat_invite(
        &self,
        chat_id: i64,
        options: &ExportInviteOptions,
        actor: Option<i64>,
    ) -> Result<FakeInvite, DomainError> {
        let viewer = actor_of(actor);
        let _lock = self.locked()?;
        let mut state = self.read_cloud()?;
        let mut payload = self.group_or_channel(chat_id, viewer)?;
        if !chatstate::can_invite(&payload, viewer) {
            return Err(telegram_error(CHAT_ADMIN_REQUIRED));
        }
        let invite_hash = token_urlsafe(12);
        let mut record = Map::new();
        record.insert("admin_id".to_owned(), Value::from(viewer));
        record.insert("date".to_owned(), Value::from(isoformat(&self.now())));
        record.insert(
            "title".to_owned(),
            options.title.clone().map(Value::from).unwrap_or(Value::Null),
        );
        record.insert("request_needed".to_owned(), Value::Bool(options.request_needed));
        record.insert(
            "expire_date".to_owned(),
            options
                .expire_date
                .map(|date| Value::from(isoformat(&date)))
                .unwrap_or(Value::Null),
        );
        record.insert(
            "usage_limit".to_owned(),
            options
                .usage_limit
                .filter(|limit| *limit != 0)
                .map(Value::from)
                .unwrap_or(Value::Null),
        );
        record.insert("usage".to_owned(), Value::from(0));
        record.insert("revoked".to_owned(), Value::Bool(false));
        object_mut(&mut payload, "invites").insert(invite_hash.clone(), Value::Object(record));
        object_mut(&mut state, "invites").insert(invite_hash.clone(), Value::from(chat_id));
        self.write_chat(&payload)?;
        self.write_cloud(&state)?;
        invite(&payload, &invite_hash).ok_or_else(|| telegram_error(INVITE_HASH_INVALID))
    }

    /// `messages.editExportedChatInvite(revoked=True)`: the creator, or the admin who made the link.
    pub fn revoke_chat_invite(
        &self,
        chat_id: i64,
        invite_hash: &str,
        actor: Option<i64>,
    ) -> Result<FakeInvite, DomainError> {
        let viewer = actor_of(actor);
        let _lock = self.locked()?;
        let mut payload = self.group_or_channel(chat_id, viewer)?;
        let Some(record) = object(&payload, "invites")
            .and_then(|invites| invites.get(invite_hash))
            .and_then(Value::as_object)
        else {
            return Err(telegram_error(INVITE_HASH_INVALID));
        };
        let is_creator = chatstate::role_of(&payload, viewer) == Some(ChatRole::Creator);
        let made_it = record.get("admin_id").map(json_int) == Some(viewer);
        if !is_creator && !(made_it && chatstate::can_invite(&payload, viewer)) {
            return Err(telegram_error(CHAT_ADMIN_REQUIRED));
        }
        if let Some(Value::Object(record)) = object_mut(&mut payload, "invites").get_mut(invite_hash) {
            record.insert("revoked".to_owned(), Value::Bool(true));
        }
        self.write_chat(&payload)?;
        invite(&payload, invite_hash).ok_or_else(|| telegram_error(INVITE_HASH_INVALID))
    }

    /// `messages.getExportedChatInvites`: the creator sees every link, an admin its own.
    pub fn chat_invites(
        &self,
        chat_id: i64,
        revoked: bool,
        actor: Option<i64>,
    ) -> Result<Vec<FakeInvite>, DomainError> {
        let viewer = actor_of(actor);
        let payload = self.group_or_channel(chat_id, viewer)?;
        if !chatstate::can_invite(&payload, viewer) {
            return Err(telegram_error(CHAT_ADMIN_REQUIRED));
        }
        let is_creator = chatstate::role_of(&payload, viewer) == Some(ChatRole::Creator);
        Ok(object(&payload, "invites")
            .into_iter()
            .flatten()
            .filter(|(_, record)| {
                record.get("revoked").is_some_and(truthy) == revoked
                    && (is_creator || record.get("admin_id").map(json_int) == Some(viewer))
            })
            .filter_map(|(invite_hash, _)| invite(&payload, invite_hash))
            .collect())
    }

    /// `messages.checkChatInvite`, usable before joining. A revoked hash resolves for no one, members included.
    pub fn check_chat_invite(&self, invite_hash: &str, actor: Option<i64>) -> Result<FakeInviteCheck, DomainError> {
        let viewer = actor_of(actor);
        let payload = self.invite_target(invite_hash)?;
        let record = invite_record(&payload, invite_hash)?;
        let revoked = record.get("revoked").is_some_and(truthy);
        let title = chatstate::json_str(payload.get("title"));
        let about = chatstate::json_str(payload.get("about"));
        let participants_count = object(&payload, "members")
            .map(|members| members.len() as i64)
            .unwrap_or(0);
        if !revoked && chatstate::member(&payload, viewer).is_some() {
            return Ok(FakeInviteCheck {
                already_member: true,
                title,
                about,
                broadcast: chatstate::is_broadcast(&payload),
                request_needed: false,
                participants_count,
                chat_id: Some(payload.get("id").map(json_int).unwrap_or(0)),
            });
        }
        self.require_usable(record)?;
        Ok(FakeInviteCheck {
            already_member: false,
            title,
            about,
            broadcast: chatstate::is_broadcast(&payload),
            request_needed: record.get("request_needed").is_some_and(truthy),
            participants_count,
            chat_id: None,
        })
    }

    /// `messages.importChatInvite`: joins, or files a join request and fails with `INVITE_REQUEST_SENT`.
    pub fn import_chat_invite(&self, invite_hash: &str, actor: Option<i64>) -> Result<FakeChat, DomainError> {
        let viewer = actor_of(actor);
        let _lock = self.locked()?;
        let mut payload = self.invite_target(invite_hash)?;
        if chatstate::member(&payload, viewer).is_some() {
            return Err(telegram_error(USER_ALREADY_PARTICIPANT));
        }
        if chatstate::is_banned(&payload, viewer, self.now()) {
            return Err(telegram_error(CHANNEL_PRIVATE));
        }
        let record = invite_record(&payload, invite_hash)?;
        self.require_usable(record)?;
        let request_needed = record.get("request_needed").is_some_and(truthy);
        let now = isoformat(&self.now());
        if request_needed {
            object_mut(&mut payload, "requests")
                .entry(viewer.to_string())
                .or_insert_with(|| {
                    let mut request = Map::new();
                    request.insert("date".to_owned(), Value::from(now.clone()));
                    request.insert("invite_hash".to_owned(), Value::from(invite_hash));
                    request.insert("about".to_owned(), Value::Null);
                    Value::Object(request)
                });
            self.write_chat(&payload)?;
            return Err(telegram_error(INVITE_REQUEST_SENT));
        }
        self.admit(&mut payload, viewer, Some(invite_hash), None);
        self.write_chat(&payload)?;
        Ok(chatstate::chat_view(&payload, viewer))
    }

    // Join requests

    /// `messages.getChatInviteImporters`: pending join requests (`requested`) or who joined through links.
    ///
    /// Newest first; `contact` says whether the account is one of `actor`'s contacts. Needs `invite`.
    pub fn invite_importers(
        &self,
        chat_id: i64,
        requested: bool,
        invite_hash: Option<&str>,
        actor: Option<i64>,
    ) -> Result<Vec<FakeInviteImporter>, DomainError> {
        let viewer = actor_of(actor);
        let payload = self.group_or_channel(chat_id, viewer)?;
        if !chatstate::can_invite(&payload, viewer) {
            return Err(telegram_error(CHAT_ADMIN_REQUIRED));
        }
        let contacts = self.contacts_of(viewer)?;
        let mut rows: Vec<FakeInviteImporter> = if requested {
            object(&payload, "requests")
                .into_iter()
                .flatten()
                .map(|(key, item)| {
                    let user_id = key.parse().unwrap_or(0);
                    FakeInviteImporter {
                        user_id,
                        date: date_of(item.get("date")),
                        requested: true,
                        invite_hash: json_opt_str(item.get("invite_hash")),
                        approved_by: None,
                        contact: contacts.contains(&user_id),
                        about: json_opt_str(item.get("about")),
                    }
                })
                .collect()
        } else {
            array(&payload, "importers")
                .iter()
                .map(|item| {
                    let user_id = item.get("user_id").map(json_int).unwrap_or(0);
                    FakeInviteImporter {
                        user_id,
                        date: date_of(item.get("date")),
                        requested: false,
                        invite_hash: json_opt_str(item.get("invite_hash")),
                        approved_by: json_opt_int(item.get("approved_by")),
                        contact: contacts.contains(&user_id),
                        about: None,
                    }
                })
                .collect()
        };
        if let Some(invite_hash) = invite_hash {
            rows.retain(|row| row.invite_hash.as_deref() == Some(invite_hash));
        }
        rows.sort_by(|left, right| (right.date, right.user_id).cmp(&(left.date, left.user_id)));
        Ok(rows)
    }

    pub fn join_requests(
        &self,
        chat_id: i64,
        invite_hash: Option<&str>,
        actor: Option<i64>,
    ) -> Result<Vec<FakeInviteImporter>, DomainError> {
        self.invite_importers(chat_id, true, invite_hash, actor)
    }

    /// `messages.hideChatJoinRequest`: approve (the account joins as subscriber) or dismiss.
    pub fn hide_join_request(
        &self,
        chat_id: i64,
        user_id: i64,
        approved: bool,
        actor: Option<i64>,
    ) -> Result<(), DomainError> {
        let viewer = actor_of(actor);
        let _lock = self.locked()?;
        let mut payload = self.group_or_channel(chat_id, viewer)?;
        if !chatstate::can_invite(&payload, viewer) {
            return Err(telegram_error(CHAT_ADMIN_REQUIRED));
        }
        let Some(request) = object_mut(&mut payload, "requests").remove(&user_id.to_string()) else {
            return Err(telegram_error(HIDE_REQUESTER_MISSING));
        };
        if approved {
            let invite_hash = json_opt_str(request.get("invite_hash"));
            self.admit(&mut payload, user_id, invite_hash.as_deref(), Some(viewer));
        }
        self.write_chat(&payload)
    }

    // Helpers

    fn group_or_channel(&self, chat_id: i64, viewer: i64) -> Result<Payload, DomainError> {
        let payload = self.visible_payload(chat_id, viewer)?;
        match chatstate::chat_kind(&payload) {
            TelegramChatKind::Channel | TelegramChatKind::Group => Ok(payload),
            _ => Err(telegram_error(CHAT_TYPE_INVALID)),
        }
    }

    fn invite_target(&self, invite_hash: &str) -> Result<Payload, DomainError> {
        let state = self.read_cloud()?;
        let Some(chat_id) = object(&state, "invites").and_then(|index| json_opt_int(index.get(invite_hash))) else {
            return Err(telegram_error(INVITE_HASH_INVALID));
        };
        match self.read_chat_payload(chat_id, actor_of(None))? {
            Some(payload)
                if !chatstate::is_deleted(&payload)
                    && object(&payload, "invites").is_some_and(|invites| invites.contains_key(invite_hash)) =>
            {
                Ok(payload)
            }
            _ => Err(telegram_error(INVITE_HASH_EXPIRED)),
        }
    }

    fn require_usable(&self, record: &Map<String, Value>) -> Result<(), DomainError> {
        let expired = match record.get("expire_date") {
            Some(Value::String(date)) => chatstate::parse_date(date) <= self.now(),
            _ => false,
        };
        let exhausted = json_opt_int(record.get("usage_limit"))
            .is_some_and(|limit| record.get("usage").map(json_int).unwrap_or(0) >= limit);
        if record.get("revoked").is_some_and(truthy) || expired || exhausted {
            return Err(telegram_error(INVITE_HASH_EXPIRED));
        }
        Ok(())
    }

    fn admit(&self, payload: &mut Payload, user_id: i64, invite_hash: Option<&str>, approved_by: Option<i64>) {
        let now = isoformat(&self.now());
        if chatstate::member(payload, user_id).is_none() {
            object_mut(payload, "members").insert(
                user_id.to_string(),
                Value::Object(member_record(ChatRole::Subscriber, &now, None, None, None)),
            );
        }
        if let Some(Value::Object(record)) = object_mut(payload, "invites").get_mut(invite_hash.unwrap_or("")) {
            let usage = record.get("usage").map(json_int).unwrap_or(0);
            record.insert("usage".to_owned(), Value::from(usage + 1));
        }
        let mut importer = Map::new();
        importer.insert("user_id".to_owned(), Value::from(user_id));
        importer.insert("date".to_owned(), Value::from(now));
        importer.insert(
            "invite_hash".to_owned(),
            invite_hash.map(Value::from).unwrap_or(Value::Null),
        );
        importer.insert(
            "approved_by".to_owned(),
            approved_by.map(Value::from).unwrap_or(Value::Null),
        );
        array_mut(payload, "importers").push(Value::Object(importer));
    }

    fn require_account(&self, user_id: i64) -> Result<(), DomainError> {
        let state = self.read_cloud()?;
        if accounts(&state).is_some_and(|records| records.contains_key(&user_id.to_string())) {
            Ok(())
        } else {
            Err(telegram_error(USER_ID_INVALID))
        }
    }

    fn contacts_of(&self, user_id: i64) -> Result<HashSet<i64>, DomainError> {
        let state = self.read_cloud()?;
        Ok(accounts(&state)
            .and_then(|records| records.get(&user_id.to_string()))
            .and_then(|record| record.get("contacts"))
            .and_then(Value::as_array)
            .map(|items| items.iter().map(json_int).collect())
            .unwrap_or_default())
    }
}

fn drop_from_folders(state: &mut Map<String, Value>, chat_id: i64, user_ids: &[i64]) -> bool {
    let mut changed = false;
    for user_id in user_ids {
        let Some(Value::Object(record)) = object_mut(state, "accounts").get_mut(&user_id.to_string()) else {
            continue;
        };
        let Some(Value::Object(folders)) = record.get_mut("folders") else {
            continue;
        };
        for members in folders.values_mut() {
            if let Value::Array(members) = members
                && let Some(index) = members.iter().position(|item| json_int(item) == chat_id)
            {
                members.remove(index);
                changed = true;
            }
        }
    }
    changed
}

fn invite_record<'a>(payload: &'a Payload, invite_hash: &str) -> Result<&'a Map<String, Value>, DomainError> {
    object(payload, "invites")
        .and_then(|invites| invites.get(invite_hash))
        .and_then(Value::as_object)
        .ok_or_else(|| telegram_error(INVITE_HASH_EXPIRED))
}

fn participant(payload: &Payload, user_id: i64, contacts: &HashSet<i64>) -> Option<FakeParticipant> {
    let record = chatstate::member(payload, user_id)?;
    let role: ChatRole = record.get("role").and_then(Value::as_str)?.parse().ok()?;
    Some(FakeParticipant {
        user_id,
        role,
        date: date_of(record.get("date")),
        admin_rights: if role != ChatRole::Subscriber {
            chatstate::rights_of(payload, user_id)
        } else {
            None
        },
        inviter_id: json_opt_int(record.get("inviter_id")),
        promoted_by: json_opt_int(record.get("promoted_by")),
        contact: contacts.contains(&user_id),
    })
}

fn invite(payload: &Payload, invite_hash: &str) -> Option<FakeInvite> {
    let record = object(payload, "invites")?.get(invite_hash)?.as_object()?;
    let requested = object(payload, "requests")
        .into_iter()
        .flat_map(|requests| requests.values())
        .filter(|item| item.get("invite_hash").and_then(Value::as_str) == Some(invite_hash))
        .count() as i64;
    Some(FakeInvite {
        hash: invite_hash.to_owned(),
        chat_id: payload.get("id").map(json_int).unwrap_or(0),
        admin_id: record.get("admin_id").map(json_int).unwrap_or(0),
        date: date_of(record.get("date")),
        title: json_opt_str(record.get("title")),
        request_needed: record.get("request_needed").is_some_and(truthy),
        expire_date: match record.get("expire_date") {
            Some(Value::String(date)) if !date.is_empty() => Some(chatstate::parse_date(date)),
            _ => None,
        },
        usage_limit: json_opt_int(record.get("usage_limit")),
        usage: record.get("usage").map(json_int).unwrap_or(0),
        requested,
        revoked: record.get("revoked").is_some_and(truthy),
    })
}

/// `secrets.token_urlsafe(nbytes)`.
fn token_urlsafe(nbytes: usize) -> String {
    let mut bytes = vec![0_u8; nbytes];
    rand::fill(&mut bytes[..]);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

#[cfg(test)]
mod tests {
    use super::super::cloud::tests::{ANA, BETO, CARLOS, DANI, ManualClock, cloud_at, note, reason, text};
    use super::super::cloud::{FakeCloud, PostMessageOptions};
    use super::super::model::{
        CHAT_WRITE_FORBIDDEN, DocumentUpload, MESSAGE_AUTHOR_REQUIRED, MESSAGE_DELETE_FORBIDDEN,
    };
    use super::*;

    fn post() -> FakeAdminRights {
        FakeAdminRights {
            post: true,
            ..FakeAdminRights::default()
        }
    }

    /// A broadcast channel Ana creates, with `members` invited as subscribers.
    fn make_channel(cloud: &FakeTelegramCloud, members: &[i64]) -> i64 {
        let chat = cloud
            .create_channel("Bóveda familiar", "Fotos de la familia", true, None)
            .unwrap();
        if !members.is_empty() {
            cloud.invite_to_channel(chat.id, members, None).unwrap();
        }
        chat.id
    }

    fn dialog_ids(cloud: &FakeTelegramCloud, actor: i64) -> HashSet<i64> {
        cloud
            .dialogs(Some(actor))
            .unwrap()
            .into_iter()
            .map(|chat| chat.id)
            .collect()
    }

    fn expect_reason<T: std::fmt::Debug>(result: Result<T, DomainError>, code: &str) {
        let error = result.unwrap_err();
        assert_eq!(reason(&error), Some(code), "{error:?}");
    }

    #[derive(Clone, Copy)]
    enum Operation {
        Post,
        PostDocument,
        PostPinned,
        Pin,
        EditOthers,
        DeleteOthers,
        React,
    }

    const OPERATIONS: [Operation; 7] = [
        Operation::Post,
        Operation::PostDocument,
        Operation::PostPinned,
        Operation::Pin,
        Operation::EditOthers,
        Operation::DeleteOthers,
        Operation::React,
    ];

    fn run_operation(
        cloud: &FakeTelegramCloud,
        chat_id: i64,
        operation: Operation,
        actor: i64,
        target: i64,
    ) -> Result<(), DomainError> {
        let actor = Some(actor);
        match operation {
            Operation::Post => cloud.post_message(chat_id, &text("Nuevo"), actor).map(drop),
            Operation::PostDocument => cloud.post_message(chat_id, &note("nota.txt"), actor).map(drop),
            Operation::PostPinned => cloud
                .post_message(
                    chat_id,
                    &PostMessageOptions {
                        pin: true,
                        ..text("Fijado")
                    },
                    actor,
                )
                .map(drop),
            Operation::Pin => cloud.pin_message(chat_id, Some(target), actor),
            Operation::EditOthers => cloud
                .edit_message(chat_id, target, Some("Editado"), None, actor)
                .map(drop),
            Operation::DeleteOthers => cloud.delete_messages(chat_id, &[target], actor).map(drop),
            Operation::React => cloud.set_reaction(chat_id, target, "👍", actor),
        }
    }

    fn expected(role: &str, operation: Operation) -> Option<&'static str> {
        use Operation::*;
        match (role, operation) {
            ("subscriber", Post | PostDocument | PostPinned) => Some(CHAT_WRITE_FORBIDDEN),
            ("subscriber", Pin) => Some(CHAT_ADMIN_REQUIRED),
            ("subscriber", EditOthers) => Some(MESSAGE_AUTHOR_REQUIRED),
            ("subscriber", DeleteOthers) => Some(MESSAGE_DELETE_FORBIDDEN),
            ("post", PostPinned | Pin) => Some(CHAT_ADMIN_REQUIRED),
            ("post", EditOthers) => Some(MESSAGE_AUTHOR_REQUIRED),
            ("post", DeleteOthers) => Some(MESSAGE_DELETE_FORBIDDEN),
            ("edit", Post | PostDocument | PostPinned) => Some(CHAT_WRITE_FORBIDDEN),
            ("edit", DeleteOthers) => Some(MESSAGE_DELETE_FORBIDDEN),
            ("delete", Post | PostDocument | PostPinned) => Some(CHAT_WRITE_FORBIDDEN),
            ("delete", Pin) => Some(CHAT_ADMIN_REQUIRED),
            ("delete", EditOthers) => Some(MESSAGE_AUTHOR_REQUIRED),
            ("post+edit", DeleteOthers) => Some(MESSAGE_DELETE_FORBIDDEN),
            _ => None,
        }
    }

    fn role_rights(role: &str) -> Option<FakeAdminRights> {
        let none = FakeAdminRights::default();
        match role {
            "post" => Some(post()),
            "edit" => Some(FakeAdminRights { edit: true, ..none }),
            "delete" => Some(FakeAdminRights { delete: true, ..none }),
            "post+edit" => Some(FakeAdminRights {
                post: true,
                edit: true,
                ..none
            }),
            _ => None,
        }
    }

    #[test]
    fn channel_permission_matrix() {
        for role in ["subscriber", "post", "edit", "delete", "post+edit", "creator"] {
            for operation in OPERATIONS {
                let directory = tempfile::tempdir().unwrap();
                let (cloud, _) = cloud_at(directory.path());
                let chat_id = make_channel(&cloud, &[CARLOS, BETO]);
                cloud.edit_admin(chat_id, BETO, Some(&post()), None).unwrap();
                let ana_message = cloud.post_message(chat_id, &text("De Ana"), None).unwrap().id;
                let beto_message = cloud.post_message(chat_id, &text("De Beto"), Some(BETO)).unwrap().id;
                if let Some(rights) = role_rights(role) {
                    cloud.edit_admin(chat_id, CARLOS, Some(&rights), None).unwrap();
                }
                let (actor, target) = if role == "creator" {
                    (ANA, beto_message)
                } else {
                    (CARLOS, ana_message)
                };
                let before = cloud.read_chat(chat_id, None).unwrap();
                let result = run_operation(&cloud, chat_id, operation, actor, target);
                match expected(role, operation) {
                    Some(code) => {
                        expect_reason(result, code);
                        assert_eq!(cloud.read_chat(chat_id, None).unwrap(), before);
                    }
                    None => {
                        result.unwrap();
                        let (chat, messages) = cloud.read_chat(chat_id, None).unwrap();
                        match operation {
                            Operation::Post | Operation::PostDocument | Operation::PostPinned => {
                                let posted = messages.last().unwrap();
                                assert_eq!(posted.id, before.0.last_message_id + 1);
                                assert_eq!(posted.from_id, Some(actor));
                                assert_eq!(posted.media.is_some(), matches!(operation, Operation::PostDocument));
                                let pinned = matches!(operation, Operation::PostPinned).then_some(posted.id);
                                assert_eq!(chat.pinned_message_id, pinned);
                            }
                            Operation::Pin => assert_eq!(chat.pinned_message_id, Some(target)),
                            Operation::EditOthers => {
                                let edited = cloud.message(chat_id, target, None).unwrap().unwrap();
                                assert_eq!(edited.text.as_deref(), Some("Editado"));
                                assert!(edited.edit_date.is_some());
                                assert_ne!(edited.from_id, Some(actor));
                            }
                            Operation::DeleteOthers => assert!(cloud.message(chat_id, target, None).unwrap().is_none()),
                            Operation::React => {
                                let reacted = cloud.message(chat_id, target, None).unwrap().unwrap();
                                assert!(reacted.user_reactions.contains(&(actor, "👍".to_owned())));
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn admin_with_post_manages_only_its_own_messages() {
        let directory = tempfile::tempdir().unwrap();
        let (cloud, _) = cloud_at(directory.path());
        let chat_id = make_channel(&cloud, &[CARLOS]);
        cloud.edit_admin(chat_id, CARLOS, Some(&post()), None).unwrap();
        let ana_message = cloud.post_message(chat_id, &text("De Ana"), None).unwrap();
        let document = cloud.post_message(chat_id, &note("factura.pdf"), Some(CARLOS)).unwrap();
        let hello = cloud.post_message(chat_id, &text("Hola"), Some(CARLOS)).unwrap();
        let edited = cloud
            .edit_message(chat_id, hello.id, Some("Hola de nuevo"), None, Some(CARLOS))
            .unwrap();
        assert_eq!(ana_message.from_id, Some(ANA));
        assert_eq!(document.media.as_ref().unwrap().filename, "factura.pdf");
        let path = cloud.document_path(chat_id, document.id, Some(CARLOS)).unwrap();
        assert_eq!(std::fs::read(path).unwrap(), b"contenido cifrado");
        assert_eq!(edited.text.as_deref(), Some("Hola de nuevo"));
        expect_reason(
            cloud.edit_message(chat_id, ana_message.id, Some("Hackeado"), None, Some(CARLOS)),
            MESSAGE_AUTHOR_REQUIRED,
        );
        expect_reason(
            cloud.delete_messages(chat_id, &[ana_message.id], Some(CARLOS)),
            MESSAGE_DELETE_FORBIDDEN,
        );
        expect_reason(
            cloud.delete_messages(chat_id, &[document.id, ana_message.id], Some(CARLOS)),
            MESSAGE_DELETE_FORBIDDEN,
        );
        let ids: Vec<i64> = cloud
            .read_chat(chat_id, None)
            .unwrap()
            .1
            .iter()
            .map(|item| item.id)
            .collect();
        assert_eq!(ids, vec![ana_message.id, document.id, hello.id]);
        assert_eq!(cloud.message(chat_id, ana_message.id, None).unwrap(), Some(ana_message));
        let replaced = cloud
            .edit_message(
                chat_id,
                document.id,
                None,
                Some(&DocumentUpload::from_bytes(b"nuevo".to_vec(), "otra.pdf")),
                Some(CARLOS),
            )
            .unwrap();
        assert_eq!(replaced.media.unwrap().size_bytes, 5);
    }

    #[test]
    fn reactions_are_one_per_account() {
        let directory = tempfile::tempdir().unwrap();
        let (cloud, _) = cloud_at(directory.path());
        let chat_id = make_channel(&cloud, &[CARLOS]);
        let message = cloud.post_message(chat_id, &text("Foto"), None).unwrap().id;
        cloud.set_reaction(chat_id, message, "👍", None).unwrap();
        cloud.set_reaction(chat_id, message, "❤", Some(CARLOS)).unwrap();
        cloud.set_reaction(chat_id, message, "🔥", None).unwrap();
        let reacted = cloud.message(chat_id, message, None).unwrap().unwrap();
        let mut pairs = reacted.user_reactions.clone();
        pairs.sort();
        assert_eq!(pairs, vec![(ANA, "🔥".to_owned()), (CARLOS, "❤".to_owned())]);
        cloud.set_reaction(chat_id, message, "", Some(CARLOS)).unwrap();
        assert_eq!(
            cloud.message(chat_id, message, None).unwrap().unwrap().reactions,
            vec!["🔥".to_owned()]
        );
        assert_eq!(
            cloud.set_reaction(chat_id, 99, "👍", None).unwrap_err().code,
            "storage_unavailable"
        );
    }

    #[test]
    fn admin_rules_for_promotion() {
        let directory = tempfile::tempdir().unwrap();
        let (cloud, _) = cloud_at(directory.path());
        let chat_id = make_channel(&cloud, &[CARLOS, BETO, DANI]);
        expect_reason(
            cloud.edit_admin(chat_id, BETO, Some(&post()), Some(CARLOS)),
            CHAT_ADMIN_REQUIRED,
        );
        expect_reason(
            cloud.edit_admin(chat_id, 777000999, Some(&post()), None),
            USER_ID_INVALID,
        );
        expect_reason(cloud.edit_admin(chat_id, ANA, Some(&post()), Some(ANA)), USER_CREATOR);
        let manager = FakeAdminRights {
            post: true,
            add_admins: true,
            ..FakeAdminRights::default()
        };
        cloud.edit_admin(chat_id, CARLOS, Some(&manager), None).unwrap();
        expect_reason(
            cloud.edit_admin(chat_id, BETO, Some(&FakeAdminRights::full()), Some(CARLOS)),
            RIGHT_FORBIDDEN,
        );
        let promoted = cloud.edit_admin(chat_id, BETO, Some(&post()), Some(CARLOS)).unwrap();
        assert_eq!(promoted.role, ChatRole::Admin);
        assert_eq!(promoted.promoted_by, Some(CARLOS));
        cloud.edit_admin(chat_id, DANI, Some(&post()), None).unwrap();
        expect_reason(cloud.edit_admin(chat_id, DANI, None, Some(CARLOS)), CHAT_ADMIN_REQUIRED);
        let demoted = cloud
            .edit_admin(chat_id, BETO, Some(&FakeAdminRights::default()), Some(CARLOS))
            .unwrap();
        assert_eq!(demoted.role, ChatRole::Subscriber);
        assert_eq!(demoted.admin_rights, None);
        let view = cloud.chat(chat_id, Some(CARLOS)).unwrap();
        assert_eq!(view.role, Some(ChatRole::Admin));
        assert_eq!(view.admin_rights, Some(manager));
        assert_eq!(cloud.chat(chat_id, Some(BETO)).unwrap().admin_rights, None);
    }

    #[test]
    fn participants_list_roles_promoters_and_contacts_relative_to_viewer() {
        let directory = tempfile::tempdir().unwrap();
        let (cloud, clock) = cloud_at(directory.path());
        let chat_id = cloud.create_channel("Bóveda", "", true, None).unwrap().id;
        clock.advance(1.0);
        cloud.invite_to_channel(chat_id, &[CARLOS], None).unwrap();
        clock.advance(1.0);
        cloud.invite_to_channel(chat_id, &[DANI], None).unwrap();
        cloud.edit_admin(chat_id, CARLOS, Some(&post()), None).unwrap();
        let rows = cloud.participants(chat_id, None).unwrap();
        let ids: Vec<i64> = rows.iter().map(|row| row.user_id).collect();
        assert_eq!(ids, vec![ANA, CARLOS, DANI]);
        assert_eq!(rows[0].role, ChatRole::Creator);
        assert_eq!(rows[0].admin_rights, Some(FakeAdminRights::full()));
        assert_eq!(rows[1].inviter_id, Some(ANA));
        assert_eq!(rows[1].promoted_by, Some(ANA));
        assert!(rows[1].contact);
        assert!(!rows[2].contact);
        let from_carlos = cloud.participants(chat_id, Some(CARLOS)).unwrap();
        assert!(from_carlos.iter().find(|row| row.user_id == ANA).unwrap().contact);
        expect_reason(cloud.participants(chat_id, Some(DANI)), CHAT_ADMIN_REQUIRED);
        expect_reason(cloud.invite_to_channel(chat_id, &[123], None), USER_ID_INVALID);
    }

    #[test]
    fn invite_links_join_directly_or_by_request() {
        let directory = tempfile::tempdir().unwrap();
        let (cloud, clock) = cloud_at(directory.path());
        let chat_id = make_channel(&cloud, &[CARLOS]);
        let open = cloud
            .export_chat_invite(
                chat_id,
                &ExportInviteOptions {
                    title: Some("Familia".to_owned()),
                    ..Default::default()
                },
                None,
            )
            .unwrap();
        assert!(open.link().starts_with("https://t.me/+"));
        assert_eq!(open.hash.len(), 16);
        assert_eq!(open.title.as_deref(), Some("Familia"));
        expect_reason(
            cloud.export_chat_invite(chat_id, &ExportInviteOptions::default(), Some(CARLOS)),
            CHAT_ADMIN_REQUIRED,
        );
        let before = cloud.check_chat_invite(&open.hash, Some(BETO)).unwrap();
        assert!(!before.already_member);
        assert_eq!(before.participants_count, 2);
        let joined = cloud.import_chat_invite(&open.hash, Some(BETO)).unwrap();
        assert_eq!(joined.role, Some(ChatRole::Subscriber));
        let after = cloud.check_chat_invite(&open.hash, Some(BETO)).unwrap();
        assert!(after.already_member);
        assert_eq!(after.chat_id, Some(chat_id));
        expect_reason(
            cloud.import_chat_invite(&open.hash, Some(BETO)),
            USER_ALREADY_PARTICIPANT,
        );
        let importers = cloud.invite_importers(chat_id, false, None, None).unwrap();
        assert_eq!(importers.len(), 1);
        assert_eq!(importers[0].user_id, BETO);
        assert_eq!(cloud.chat_invites(chat_id, false, None).unwrap()[0].usage, 1);
        expect_reason(cloud.check_chat_invite("missing", None), INVITE_HASH_INVALID);

        let gated = cloud
            .export_chat_invite(
                chat_id,
                &ExportInviteOptions {
                    request_needed: true,
                    ..Default::default()
                },
                None,
            )
            .unwrap();
        let signature = cloud.chat_signature(chat_id, None).unwrap();
        clock.advance(1.0);
        expect_reason(cloud.import_chat_invite(&gated.hash, Some(DANI)), INVITE_REQUEST_SENT);
        expect_reason(cloud.import_chat_invite(&gated.hash, Some(DANI)), INVITE_REQUEST_SENT);
        assert_ne!(cloud.chat_signature(chat_id, None).unwrap(), signature);
        assert!(!dialog_ids(&cloud, DANI).contains(&chat_id));
        let requests = cloud.join_requests(chat_id, None, None).unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].invite_hash.as_deref(), Some(gated.hash.as_str()));
        assert_eq!(cloud.chat(chat_id, None).unwrap().pending_join_requests, 1);
        assert_eq!(cloud.chat(chat_id, Some(CARLOS)).unwrap().pending_join_requests, 0);
        expect_reason(cloud.join_requests(chat_id, None, Some(CARLOS)), CHAT_ADMIN_REQUIRED);
        let gated_invite = cloud
            .chat_invites(chat_id, false, None)
            .unwrap()
            .into_iter()
            .find(|item| item.hash == gated.hash)
            .unwrap();
        assert_eq!(gated_invite.requested, 1);
        cloud.hide_join_request(chat_id, DANI, true, None).unwrap();
        assert!(dialog_ids(&cloud, DANI).contains(&chat_id));
        expect_reason(
            cloud.hide_join_request(chat_id, DANI, true, None),
            HIDE_REQUESTER_MISSING,
        );
        let approved = cloud.invite_importers(chat_id, false, Some(&gated.hash), None).unwrap();
        assert_eq!(approved[0].approved_by, Some(ANA));
    }

    #[test]
    fn unusable_links_are_expired() {
        let directory = tempfile::tempdir().unwrap();
        let (cloud, clock) = cloud_at(directory.path());
        let chat_id = make_channel(&cloud, &[]);
        let limited = cloud
            .export_chat_invite(
                chat_id,
                &ExportInviteOptions {
                    usage_limit: Some(1),
                    ..Default::default()
                },
                None,
            )
            .unwrap();
        cloud.import_chat_invite(&limited.hash, Some(CARLOS)).unwrap();
        assert!(
            cloud
                .check_chat_invite(&limited.hash, Some(CARLOS))
                .unwrap()
                .already_member
        );
        expect_reason(cloud.import_chat_invite(&limited.hash, Some(BETO)), INVITE_HASH_EXPIRED);
        let expiring = cloud
            .export_chat_invite(
                chat_id,
                &ExportInviteOptions {
                    expire_date: Some(cloud.now() + chrono::Duration::seconds(60)),
                    ..Default::default()
                },
                None,
            )
            .unwrap();
        clock.advance(61.0);
        expect_reason(cloud.check_chat_invite(&expiring.hash, Some(BETO)), INVITE_HASH_EXPIRED);
        let revoked = cloud
            .export_chat_invite(chat_id, &ExportInviteOptions::default(), None)
            .unwrap();
        assert!(cloud.revoke_chat_invite(chat_id, &revoked.hash, None).unwrap().revoked);
        expect_reason(cloud.import_chat_invite(&revoked.hash, Some(BETO)), INVITE_HASH_EXPIRED);
        expect_reason(
            cloud.check_chat_invite(&revoked.hash, Some(CARLOS)),
            INVITE_HASH_EXPIRED,
        );
        expect_reason(cloud.check_chat_invite(&revoked.hash, None), INVITE_HASH_EXPIRED);
        assert_eq!(cloud.chat_invites(chat_id, true, None).unwrap().len(), 1);
    }

    #[test]
    fn bans_leaving_and_deletion() {
        let directory = tempfile::tempdir().unwrap();
        let (cloud, _) = cloud_at(directory.path());
        let chat_id = make_channel(&cloud, &[CARLOS, BETO]);
        cloud.add_to_folder("Bento", &[chat_id], Some(CARLOS)).unwrap();
        let link = cloud
            .export_chat_invite(chat_id, &ExportInviteOptions::default(), None)
            .unwrap();
        expect_reason(cloud.edit_banned(chat_id, ANA, true, None, None), USER_ADMIN_INVALID);
        expect_reason(
            cloud.edit_banned(chat_id, BETO, true, None, Some(CARLOS)),
            CHAT_ADMIN_REQUIRED,
        );
        cloud.edit_banned(chat_id, CARLOS, true, None, None).unwrap();
        assert!(!dialog_ids(&cloud, CARLOS).contains(&chat_id));
        assert!(cloud.folders(Some(CARLOS)).unwrap()["Bento"].is_empty());
        expect_reason(cloud.read_chat(chat_id, Some(CARLOS)), CHANNEL_PRIVATE);
        expect_reason(cloud.import_chat_invite(&link.hash, Some(CARLOS)), CHANNEL_PRIVATE);
        expect_reason(cloud.invite_to_channel(chat_id, &[CARLOS], None), USER_KICKED);
        cloud.edit_banned(chat_id, CARLOS, false, None, None).unwrap();
        cloud.import_chat_invite(&link.hash, Some(CARLOS)).unwrap();

        expect_reason(cloud.leave_channel(chat_id, None), USER_CREATOR);
        cloud.leave_channel(chat_id, Some(BETO)).unwrap();
        expect_reason(cloud.leave_channel(chat_id, Some(BETO)), USER_NOT_PARTICIPANT);
        expect_reason(cloud.delete_channel(chat_id, Some(CARLOS)), CHAT_ADMIN_REQUIRED);
        let document = cloud.post_message(chat_id, &note("a.bin"), None).unwrap();
        let path = cloud.document_path(chat_id, document.id, None).unwrap();
        cloud.delete_channel(chat_id, None).unwrap();
        assert!(!path.exists());
        assert!(!dialog_ids(&cloud, ANA).contains(&chat_id));
        expect_reason(cloud.read_chat(chat_id, None), CHANNEL_PRIVATE);
        expect_reason(cloud.check_chat_invite(&link.hash, Some(DANI)), INVITE_HASH_INVALID);
        let saved = cloud.read_chat(ANA, None).unwrap().0;
        expect_reason(cloud.delete_channel(saved.id, None), CHAT_TYPE_INVALID);
    }

    #[test]
    fn a_ban_with_an_end_is_over_then_unless_telegram_takes_it_for_ever() {
        let directory = tempfile::tempdir().unwrap();
        let (cloud, clock) = cloud_at(directory.path());
        let chat_id = make_channel(&cloud, &[CARLOS, BETO]);
        let link = cloud
            .export_chat_invite(chat_id, &ExportInviteOptions::default(), None)
            .unwrap();
        let after = |seconds: i64| Some(cloud.now() + Duration::seconds(seconds));
        cloud.edit_banned(chat_id, CARLOS, true, after(600), None).unwrap();
        cloud.edit_banned(chat_id, BETO, true, after(20), None).unwrap();
        assert!(!dialog_ids(&cloud, CARLOS).contains(&chat_id));
        expect_reason(cloud.import_chat_invite(&link.hash, Some(CARLOS)), CHANNEL_PRIVATE);
        clock.advance(601.0);
        assert!(
            !dialog_ids(&cloud, CARLOS).contains(&chat_id),
            "nobody comes back alone"
        );
        cloud.import_chat_invite(&link.hash, Some(CARLOS)).unwrap();
        expect_reason(cloud.import_chat_invite(&link.hash, Some(BETO)), CHANNEL_PRIVATE);
    }

    #[test]
    fn mute_and_archive_are_per_viewer() {
        let directory = tempfile::tempdir().unwrap();
        let (cloud, _) = cloud_at(directory.path());
        let chat_id = make_channel(&cloud, &[CARLOS]);
        let muted = cloud.update_chat(chat_id, Some(true), Some(true), None).unwrap();
        assert!(muted.muted && muted.archived);
        let other = cloud.chat(chat_id, Some(CARLOS)).unwrap();
        assert!(!other.muted && !other.archived);
        let _ = FakeCloud::chat(&cloud, chat_id, None).unwrap();
        let _ = ManualClock::new(0.0);
    }
}
