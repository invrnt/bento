from __future__ import annotations

from dataclasses import dataclass
from datetime import datetime
from enum import StrEnum

from bento.domain.media_buckets import BucketKind


class AssetSourceKind(StrEnum):
    PHONE_FOLDER = "phone_folder"
    FOLDER_BACKUP = "folder_backup"
    UPLOAD = "upload"
    SHARE = "share"
    TELEGRAM = "telegram"


@dataclass(frozen=True, slots=True)
class AssetSource:
    asset_id: str
    device_id: str
    kind: AssetSourceKind
    label: str | None
    bucket_kind: BucketKind | None
    added_at: datetime
