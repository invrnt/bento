//! What a copy or move between spaces is remembered with (contract `api/shared-spaces-contract.md` § 7).

use async_trait::async_trait;
use chrono::{DateTime, Utc};

use bento_domain::errors::DomainError;
use bento_domain::space_transfer::{
    SpaceTransfer, StoredCopy, TransferCounts, TransferFolder, TransferItem, TransferItemStatus, TreeFolder,
};

#[async_trait]
pub trait SpaceTransferRepositoryPort: Send + Sync {
    /// The transfer with everything it holds, in one transaction.
    async fn create(
        &self,
        transfer: &SpaceTransfer,
        items: &[TransferItem],
        folders: &[TransferFolder],
    ) -> Result<(), DomainError>;

    async fn get(&self, transfer_id: &str) -> Result<Option<SpaceTransfer>, DomainError>;

    async fn counts(&self, transfer_id: &str) -> Result<TransferCounts, DomainError>;

    async fn item(&self, transfer_id: &str, idx: i64) -> Result<Option<TransferItem>, DomainError>;

    async fn items(&self, transfer_id: &str) -> Result<Vec<TransferItem>, DomainError>;

    /// Items an undo still has to put back, in order, at most `limit`.
    async fn to_put_back(&self, transfer_id: &str, limit: usize) -> Result<Vec<TransferItem>, DomainError>;

    /// Whether there is something left to do for any item. Cheap for a transfer of any size.
    async fn is_open(&self, transfer_id: &str) -> Result<bool, DomainError>;

    async fn folders(&self, transfer_id: &str) -> Result<Vec<TransferFolder>, DomainError>;

    /// Failed items in order, at most `limit`.
    async fn failed(&self, transfer_id: &str, limit: usize) -> Result<Vec<TransferItem>, DomainError>;

    /// Writes the copy, status and error of `item` if it is still in one of `from`. `false`: somebody else moved it on.
    async fn advance(
        &self,
        item: &TransferItem,
        from: &[TransferItemStatus],
        at: DateTime<Utc>,
    ) -> Result<bool, DomainError>;

    /// Cancels the items no job has taken and removes their waiting jobs.
    async fn cancel(&self, transfer_id: &str, at: DateTime<Utc>) -> Result<i64, DomainError>;

    /// Records that the transfer is being undone; what no job has taken is cancelled with it. It is unfinished again
    /// while something has to be put back.
    async fn begin_undo(&self, transfer_id: &str, at: DateTime<Utc>) -> Result<(), DomainError>;

    async fn set_folder_trashed(&self, transfer_id: &str, idx: i64, trashed: bool) -> Result<(), DomainError>;

    /// Stamps `finished_at` once no item is open. `true` when this call did.
    async fn finish(&self, transfer_id: &str, at: DateTime<Utc>) -> Result<bool, DomainError>;

    /// The unfinished transfers and then the newest of the others, at most `limit`; all of them newest first.
    async fn recent(&self, limit: usize) -> Result<Vec<SpaceTransfer>, DomainError>;

    /// Transfers, oldest first, with copies that wait to be durable or were given up because their upload failed.
    async fn waiting_for_copies(&self) -> Result<Vec<SpaceTransfer>, DomainError>;

    /// Copies of the transfer there is something to do for now, at most `limit`: the ones in the cloud, given up, or not
    /// in the space any more; also those given up only because their upload failed, once a retry got it through. With
    /// `all`, every one that waits.
    async fn settleable(&self, transfer_id: &str, all: bool, limit: usize) -> Result<Vec<StoredCopy>, DomainError>;

    /// Whether the item is out of the trash, and out of any folder that is in it. `None`: this device has no such item.
    async fn is_live(&self, asset_id: &str) -> Result<Option<bool>, DomainError>;

    /// The waiting `space_transfer` jobs do not run before `until`.
    async fn postpone(&self, until: DateTime<Utc>) -> Result<(), DomainError>;

    /// The copy of one item as this device knows it.
    async fn stored_copy(&self, transfer_id: &str, idx: i64) -> Result<Option<StoredCopy>, DomainError>;

    /// `space_transfer` jobs that will still run, or run now.
    async fn active_jobs(&self) -> Result<usize, DomainError>;

    /// Items without a job: it was lost, or their turn to be queued has not come.
    async fn unattended(&self, limit: usize) -> Result<Vec<TransferItem>, DomainError>;

    /// Transfers with nothing left to do that were not closed.
    async fn unfinished(&self) -> Result<Vec<String>, DomainError>;

    /// Transfers whose undo stopped half way.
    async fn undoing(&self) -> Result<Vec<String>, DomainError>;

    /// Forgets transfers finished before `before`.
    async fn prune(&self, before: DateTime<Utc>) -> Result<i64, DomainError>;

    /// `(asset, space)` of the live files among `asset_ids`, in their order.
    async fn live_files(&self, asset_ids: &[String]) -> Result<Vec<(String, String)>, DomainError>;

    /// The live folders of the trees under `root_ids`, roots included, each after its parent.
    async fn tree(&self, root_ids: &[String]) -> Result<Vec<TreeFolder>, DomainError>;

    /// `(asset, folder)` of the live files directly in `folder_ids`.
    async fn files_in(&self, folder_ids: &[String]) -> Result<Vec<(String, String)>, DomainError>;

    /// Whether anything live is left in the folder or under it.
    async fn has_content(&self, folder_id: &str) -> Result<bool, DomainError>;

    /// The live folder called `name` in that place of the space.
    async fn find_child(
        &self,
        space_id: &str,
        parent_id: Option<&str>,
        name: &str,
    ) -> Result<Option<String>, DomainError>;
}
