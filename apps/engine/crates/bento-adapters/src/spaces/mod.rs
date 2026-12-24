//! SQLite adapters of library spaces: the `spaces` table, the member registry and invitations of shared spaces, and
//! the deletion of what an ended space leaves here.
pub(crate) mod attribution;
mod cleanup;
#[cfg(test)]
mod cleanup_tests;
mod invites;
#[cfg(test)]
mod invites_tests;
mod news;
mod repository;
#[cfg(test)]
mod repository_tests;

pub(crate) mod trash_seen;

pub use attribution::SQLiteSpaceAttribution;
pub use cleanup::SQLiteSpaceCleanup;
pub use invites::SQLiteSpaceInvites;
pub use news::SQLiteSpaceNews;
pub use repository::SQLiteSpaceRepository;
