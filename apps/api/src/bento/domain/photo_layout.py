from __future__ import annotations

import hashlib
from collections.abc import Collection
from datetime import date
from enum import StrEnum

PHOTOS_ROOT_NAME = "Fotos"
MONTH_NAMES_ES: tuple[str, ...] = (
    "enero",
    "febrero",
    "marzo",
    "abril",
    "mayo",
    "junio",
    "julio",
    "agosto",
    "septiembre",
    "octubre",
    "noviembre",
    "diciembre",
)

# Same prefix as `new_id("folder")` in adapters/repositories/folders.py.
_FOLDER_ID_PREFIX = "folder"
_ID_NAMESPACE = "bento/photo-layout/v1/"


class Placement(StrEnum):
    AUTO = "auto"
    MANUAL = "manual"


def _folder_id(key: str) -> str:
    digest = hashlib.sha256(f"{_ID_NAMESPACE}{key}".encode()).hexdigest()
    return f"{_FOLDER_ID_PREFIX}_{digest[:32]}"


def photo_folder_names(local_date: date) -> tuple[str, str, str]:
    year = f"{local_date.year:04d}"
    month = f"{year}-{local_date.month:02d} {MONTH_NAMES_ES[local_date.month - 1]}"
    return PHOTOS_ROOT_NAME, year, month


def photo_folder_ids(local_date: date) -> tuple[str, str, str]:
    year = f"{local_date.year:04d}"
    return (
        _folder_id("root"),
        _folder_id(year),
        _folder_id(f"{year}-{local_date.month:02d}"),
    )


def _split_extension(name: str) -> tuple[str, str]:
    dot = name.rfind(".")
    if dot <= 0 or dot == len(name) - 1:
        return name, ""
    return name[:dot], name[dot:]


def unique_filename(name: str, taken: Collection[str]) -> str:
    used = {item.casefold() for item in taken}
    if name.casefold() not in used:
        return name
    stem, extension = _split_extension(name)
    counter = 2
    while True:
        candidate = f"{stem} ({counter}){extension}"
        if candidate.casefold() not in used:
            return candidate
        counter += 1
