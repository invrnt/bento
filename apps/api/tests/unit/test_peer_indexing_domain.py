"""Pure domain unit tests for peer-device indexing eligibility, enriched metadata formatting, and settings."""

from __future__ import annotations

from datetime import UTC, datetime

import pytest

from bento.application.settings import resolve_effective_settings
from bento.domain.asset_sources import AssetSourceKind
from bento.domain.assets import (
    Asset,
    AssetKind,
    AssetMetadata,
    AssetMode,
    AssetOrigin,
    MediaSubtype,
    ProcessingState,
)
from bento.domain.indexing import (
    PEER_INDEXABLE_SOURCE_KINDS,
    AssetIndexingMetadata,
    can_index_asset,
    format_asset_metadata_text,
)
from bento.domain.settings import PersistedSettings, SettingApplyMode, SettingValueType
from bento.domain.settings_registry import (
    PLATFORM_DEFAULTS,
    SETTINGS_BY_ALIAS,
    SETTINGS_BY_KEY,
    is_hidden,
    platform_default,
)
from bento.infrastructure.settings import Settings, live_index_peer_assets, load_effective_settings

NOW = datetime(2026, 6, 1, 12, 0, tzinfo=UTC)


def _make_asset(
    *,
    asset_id: str = "asset_1",
    filename: str = "IMG_20260601.jpg",
    original_filename: str | None = None,
    mime_type: str = "image/jpeg",
    origin: AssetOrigin | None = AssetOrigin.DEVICE,
    taken_local: str | None = None,
    taken_at: datetime | None = None,
    media_subtype: MediaSubtype | None = None,
    camera_make: str | None = None,
    camera_model: str | None = None,
    exif: dict[str, object] | None = None,
) -> Asset:
    return Asset(
        id=asset_id,
        kind=AssetKind.IMAGE,
        mode=AssetMode.PHOTOS,
        folder_id=None,
        filename=filename,
        metadata=AssetMetadata(
            original_filename=original_filename if original_filename is not None else filename,
            mime_type=mime_type,
            size_bytes=1024,
            sha256="a" * 64,
            taken_local=taken_local,
            taken_at=taken_at,
            media_subtype=media_subtype,
            camera_make=camera_make,
            camera_model=camera_model,
            exif=exif,
        ),
        processing_state=ProcessingState.INDEXED,
        favorite=False,
        created_at=NOW,
        updated_at=NOW,
        origin=origin,
    )


# --------------------------------------------------------------------------------------
# can_index_asset & Telegram ToS guard


def test_peer_indexable_source_kinds_exclude_telegram() -> None:
    assert (
        frozenset(
            {
                AssetSourceKind.PHONE_FOLDER,
                AssetSourceKind.FOLDER_BACKUP,
                AssetSourceKind.UPLOAD,
                AssetSourceKind.SHARE,
            }
        )
        == PEER_INDEXABLE_SOURCE_KINDS
    )
    assert AssetSourceKind.TELEGRAM not in PEER_INDEXABLE_SOURCE_KINDS


@pytest.mark.parametrize("allow_peer_assets", [False, True])
@pytest.mark.parametrize(
    "source_kinds",
    [
        (),
        (AssetSourceKind.TELEGRAM,),
        (AssetSourceKind.PHONE_FOLDER,),
        (AssetSourceKind.UPLOAD,),
    ],
)
def test_local_device_asset_is_always_indexable(
    allow_peer_assets: bool,
    source_kinds: tuple[AssetSourceKind, ...],
) -> None:
    asset = _make_asset(origin=AssetOrigin.DEVICE)

    assert can_index_asset(asset, source_kinds, allow_peer_assets=allow_peer_assets) is True


@pytest.mark.parametrize("origin", [AssetOrigin.TELEGRAM_INBOX, AssetOrigin.TELEGRAM_IMPORT])
@pytest.mark.parametrize("allow_peer_assets", [False, True])
@pytest.mark.parametrize(
    "source_kinds",
    [
        (),
        (AssetSourceKind.TELEGRAM,),
        (AssetSourceKind.PHONE_FOLDER,),
        tuple(PEER_INDEXABLE_SOURCE_KINDS),
    ],
)
def test_local_telegram_assets_are_never_indexable(
    origin: AssetOrigin,
    allow_peer_assets: bool,
    source_kinds: tuple[AssetSourceKind, ...],
) -> None:
    asset = _make_asset(origin=origin)

    assert can_index_asset(asset, source_kinds, allow_peer_assets=allow_peer_assets) is False


@pytest.mark.parametrize(
    "source_kinds",
    [
        (),
        (AssetSourceKind.TELEGRAM,),
        (AssetSourceKind.PHONE_FOLDER,),
        (AssetSourceKind.FOLDER_BACKUP,),
        (AssetSourceKind.UPLOAD,),
        (AssetSourceKind.SHARE,),
        tuple(PEER_INDEXABLE_SOURCE_KINDS),
    ],
)
def test_peer_asset_is_rejected_when_allow_peer_assets_is_false(
    source_kinds: tuple[AssetSourceKind, ...],
) -> None:
    peer_asset = _make_asset(origin=None)

    assert can_index_asset(peer_asset, source_kinds) is False
    assert can_index_asset(peer_asset, source_kinds, allow_peer_assets=False) is False


def test_peer_asset_with_empty_source_kinds_fails_closed() -> None:
    peer_asset = _make_asset(origin=None)

    assert can_index_asset(peer_asset, (), allow_peer_assets=True) is False


def test_peer_asset_with_only_telegram_source_is_rejected() -> None:
    peer_asset = _make_asset(origin=None)

    assert can_index_asset(peer_asset, [AssetSourceKind.TELEGRAM], allow_peer_assets=True) is False


@pytest.mark.parametrize(
    "source_kind",
    [
        AssetSourceKind.PHONE_FOLDER,
        AssetSourceKind.FOLDER_BACKUP,
        AssetSourceKind.UPLOAD,
        AssetSourceKind.SHARE,
    ],
)
def test_peer_asset_with_device_source_kind_is_allowed_when_enabled(source_kind: AssetSourceKind) -> None:
    peer_asset = _make_asset(origin=None)

    assert can_index_asset(peer_asset, [source_kind], allow_peer_assets=True) is True


def test_peer_asset_with_mixed_telegram_and_device_source_is_allowed() -> None:
    peer_asset = _make_asset(origin=None)

    assert (
        can_index_asset(
            peer_asset,
            [AssetSourceKind.TELEGRAM, AssetSourceKind.PHONE_FOLDER],
            allow_peer_assets=True,
        )
        is True
    )


# --------------------------------------------------------------------------------------
# format_asset_metadata_text


def test_format_asset_metadata_text_includes_enriched_fields_and_context() -> None:
    asset = _make_asset(
        filename="factura_luz.png",
        original_filename="Screenshot_20260512_1830.png",
        mime_type="image/png",
        origin=None,
        taken_local="2026-05-12T18:30:45",
        taken_at=datetime(2026, 5, 11, 22, 0, tzinfo=UTC),
        media_subtype=MediaSubtype.SCREENSHOT,
        camera_make="Google",
        camera_model="Pixel 8",
        exif={"ISO": 200, "Ciudad": "Madrid"},
    )
    context = AssetIndexingMetadata(
        folder_name="Facturas",
        album_titles=("Casa 2026", "Recibos"),
        source_labels=("WhatsApp Images",),
        source_bucket_kinds=("screenshots", "messaging"),
    )

    text = format_asset_metadata_text(asset, context)

    assert "factura_luz.png" in text
    assert "Screenshot_20260512_1830.png" in text
    assert "2026-05-12" in text
    assert "2026-05-11" not in text  # taken_local takes precedence over taken_at
    assert "Captura de pantalla" in text
    assert "Facturas" in text
    assert "Casa 2026" in text
    assert "Recibos" in text
    assert "WhatsApp Images" in text
    assert "Capturas de pantalla" in text
    assert "Mensajes" in text
    assert "Google Pixel 8" in text
    assert "image/png" in text
    assert '{"Ciudad": "Madrid", "ISO": 200}' in text


def test_format_asset_metadata_text_deduplicates_identical_filenames() -> None:
    asset = _make_asset(
        filename="playa_verano.jpg",
        original_filename="playa_verano.jpg",
        mime_type="image/jpeg",
    )

    text = format_asset_metadata_text(asset)

    assert text == "playa_verano.jpg image/jpeg"
    assert text.count("playa_verano.jpg") == 1


def test_format_asset_metadata_text_falls_back_to_taken_at_when_taken_local_missing() -> None:
    asset = _make_asset(
        filename="montana.jpg",
        original_filename="montana.jpg",
        taken_local=None,
        taken_at=datetime(2025, 11, 3, 9, 15, tzinfo=UTC),
    )

    text = format_asset_metadata_text(asset, context=None)

    assert "2025-11-03" in text


@pytest.mark.parametrize(
    ("subtype", "expected_label"),
    [
        (MediaSubtype.SCREENSHOT, "Captura de pantalla"),
        (MediaSubtype.SCREEN_RECORDING, "Grabación de pantalla"),
        (MediaSubtype.PANORAMA, "Panorámica"),
        (MediaSubtype.MOTION_PHOTO, "Foto en movimiento"),
        (MediaSubtype.BURST, "Ráfaga"),
        (MediaSubtype.PHOTO, "photo"),
    ],
)
def test_format_asset_metadata_text_maps_media_subtypes(subtype: MediaSubtype, expected_label: str) -> None:
    asset = _make_asset(media_subtype=subtype)

    text = format_asset_metadata_text(asset)

    assert expected_label in text


@pytest.mark.parametrize(
    ("bucket_kind", "expected_label"),
    [
        ("camera", "Cámara"),
        ("screenshots", "Capturas de pantalla"),
        ("messaging", "Mensajes"),
        ("social", "Redes sociales"),
        ("downloads", "Descargas"),
        ("custom_bucket", "custom_bucket"),
    ],
)
def test_format_asset_metadata_text_maps_bucket_labels(bucket_kind: str, expected_label: str) -> None:
    asset = _make_asset()
    context = AssetIndexingMetadata(source_bucket_kinds=(bucket_kind,))

    text = format_asset_metadata_text(asset, context)

    assert expected_label in text


def test_format_asset_metadata_text_handles_minimal_asset_and_none_context() -> None:
    asset = _make_asset(
        filename="photo.webp",
        original_filename="photo.webp",
        mime_type="image/webp",
        taken_local=None,
        taken_at=None,
        media_subtype=None,
        camera_make=None,
        camera_model=None,
        exif=None,
    )

    text = format_asset_metadata_text(asset, None)

    assert text == "photo.webp image/webp"


# --------------------------------------------------------------------------------------
# Settings registry, platform defaults, visibility, and live helper


def test_index_peer_assets_registry_definition_and_platform_behavior() -> None:
    assert "index_peer_assets" in SETTINGS_BY_KEY
    definition = SETTINGS_BY_KEY["index_peer_assets"]

    assert definition.value_type == SettingValueType.BOOLEAN
    assert definition.default is True
    assert definition.group == "ai"
    assert definition.apply_mode == SettingApplyMode.LIVE
    assert definition.env_aliases == ("BENTO_INDEX_PEER_ASSETS",)
    assert SETTINGS_BY_ALIAS["BENTO_INDEX_PEER_ASSETS"].key == "index_peer_assets"
    assert definition.editable is True
    assert definition.secret is False
    assert definition.advanced is False

    assert platform_default("index_peer_assets", "auto") is True
    assert platform_default("index_peer_assets", "android") is False
    assert PLATFORM_DEFAULTS["android"]["index_peer_assets"] is False

    assert is_hidden("index_peer_assets", "android") is True
    assert is_hidden("index_peer_assets", "auto") is False
    assert is_hidden("index_peer_assets") is False


def test_index_peer_assets_settings_resolution_and_live_reader() -> None:
    assert Settings().index_peer_assets is True

    android_snapshot = resolve_effective_settings(
        persisted=PersistedSettings(),
        environ={},
        runtime_mode="desktop",
        policy_values={"platform": "android"},
    )
    auto_snapshot = resolve_effective_settings(
        persisted=PersistedSettings(),
        environ={},
        runtime_mode="desktop",
        policy_values={"platform": "auto"},
    )

    assert android_snapshot.values["index_peer_assets"].value is False
    assert auto_snapshot.values["index_peer_assets"].value is True

    # Android always returns False from live_index_peer_assets even if Settings has True.
    assert live_index_peer_assets(Settings(platform="android", index_peer_assets=True))() is False

    # Locked via environment: live reader returns the locked startup value without touching SQLite.
    locked = load_effective_settings(
        Settings(),
        environ={"BENTO_INDEX_PEER_ASSETS": "false"},
        persisted=PersistedSettings(),
    )
    assert locked.index_peer_assets is False
    assert live_index_peer_assets(locked)() is False
