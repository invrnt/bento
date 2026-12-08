//! Port of `bento/adapters/repositories/`.
pub mod albums;
pub mod asset_sources;
pub mod assets;
pub mod batching;
pub mod change_signatures;
pub mod content_imports;
pub mod devices;
pub mod folders;
pub mod ids;
pub mod mappers;
pub mod pagination;
pub mod photo_details;
pub mod thumbnail_packs;

pub use albums::SQLiteAlbumRepository;
pub use asset_sources::SqlAssetSourceRepository;
pub use assets::SQLiteAssetRepository;
pub use folders::SQLiteFolderRepository;
