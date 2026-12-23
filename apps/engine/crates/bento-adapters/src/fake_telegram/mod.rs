//! A filesystem-backed Telegram simulator with several accounts, for
//! development, demos and multi-process tests. The on-disk format and the `fake-telegram-serve` protocol are
//! the ones earlier Bento versions used, so their fake-cloud directories keep working.
pub mod account;
pub mod chats;
pub mod chatstate;
pub mod cloud;
pub mod media;
pub mod membership;
pub mod model;
pub mod options;
pub mod parts;
pub mod people;
pub mod remote;
pub mod session;
pub mod spaces;
pub mod store;
pub mod transport;

pub use account::FakeTelegramAccount;
pub use chats::FakeTelegramChats;
pub use cloud::{AddAccountOptions, ExportInviteOptions, FakeCloud, FakeTelegramCloud, PostMessageOptions};
pub use model::{
    ChatRole, DocumentUpload, FakeAdminRights, FakeInvite, FakeInviteCheck, FakeInviteImporter, FakeParticipant,
    FakePerson,
};
pub use options::{FAKE_LOGIN_CODE, FAKE_PASSWORD, FakeTelegramOptions};
pub use parts::FakeRemotePartStore;
pub use people::{DEFAULT_USER_ID, FAKE_USER, SEEDED_PEOPLE};
pub use remote::{FakeTelegramHttpServer, FakeTelegramServer, RemoteFakeTelegramCloud, make_http_server, serve};
pub use session::FakeTelegramSession;
pub use spaces::FakeSpaceTransport;
pub use transport::FakeVaultTransport;
