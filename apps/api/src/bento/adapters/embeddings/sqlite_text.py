from __future__ import annotations

from sqlalchemy import select
from sqlalchemy.orm import Session, sessionmaker

from bento.adapters.search.sqlite_fts import preferred_text_rows
from bento.domain.indexing import AssetIndexingMetadata
from bento.infrastructure.db.engine import session_scope
from bento.infrastructure.db.models import (
    AlbumAssetModel,
    AlbumModel,
    AssetModel,
    AssetSourceModel,
    AssetTextModel,
    FolderModel,
)


class SQLiteEmbeddingTextCatalog:
    def __init__(self, session_factory: sessionmaker[Session]) -> None:
        self._session_factory = session_factory

    async def text_for_asset(self, asset_id: str) -> str | None:
        """Document text (text files, PDF text layers) first, then metadata; OCR text only without document text."""
        with session_scope(self._session_factory) as session:
            rows = session.execute(
                select(AssetTextModel.source, AssetTextModel.text)
                .where(AssetTextModel.asset_id == asset_id)
                .order_by(AssetTextModel.source.asc(), AssetTextModel.id.asc())
            ).all()
        texts = [text.strip() for _, text in preferred_text_rows([(source, text) for source, text in rows])]
        text = "\n".join(text for text in texts if text)
        return text or None


class SQLiteEmbeddingMetadataContext:
    """`EmbeddingMetadataContextPort` reading live folder, album, and source context for an asset."""

    def __init__(self, session_factory: sessionmaker[Session]) -> None:
        self._session_factory = session_factory

    async def metadata_context_for_asset(self, asset_id: str) -> AssetIndexingMetadata:
        with session_scope(self._session_factory) as session:
            folder_name = session.scalar(
                select(FolderModel.name)
                .join(AssetModel, AssetModel.folder_id == FolderModel.id)
                .where(AssetModel.id == asset_id, FolderModel.deleted_at.is_(None))
            )
            album_titles = tuple(
                title
                for title in session.scalars(
                    select(AlbumModel.title)
                    .join(AlbumAssetModel, AlbumAssetModel.album_id == AlbumModel.id)
                    .where(AlbumAssetModel.asset_id == asset_id, AlbumModel.deleted_at.is_(None))
                    .order_by(AlbumModel.title.asc(), AlbumModel.id.asc())
                )
                if title and title.strip()
            )
            source_rows = session.execute(
                select(AssetSourceModel.label, AssetSourceModel.bucket_kind).where(
                    AssetSourceModel.asset_id == asset_id
                )
            ).all()
        source_labels = tuple(sorted({label.strip() for label, _ in source_rows if label and label.strip()}))
        source_bucket_kinds = tuple(
            sorted({bucket.strip() for _, bucket in source_rows if bucket and bucket.strip()})
        )
        return AssetIndexingMetadata(
            folder_name=folder_name or None,
            album_titles=album_titles,
            source_labels=source_labels,
            source_bucket_kinds=source_bucket_kinds,
        )
