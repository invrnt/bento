from __future__ import annotations

from datetime import datetime
from typing import Any, ClassVar

from sqlalchemy import (
    JSON,
    BigInteger,
    Boolean,
    DateTime,
    Float,
    ForeignKey,
    Index,
    Integer,
    LargeBinary,
    String,
    Text,
    text,
)
from sqlalchemy.orm import Mapped, mapped_column, relationship

from bento.adapters.db.base import Base
from bento.domain.smart_search import legacy_space_id
from bento.domain.spaces import PERSONAL_SPACE_ID


def _space_column() -> Mapped[str]:
    """Library space of the row (`domain/spaces.py`); a local routing column, never a synced field."""
    return mapped_column(String(64), nullable=False, default=PERSONAL_SPACE_ID, server_default=PERSONAL_SPACE_ID)


class FolderModel(Base):
    __tablename__ = "folders"
    __table_args__ = (
        Index("ix_folders_parent_id", "parent_id"),
        Index("ix_folders_deleted_at", "deleted_at"),
        Index("ix_folders_space_id", "space_id"),
        Index("ix_folders_pin_position", "pin_position"),
    )

    id: Mapped[str] = mapped_column(String(64), primary_key=True)
    name: Mapped[str] = mapped_column(String(255), nullable=False)
    parent_id: Mapped[str | None] = mapped_column(ForeignKey("folders.id", ondelete="SET NULL"))
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)
    updated_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)
    deleted_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))
    space_id: Mapped[str] = _space_column()
    added_by_user_id: Mapped[int | None] = mapped_column(BigInteger)
    """Telegram user who added it to a shared space; always null in the personal space."""
    deleted_by_user_id: Mapped[int | None] = mapped_column(BigInteger)
    pin_position: Mapped[float | None] = mapped_column(Float)
    """NULL = not pinned; pinned folders sort ascending. Device-local until pins sync (phase 2)."""


class AssetModel(Base):
    __tablename__ = "assets"
    __table_args__ = (
        Index("ix_assets_folder_id", "folder_id"),
        Index("ix_assets_sha256", "sha256"),
        Index("ix_assets_mode_deleted", "mode", "deleted_at"),
        Index("ix_assets_timeline", "mode", "deleted_at", "taken_local", "id"),
        Index("ix_assets_subtype", "media_subtype"),
        Index("ix_assets_space_id", "space_id"),
    )

    id: Mapped[str] = mapped_column(String(64), primary_key=True)
    kind: Mapped[str] = mapped_column(String(32), nullable=False)
    mode: Mapped[str] = mapped_column(String(32), nullable=False)
    folder_id: Mapped[str | None] = mapped_column(ForeignKey("folders.id", ondelete="SET NULL"))
    filename: Mapped[str] = mapped_column(String(512), nullable=False)
    original_filename: Mapped[str] = mapped_column(String(512), nullable=False)
    mime_type: Mapped[str] = mapped_column(String(255), nullable=False)
    size_bytes: Mapped[int] = mapped_column(Integer, nullable=False)
    sha256: Mapped[str] = mapped_column(String(64), nullable=False)
    taken_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))
    exif_json: Mapped[dict[str, Any] | None] = mapped_column("exif", JSON)
    processing_state: Mapped[str] = mapped_column(String(64), nullable=False)
    favorite: Mapped[bool] = mapped_column(Boolean, nullable=False, default=False)
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)
    updated_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)
    deleted_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))
    origin: Mapped[str | None] = mapped_column(String(32))
    """Device-local provenance (`AssetOrigin`), not synced; NULL for assets that arrived from another device."""
    taken_offset_min: Mapped[int | None] = mapped_column(Integer)
    taken_local: Mapped[str | None] = mapped_column(String(26))
    taken_source: Mapped[str | None] = mapped_column(String(24))
    width: Mapped[int | None] = mapped_column(Integer)
    height: Mapped[int | None] = mapped_column(Integer)
    duration_ms: Mapped[int | None] = mapped_column(Integer)
    gps_lat: Mapped[float | None] = mapped_column(Float)
    gps_lon: Mapped[float | None] = mapped_column(Float)
    camera_make: Mapped[str | None] = mapped_column(String(128))
    camera_model: Mapped[str | None] = mapped_column(String(128))
    media_subtype: Mapped[str | None] = mapped_column(String(24))
    motion_video_bytes: Mapped[int | None] = mapped_column(BigInteger)
    thumbhash: Mapped[str | None] = mapped_column(String(64))
    placement: Mapped[str] = mapped_column(String(8), nullable=False, default="auto", server_default="auto")
    rotation: Mapped[int] = mapped_column(Integer, nullable=False, default=0, server_default=text("0"))
    replaced_by: Mapped[str | None] = mapped_column(String(64))
    space_id: Mapped[str] = _space_column()
    added_by_user_id: Mapped[int | None] = mapped_column(BigInteger)
    deleted_by_user_id: Mapped[int | None] = mapped_column(BigInteger)


class AssetSourceModel(Base):
    """Where an asset came from, per device (synced). `label` is '' when there is none (key column)."""

    __tablename__ = "asset_sources"
    __table_args__ = (Index("ix_asset_sources_device_id", "device_id"),)

    asset_id: Mapped[str] = mapped_column(ForeignKey("assets.id", ondelete="CASCADE"), primary_key=True)
    device_id: Mapped[str] = mapped_column(String(64), primary_key=True)
    kind: Mapped[str] = mapped_column(String(24), primary_key=True)
    label: Mapped[str] = mapped_column(String(255), primary_key=True, default="", server_default="")
    bucket_kind: Mapped[str | None] = mapped_column(String(24))
    added_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)


class AlbumModel(Base):
    __tablename__ = "albums"
    __table_args__ = (Index("ix_albums_deleted_at", "deleted_at"), Index("ix_albums_space_id", "space_id"))

    id: Mapped[str] = mapped_column(String(64), primary_key=True)
    title: Mapped[str] = mapped_column(String(255), nullable=False)
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)
    updated_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)
    deleted_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))
    cover_asset_id: Mapped[str | None] = mapped_column(String(64))
    """Device-local (not a synced `album` field)."""
    space_id: Mapped[str] = _space_column()
    added_by_user_id: Mapped[int | None] = mapped_column(BigInteger)
    deleted_by_user_id: Mapped[int | None] = mapped_column(BigInteger)


class AlbumAssetModel(Base):
    __tablename__ = "album_assets"
    __table_args__ = (Index("ix_album_assets_asset_id", "asset_id"),)

    album_id: Mapped[str] = mapped_column(ForeignKey("albums.id", ondelete="CASCADE"), primary_key=True)
    asset_id: Mapped[str] = mapped_column(ForeignKey("assets.id", ondelete="CASCADE"), primary_key=True)
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)


class BlobRefModel(Base):
    __tablename__ = "blob_refs"
    __table_args__ = (Index("ix_blob_refs_asset_id", "asset_id"), Index("ix_blob_refs_space_id", "space_id"))

    id: Mapped[str] = mapped_column(String(64), primary_key=True)
    asset_id: Mapped[str | None] = mapped_column(ForeignKey("assets.id", ondelete="SET NULL"))
    backend: Mapped[str] = mapped_column(String(32), nullable=False)
    kind: Mapped[str] = mapped_column(String(32), nullable=False)
    object_key: Mapped[str] = mapped_column(String(1024), nullable=False)
    size_bytes: Mapped[int] = mapped_column(Integer, nullable=False)
    sha256: Mapped[str | None] = mapped_column(String(64))
    chat_id: Mapped[str | None] = mapped_column(String(128))
    message_id: Mapped[str | None] = mapped_column(String(128))
    file_id: Mapped[str | None] = mapped_column(String(512))
    file_unique_id: Mapped[str | None] = mapped_column(String(512))
    encryption_mode: Mapped[str] = mapped_column(String(32), nullable=False, default="none")
    encryption_key_id: Mapped[str | None] = mapped_column(String(128))
    encryption_nonce: Mapped[str | None] = mapped_column(String(64))
    encryption_tag: Mapped[str | None] = mapped_column(String(64))
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)
    key_epoch: Mapped[int | None] = mapped_column(Integer)
    format_version: Mapped[int] = mapped_column(Integer, nullable=False, default=1, server_default=text("1"))
    cipher_header_sha256: Mapped[str | None] = mapped_column(String(64))
    """b64url SHA-256 of the 36-byte blob v2 header; binds the remote ciphertext to this ref."""
    remote_deleted_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))
    space_id: Mapped[str] = _space_column()
    """Space whose keyring encrypts the blob (the asset's space)."""
    parts: Mapped[list[BlobPartModel]] = relationship(
        order_by="BlobPartModel.part_index",
        cascade="all, delete-orphan",
        passive_deletes=True,
        lazy="selectin",
    )


class BlobPartModel(Base):
    __tablename__ = "blob_parts"

    blob_ref_id: Mapped[str] = mapped_column(ForeignKey("blob_refs.id", ondelete="CASCADE"), primary_key=True)
    part_index: Mapped[int] = mapped_column(Integer, primary_key=True)
    channel_id: Mapped[str] = mapped_column(String(128), nullable=False)
    message_id: Mapped[str] = mapped_column(String(128), nullable=False)
    size_bytes: Mapped[int] = mapped_column(BigInteger, nullable=False)


class ThumbnailModel(Base):
    __tablename__ = "thumbnails"
    __table_args__ = (Index("ix_thumbnails_asset_id", "asset_id"),)

    id: Mapped[str] = mapped_column(String(64), primary_key=True)
    asset_id: Mapped[str] = mapped_column(ForeignKey("assets.id", ondelete="CASCADE"), nullable=False)
    blob_ref_id: Mapped[str | None] = mapped_column(ForeignKey("blob_refs.id", ondelete="SET NULL"))
    width: Mapped[int | None] = mapped_column(Integer)
    height: Mapped[int | None] = mapped_column(Integer)
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)


class ThumbnailPackModel(Base):
    __tablename__ = "thumbnail_packs"
    __table_args__ = (
        Index("ix_thumbnail_packs_max_taken_local", "max_taken_local"),
        Index("ix_thumbnail_packs_space_id", "space_id"),
    )

    id: Mapped[str] = mapped_column(String(64), primary_key=True)
    blob_ref_id: Mapped[str | None] = mapped_column(ForeignKey("blob_refs.id", ondelete="SET NULL"))
    min_taken_local: Mapped[str | None] = mapped_column(String(32))
    max_taken_local: Mapped[str | None] = mapped_column(String(32))
    entry_count: Mapped[int] = mapped_column(Integer, nullable=False, default=0, server_default=text("0"))
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)
    deleted_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))
    space_id: Mapped[str] = _space_column()
    entries: Mapped[list[ThumbnailPackEntryModel]] = relationship(
        order_by="ThumbnailPackEntryModel.asset_id",
        cascade="all, delete-orphan",
        passive_deletes=True,
        lazy="selectin",
    )


class ThumbnailPackEntryModel(Base):
    __tablename__ = "thumbnail_pack_entries"
    __table_args__ = (Index("ix_thumbnail_pack_entries_asset_id", "asset_id"),)

    pack_id: Mapped[str] = mapped_column(ForeignKey("thumbnail_packs.id", ondelete="CASCADE"), primary_key=True)
    asset_id: Mapped[str] = mapped_column(String(64), primary_key=True)
    width: Mapped[int | None] = mapped_column(Integer)
    height: Mapped[int | None] = mapped_column(Integer)
    format: Mapped[str | None] = mapped_column(String(16))
    payload_offset: Mapped[int | None] = mapped_column(Integer)
    byte_offset: Mapped[int | None] = mapped_column(Integer)
    byte_length: Mapped[int | None] = mapped_column(Integer)


class AssetTextModel(Base):
    __tablename__ = "asset_text"
    __table_args__ = (
        Index("ix_asset_text_asset_id", "asset_id"),
        Index("ix_asset_text_source", "source"),
    )

    id: Mapped[str] = mapped_column(String(64), primary_key=True)
    asset_id: Mapped[str] = mapped_column(ForeignKey("assets.id", ondelete="CASCADE"), nullable=False)
    source: Mapped[str] = mapped_column(String(32), nullable=False)
    text: Mapped[str] = mapped_column(Text, nullable=False)
    language: Mapped[str | None] = mapped_column(String(32))
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)
    updated_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)


class AssetOCRCheckModel(Base):
    """Device-local marker recording that OCR completed on this device (even with 0 blocks); never synced."""

    __tablename__ = "asset_ocr_checks"

    asset_id: Mapped[str] = mapped_column(ForeignKey("assets.id", ondelete="CASCADE"), primary_key=True)
    checked_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)


def _legacy_space_default(context: Any) -> str:
    """`space_id` for writers that predate embedding spaces and only pass `provider`/`dimensions`."""
    parameters = context.get_current_parameters()
    return legacy_space_id(str(parameters.get("provider") or ""), int(parameters.get("dimensions") or 0))


class AssetEmbeddingModel(Base):
    __tablename__ = "asset_embeddings"
    __table_args__ = (
        Index("ix_asset_embeddings_asset_id", "asset_id"),
        Index("ix_asset_embeddings_provider", "provider"),
        Index("ix_asset_embeddings_space_asset", "space_id", "asset_id"),
    )

    id: Mapped[str] = mapped_column(String(64), primary_key=True)
    asset_id: Mapped[str] = mapped_column(ForeignKey("assets.id", ondelete="CASCADE"), nullable=False)
    provider: Mapped[str] = mapped_column(String(128), nullable=False)
    vector_ref: Mapped[str] = mapped_column(String(256), nullable=False)
    dimensions: Mapped[int] = mapped_column(Integer, nullable=False)
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)
    space_id: Mapped[str] = mapped_column(String(160), nullable=False, default=_legacy_space_default)
    """Embedding space of the vector (`domain.smart_search`); rows from before 0009 are `legacy:<provider>/<dims>`."""


class AssetEmbeddingChunkModel(Base):
    """One vector per text window (`chunk_pages`), keyed by space. `vector` is little-endian float32, L2-normalised
    to the space's dims. Device-local: synced vectors travel in `asset_index.embedding`, not as rows."""

    __tablename__ = "asset_embedding_chunks"
    __table_args__ = (Index("ix_asset_embedding_chunks_asset_id", "asset_id"),)

    space_id: Mapped[str] = mapped_column(String(160), primary_key=True)
    asset_id: Mapped[str] = mapped_column(ForeignKey("assets.id", ondelete="CASCADE"), primary_key=True)
    chunk_no: Mapped[int] = mapped_column(Integer, primary_key=True, autoincrement=False)
    page: Mapped[int | None] = mapped_column(Integer)
    vector: Mapped[bytes] = mapped_column(LargeBinary, nullable=False)
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)


class EmbeddingSpaceModel(Base):
    """Managed embedding spaces (blue/green re-indexing). `state` is `building | active | retired`; the partial
    unique index keeps at most one `active` row. `modalities` is a sorted JSON list such as `["text"]`."""

    __tablename__ = "embedding_spaces"
    __table_args__ = (Index("ux_embedding_spaces_active", "state", unique=True, sqlite_where=text("state = 'active'")),)

    id: Mapped[str] = mapped_column(String(160), primary_key=True)
    model_id: Mapped[str] = mapped_column(String(64), nullable=False)
    revision: Mapped[str] = mapped_column(String(64), nullable=False)
    dims: Mapped[int] = mapped_column(Integer, nullable=False)
    modalities: Mapped[list[str]] = mapped_column(JSON, nullable=False)
    state: Mapped[str] = mapped_column(String(16), nullable=False)
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)
    activated_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))


class ModelInstallModel(Base):
    """Download/verification progress per model file. `state` is `downloading | paused | verifying | installed |
    error | update_downloading`. Device-local; never carries paths or URLs."""

    __tablename__ = "model_installs"

    model_id: Mapped[str] = mapped_column(String(64), primary_key=True)
    revision: Mapped[str] = mapped_column(String(64), primary_key=True)
    file: Mapped[str] = mapped_column(String(255), primary_key=True)
    bytes_total: Mapped[int] = mapped_column(BigInteger, nullable=False)
    bytes_done: Mapped[int] = mapped_column(BigInteger, nullable=False, default=0, server_default=text("0"))
    sha256: Mapped[str] = mapped_column(String(64), nullable=False)
    state: Mapped[str] = mapped_column(String(16), nullable=False)
    error_code: Mapped[str | None] = mapped_column(String(32))
    updated_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)


class SmartSearchStatusModel(Base):
    """The persisted `SmartSearchStatus` (single row, `id = 1`, seeded `off` by 0009). Runtime state, not a
    setting; device-local."""

    __tablename__ = "smart_search_status"

    id: Mapped[int] = mapped_column(Integer, primary_key=True, autoincrement=False)
    state: Mapped[str] = mapped_column(String(16), nullable=False, default="off", server_default=text("'off'"))
    space_id: Mapped[str | None] = mapped_column(String(160))
    bytes_done: Mapped[int] = mapped_column(BigInteger, nullable=False, default=0, server_default=text("0"))
    bytes_total: Mapped[int] = mapped_column(BigInteger, nullable=False, default=0, server_default=text("0"))
    waiting_network: Mapped[bool] = mapped_column(Boolean, nullable=False, default=False, server_default=text("0"))
    indexed_done: Mapped[int] = mapped_column(Integer, nullable=False, default=0, server_default=text("0"))
    indexed_total: Mapped[int] = mapped_column(Integer, nullable=False, default=0, server_default=text("0"))
    error_code: Mapped[str | None] = mapped_column(String(16))
    failed_step: Mapped[str | None] = mapped_column(String(16))
    was_ready: Mapped[bool] = mapped_column(Boolean, nullable=False, default=False, server_default=text("0"))
    updated_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)


class PDFPageModel(Base):
    __tablename__ = "pdf_pages"
    __table_args__ = (Index("ix_pdf_pages_asset_id", "asset_id"),)

    id: Mapped[str] = mapped_column(String(64), primary_key=True)
    asset_id: Mapped[str] = mapped_column(ForeignKey("assets.id", ondelete="CASCADE"), nullable=False)
    page_number: Mapped[int] = mapped_column(Integer, nullable=False)
    text: Mapped[str | None] = mapped_column(Text)
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)


class OCRBlockModel(Base):
    __tablename__ = "ocr_blocks"
    __table_args__ = (Index("ix_ocr_blocks_asset_id", "asset_id"),)

    id: Mapped[str] = mapped_column(String(64), primary_key=True)
    asset_id: Mapped[str] = mapped_column(ForeignKey("assets.id", ondelete="CASCADE"), nullable=False)
    page_number: Mapped[int | None] = mapped_column(Integer)
    text: Mapped[str] = mapped_column(Text, nullable=False)
    confidence: Mapped[float | None] = mapped_column(Float)
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)


class JobModel(Base):
    __tablename__ = "jobs"
    __table_args__ = (
        Index("ix_jobs_claim", "status", "run_after", "priority", "created_at"),
        Index("ix_jobs_asset_id", "asset_id"),
    )

    id: Mapped[str] = mapped_column(String(64), primary_key=True)
    type: Mapped[str] = mapped_column(String(64), nullable=False)
    status: Mapped[str] = mapped_column(String(32), nullable=False)
    priority: Mapped[int] = mapped_column(Integer, nullable=False)
    payload_json: Mapped[dict[str, Any]] = mapped_column("payload", JSON, nullable=False)
    attempts: Mapped[int] = mapped_column(Integer, nullable=False, default=0)
    max_attempts: Mapped[int] = mapped_column(Integer, nullable=False)
    abandoned: Mapped[int] = mapped_column(Integer, nullable=False, default=0, server_default="0")
    asset_id: Mapped[str | None] = mapped_column(ForeignKey("assets.id", ondelete="SET NULL"))
    locked_by: Mapped[str | None] = mapped_column(String(128))
    locked_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))
    run_after: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))
    error: Mapped[str | None] = mapped_column(Text)
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)
    updated_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)


class ManifestEventModel(Base):
    __tablename__ = "manifest_events"
    __table_args__ = (
        Index("ix_manifest_events_entity", "entity_type", "entity_id"),
        Index("ix_manifest_events_created_at", "created_at"),
    )

    id: Mapped[str] = mapped_column(String(64), primary_key=True)
    type: Mapped[str] = mapped_column(String(64), nullable=False)
    entity_type: Mapped[str] = mapped_column(String(64), nullable=False)
    entity_id: Mapped[str] = mapped_column(String(128), nullable=False)
    payload_json: Mapped[dict[str, Any]] = mapped_column("payload", JSON, nullable=False)
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)


class SettingModel(Base):
    __tablename__ = "settings"

    key: Mapped[str] = mapped_column(String(128), primary_key=True)
    value: Mapped[str] = mapped_column(String(2048), nullable=False)
    updated_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)


class SettingsMetaModel(Base):
    __tablename__ = "settings_meta"

    id: Mapped[int] = mapped_column(Integer, primary_key=True)
    revision: Mapped[int] = mapped_column(Integer, nullable=False, default=0)
    updated_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)


class SettingSecretReferenceModel(Base):
    __tablename__ = "setting_secret_references"

    key: Mapped[str] = mapped_column(String(128), primary_key=True)
    reference: Mapped[str | None] = mapped_column(String(256))
    configured: Mapped[bool] = mapped_column(Boolean, nullable=False, default=False)
    updated_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)


class SyncOutboxModel(Base):
    __tablename__ = "sync_outbox"
    __table_args__: ClassVar[tuple[Any, ...]] = (
        Index("ix_sync_outbox_space_id", "space_id"),
        {"sqlite_autoincrement": True},
    )

    seq: Mapped[int] = mapped_column(Integer, primary_key=True, autoincrement=True)
    op_id: Mapped[str] = mapped_column(String(64), nullable=False, unique=True)
    hlc: Mapped[str] = mapped_column(String(96), nullable=False)
    entity: Mapped[str] = mapped_column(String(32), nullable=False)
    entity_id: Mapped[str] = mapped_column(String(160), nullable=False)
    kind: Mapped[str] = mapped_column(String(16), nullable=False)
    fields_json: Mapped[dict[str, Any]] = mapped_column("fields", JSON, nullable=False)
    size_bytes: Mapped[int] = mapped_column(Integer, nullable=False)
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)
    space_id: Mapped[str] = _space_column()
    """The space whose Sync log publishes the op."""


class SyncFieldClockModel(Base):
    __tablename__ = "sync_field_clocks"

    space_id: Mapped[str] = mapped_column(String(64), primary_key=True)
    entity: Mapped[str] = mapped_column(String(32), primary_key=True)
    entity_id: Mapped[str] = mapped_column(String(160), primary_key=True)
    field: Mapped[str] = mapped_column(String(64), primary_key=True)
    hlc: Mapped[str] = mapped_column(String(96), nullable=False)


class SyncPurgedModel(Base):
    __tablename__ = "sync_purged"

    space_id: Mapped[str] = mapped_column(String(64), primary_key=True)
    entity: Mapped[str] = mapped_column(String(32), primary_key=True)
    entity_id: Mapped[str] = mapped_column(String(160), primary_key=True)
    hlc: Mapped[str] = mapped_column(String(96), nullable=False)
    purged_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)


class SyncAppliedBatchModel(Base):
    __tablename__ = "sync_applied_batches"

    space_id: Mapped[str] = mapped_column(String(64), primary_key=True)
    batch_id: Mapped[str] = mapped_column(String(64), primary_key=True)
    message_id: Mapped[int] = mapped_column(BigInteger, nullable=False)
    applied_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)


class SyncStateModel(Base):
    """Device-wide sync and device state; per-space keys live in `space_sync_state` (`domain.sync_state`)."""

    __tablename__ = "sync_state"

    key: Mapped[str] = mapped_column(String(128), primary_key=True)
    value: Mapped[str] = mapped_column(Text, nullable=False)
    updated_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)


class SpaceSyncStateModel(Base):
    """Sync state of one space: cursor, epoch floor, bootstrap, vault layout, keyring revision, ..."""

    __tablename__ = "space_sync_state"

    space_id: Mapped[str] = mapped_column(String(64), primary_key=True)
    key: Mapped[str] = mapped_column(String(128), primary_key=True)
    value: Mapped[str] = mapped_column(Text, nullable=False)
    updated_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)


class SpaceModel(Base):
    """Mounted spaces (contract `shared-spaces-contract.md` § 2). The `personal` row always exists."""

    __tablename__ = "spaces"

    id: Mapped[str] = mapped_column(String(64), primary_key=True)
    kind: Mapped[str] = mapped_column(String(16), nullable=False)
    name: Mapped[str | None] = mapped_column(String(255))
    color: Mapped[str | None] = mapped_column(String(16))
    role: Mapped[str] = mapped_column(String(16), nullable=False)
    owner_user_id: Mapped[int | None] = mapped_column(BigInteger)
    files_channel_id: Mapped[int | None] = mapped_column(BigInteger)
    sync_channel_id: Mapped[int | None] = mapped_column(BigInteger)
    state: Mapped[str] = mapped_column(String(16), nullable=False, default="active", server_default="active")
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)
    joined_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))
    ended_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))
    notify: Mapped[bool] = mapped_column(Boolean, nullable=False, default=True, server_default=text("1"))
    updated_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)


class SpaceMemberModel(Base):
    __tablename__ = "space_members"

    space_id: Mapped[str] = mapped_column(ForeignKey("spaces.id", ondelete="CASCADE"), primary_key=True)
    user_id: Mapped[int] = mapped_column(BigInteger, primary_key=True, autoincrement=False)
    name: Mapped[str] = mapped_column(String(255), nullable=False)
    username: Mapped[str | None] = mapped_column(String(64))
    role: Mapped[str] = mapped_column(String(16), nullable=False)
    sign_pub: Mapped[str] = mapped_column(String(128), nullable=False)
    box_pub: Mapped[str] = mapped_column(String(128), nullable=False)
    key_version: Mapped[int] = mapped_column(Integer, nullable=False)
    added_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)
    removed_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))
    left_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))
    verified_fingerprint: Mapped[str | None] = mapped_column(String(128))
    """Device-local."""
    avatar_checked_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))
    """Device-local."""


class SpaceInviteModel(Base):
    """Local view of the personal `space_invite` entity; the secret is in the key store (`space.invite.<id>`)."""

    __tablename__ = "space_invites"
    __table_args__ = (Index("ix_space_invites_space_id", "space_id"),)

    id: Mapped[str] = mapped_column(String(64), primary_key=True)
    space_id: Mapped[str] = mapped_column(ForeignKey("spaces.id", ondelete="CASCADE"), nullable=False)
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)
    expires_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)
    sync_link: Mapped[str | None] = mapped_column(String(255))
    files_link: Mapped[str | None] = mapped_column(String(255))
    state: Mapped[str] = mapped_column(String(16), nullable=False)
    approved_user_id: Mapped[int | None] = mapped_column(BigInteger)
    completed_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))


class SpaceInviteRequestModel(Base):
    """Join requests of one invite (device-local, refreshed from Telegram)."""

    __tablename__ = "space_invite_requests"

    invite_id: Mapped[str] = mapped_column(ForeignKey("space_invites.id", ondelete="CASCADE"), primary_key=True)
    user_id: Mapped[int] = mapped_column(BigInteger, primary_key=True, autoincrement=False)
    name: Mapped[str] = mapped_column(String(255), nullable=False)
    username: Mapped[str | None] = mapped_column(String(64))
    is_contact: Mapped[bool] = mapped_column(Boolean, nullable=False, default=False, server_default=text("0"))
    requested_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)
    state: Mapped[str] = mapped_column(String(16), nullable=False)


class SpaceJoinModel(Base):
    """Joins this device started (device-local); the link secret and new member keys are in the key store."""

    __tablename__ = "space_joins"

    id: Mapped[str] = mapped_column(String(64), primary_key=True)
    space_id: Mapped[str] = mapped_column(String(64), nullable=False)
    invite_id: Mapped[str] = mapped_column(String(64), nullable=False)
    name: Mapped[str] = mapped_column(String(255), nullable=False)
    color: Mapped[str | None] = mapped_column(String(16))
    owner_name: Mapped[str | None] = mapped_column(String(255))
    owner_user_id: Mapped[int | None] = mapped_column(BigInteger)
    state: Mapped[str] = mapped_column(String(24), nullable=False)
    error_code: Mapped[str | None] = mapped_column(String(64))
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)
    expires_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)
    updated_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)


class SpaceEventModel(Base):
    """What other members did per day (device-local), for "Novedades" and notifications."""

    __tablename__ = "space_events"

    space_id: Mapped[str] = mapped_column(String(64), primary_key=True)
    user_id: Mapped[int] = mapped_column(BigInteger, primary_key=True, autoincrement=False)
    day: Mapped[str] = mapped_column(String(10), primary_key=True)
    kind: Mapped[str] = mapped_column(String(16), primary_key=True)
    count: Mapped[int] = mapped_column(Integer, nullable=False, default=0, server_default=text("0"))
    last_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)
    sample_asset_ids: Mapped[list[str]] = mapped_column(JSON, nullable=False, default=list)


class DeviceModel(Base):
    __tablename__ = "devices"

    id: Mapped[str] = mapped_column(String(64), primary_key=True)
    name: Mapped[str] = mapped_column(String(255), nullable=False)
    platform: Mapped[str] = mapped_column(String(32), nullable=False)
    public_key: Mapped[str] = mapped_column(String(128), nullable=False)
    telegram_auth_hash: Mapped[int | None] = mapped_column(BigInteger)
    added_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)
    last_seen_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))
    removed_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))
    is_current: Mapped[bool] = mapped_column(Boolean, nullable=False, default=False, server_default=text("0"))
    introduced_by: Mapped[str | None] = mapped_column(String(64))
    """Device-local: id of the device whose sync data first created this row here; NULL when created locally."""
    first_seen_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))
    reviewed_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))
    """Device-local: when the person acknowledged a device first seen through sync (or it predates this device)."""


class BackupSourceModel(Base):
    __tablename__ = "backup_sources"
    __table_args__ = (Index("ix_backup_sources_space_id", "space_id"),)

    id: Mapped[str] = mapped_column(String(64), primary_key=True)
    path: Mapped[str] = mapped_column(String(4096), nullable=False, unique=True)
    label: Mapped[str] = mapped_column(String(255), nullable=False)
    enabled: Mapped[bool] = mapped_column(Boolean, nullable=False, default=True, server_default=text("1"))
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)
    updated_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)
    last_scan_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))
    error_code: Mapped[str | None] = mapped_column(String(64))
    kind: Mapped[str] = mapped_column(String(16), nullable=False, default="folder", server_default="folder")
    bucket_id: Mapped[str | None] = mapped_column(String(64))
    since_ms: Mapped[int | None] = mapped_column(BigInteger)
    bucket_kind: Mapped[str | None] = mapped_column(String(24))
    one_shot: Mapped[bool] = mapped_column(Boolean, nullable=False, default=False, server_default=text("0"))
    space_id: Mapped[str] = _space_column()
    """Destination space of the backed-up files."""


class BackupSeenBucketModel(Base):
    """MediaStore buckets already shown to the person (drives `BackupSuggestion.is_new`). Device-local."""

    __tablename__ = "backup_seen_buckets"

    bucket_id: Mapped[str] = mapped_column(String(64), primary_key=True)
    first_seen_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))
    acknowledged: Mapped[bool] = mapped_column(Boolean, nullable=False, default=False, server_default=text("0"))


class MediaStoreCursorModel(Base):
    """Last MediaStore generation scanned per volume (incremental backup diff). Device-local."""

    __tablename__ = "media_store_cursor"

    volume: Mapped[str] = mapped_column(String(64), primary_key=True)
    generation: Mapped[int] = mapped_column(BigInteger, nullable=False)
    updated_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))


class BackupFileModel(Base):
    __tablename__ = "backup_files"
    __table_args__ = (
        Index("ix_backup_files_state", "state"),
        Index("ix_backup_files_source_key", "source_id", "source_key"),
    )

    source_id: Mapped[str] = mapped_column(ForeignKey("backup_sources.id", ondelete="CASCADE"), primary_key=True)
    relative_path: Mapped[str] = mapped_column(String(4096), primary_key=True)
    size_bytes: Mapped[int] = mapped_column(BigInteger, nullable=False)
    mtime_ns: Mapped[int] = mapped_column(BigInteger, nullable=False)
    sha256: Mapped[str | None] = mapped_column(String(64))
    asset_id: Mapped[str | None] = mapped_column(String(64))
    state: Mapped[str] = mapped_column(String(16), nullable=False)
    error_code: Mapped[str | None] = mapped_column(String(64))
    updated_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)
    source_key: Mapped[str | None] = mapped_column(String(64))


class UploadSessionModel(Base):
    __tablename__ = "upload_sessions"
    __table_args__ = (Index("ix_upload_sessions_space_id", "space_id"),)

    id: Mapped[str] = mapped_column(String(64), primary_key=True)
    asset_id: Mapped[str | None] = mapped_column(String(64))
    blob_ref_id: Mapped[str | None] = mapped_column(String(64))
    source_path: Mapped[str] = mapped_column(String(4096), nullable=False)
    blob_kind: Mapped[str] = mapped_column(String(32), nullable=False)
    epoch: Mapped[int] = mapped_column(Integer, nullable=False)
    file_salt: Mapped[bytes] = mapped_column(LargeBinary(16), nullable=False)
    nonce_prefix: Mapped[bytes] = mapped_column(LargeBinary(7), nullable=False)
    segment_size: Mapped[int] = mapped_column(Integer, nullable=False)
    plaintext_size: Mapped[int] = mapped_column(BigInteger, nullable=False)
    ciphertext_size: Mapped[int] = mapped_column(BigInteger, nullable=False)
    completed_parts: Mapped[list[dict[str, Any]]] = mapped_column(JSON, nullable=False)
    state: Mapped[str] = mapped_column(String(16), nullable=False)
    error_code: Mapped[str | None] = mapped_column(String(64))
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)
    updated_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)
    space_id: Mapped[str] = _space_column()
    """Space whose keyring encrypts the upload."""


class CacheEntryModel(Base):
    __tablename__ = "cache_entries"
    __table_args__ = (Index("ix_cache_entries_last_accessed_at", "last_accessed_at"),)

    blob_ref_id: Mapped[str] = mapped_column(String(64), primary_key=True)
    path: Mapped[str] = mapped_column(String(4096), nullable=False)
    size_bytes: Mapped[int] = mapped_column(BigInteger, nullable=False)
    last_accessed_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)
    pinned: Mapped[bool] = mapped_column(Boolean, nullable=False, default=False, server_default=text("0"))


class InboxItemModel(Base):
    __tablename__ = "inbox_items"

    message_id: Mapped[int] = mapped_column(BigInteger, primary_key=True, autoincrement=False)
    state: Mapped[str] = mapped_column(String(16), nullable=False)
    asset_id: Mapped[str | None] = mapped_column(String(64))
    error_code: Mapped[str | None] = mapped_column(String(64))
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)
    updated_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)


class ContentImportModel(Base):
    """Android fd imports (`api/android-endpoints.md` §4), kept across process restarts. Device-local."""

    __tablename__ = "content_imports"
    __table_args__ = (
        Index("ix_content_imports_finished_at", "finished_at"),
        Index("ix_content_imports_space_id", "space_id"),
    )

    id: Mapped[str] = mapped_column(String(64), primary_key=True)
    owner: Mapped[str] = mapped_column(String(64), nullable=False)
    """Process that runs it; another process's unfinished import lost its fds."""
    folder_id: Mapped[str | None] = mapped_column(String(64))
    album_id: Mapped[str | None] = mapped_column(String(64))
    created_at: Mapped[datetime] = mapped_column(DateTime(timezone=True), nullable=False)
    finished_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))
    dismissed_at: Mapped[datetime | None] = mapped_column(DateTime(timezone=True))
    space_id: Mapped[str] = _space_column()


class ContentImportItemModel(Base):
    __tablename__ = "content_import_items"

    import_id: Mapped[str] = mapped_column(ForeignKey("content_imports.id", ondelete="CASCADE"), primary_key=True)
    client_index: Mapped[int] = mapped_column(Integer, primary_key=True, autoincrement=False)
    status: Mapped[str] = mapped_column(String(16), nullable=False)
    asset_id: Mapped[str | None] = mapped_column(String(64))
    error_code: Mapped[str | None] = mapped_column(String(64))
