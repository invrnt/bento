//! Topics of the library change stream (`GET /events`).

crate::str_enum! {
    pub enum ChangeTopic {
        /// Assets, folders, albums, album items, thumbnails: refetch Drive, Photos, albums, search.
        Library = "library",
        /// Background jobs (uploads, OCR, thumbnails): refetch `/jobs`, `/activity`, `/backup/status`.
        Jobs = "jobs",
        /// Android content imports and Google Takeout imports: refetch `/android/imports/{id}`,
        /// `/imports/takeout/{id}`, `/activity`.
        Imports = "imports",
        /// Sync, vault and device registry state: refetch `/sync/status`, `/vault`, `/devices`, `/activity`.
        Sync = "sync",
        /// Shared spaces, their members, invitations and joins: refetch `/spaces`, `/spaces/joins`, the people and
        /// invitations of an open space, `/activity`.
        Spaces = "spaces",
    }
}
