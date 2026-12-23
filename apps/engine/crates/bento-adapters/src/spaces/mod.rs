//! SQLite adapters of library spaces: the `spaces` table and the member registry of shared spaces.
mod repository;

#[cfg(test)]
mod repository_tests;

pub use repository::SQLiteSpaceRepository;
