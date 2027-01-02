//! Domain layer: entities, value objects and pure rules (no IO).
#![allow(dead_code, unused_imports, unused_variables)]

/// The app version (`bento.__version__`): the repository `VERSION` file, read at build time. The single source for
/// every user-visible version (CLI `--version`, the API, status, the settings default).
pub const APP_VERSION: &str = include_str!("../../../../../VERSION").trim_ascii();

pub mod account;
pub mod activity;
pub mod asset_sources;
pub mod assets;
pub mod backup;
pub mod cleanup;
pub mod dev_content;
pub mod device;
pub mod devices;
pub mod drive;
pub mod drive_paths;
pub mod errors;
pub mod events;
pub mod exif;
pub mod file_io;
pub mod filenames;
pub mod ids;
pub mod imports;
pub mod indexing;
pub mod jobs;
pub mod manifest;
pub mod media_buckets;
pub mod pairing;
pub mod people;
pub mod pets;
pub mod photo_layout;
pub mod photo_time;
pub mod photos;
pub mod playback;
pub mod public_links;
pub mod search;
pub mod search_parser;
pub mod search_scoring;
pub mod search_terms;
pub mod security;
pub mod settings;
pub mod settings_registry;
pub mod smart_search;
pub mod space_crypto;
pub mod space_invites;
pub mod space_membership;
pub mod space_news;
pub mod space_rules;
pub mod space_social;
pub mod space_transfer;
pub mod spaces;
pub mod storage;
pub mod sync;
pub mod sync_codec;
pub mod sync_index;
pub mod sync_merge;
pub mod sync_state;
pub mod takeout;
pub mod takeout_import;
pub mod telegram;
pub mod telemetry;
pub mod thumbnail_pack;
pub mod trash;
pub mod vault;
