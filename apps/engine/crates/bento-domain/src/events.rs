//! Port of `bento/domain/events.py`: topics of the library change stream (`GET /events`).

crate::str_enum! {
    pub enum ChangeTopic {
        /// Assets, folders, albums, album items, thumbnails: refetch Drive, Photos, albums, search.
        Library = "library",
        /// Background jobs (uploads, OCR, thumbnails): refetch `/jobs`, `/activity`, `/backup/status`.
        Jobs = "jobs",
        /// Android content imports: refetch `/android/imports/{id}`, `/activity`.
        Imports = "imports",
        /// Sync, vault and device registry state: refetch `/sync/status`, `/vault`, `/devices`, `/activity`.
        Sync = "sync",
    }
}
