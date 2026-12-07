"""File names safe to store and show: no directories, control characters or reserved device names."""

from __future__ import annotations

import re
import unicodedata
from pathlib import Path, PurePath

# ext4, APFS and most other file systems cap a single name at 255 bytes, not characters.
MAX_FILENAME_BYTES = 255

_CONTROL_CHARS = re.compile(r"[\x00-\x1f\x7f]")
_WINDOWS_RESERVED_NAMES = {
    "CON",
    "PRN",
    "AUX",
    "NUL",
    *(f"COM{number}" for number in range(1, 10)),
    *(f"LPT{number}" for number in range(1, 10)),
}
_ZERO_WIDTH_JOINER = "\u200d"
_EMOJI_MODIFIERS = range(0x1F3FB, 0x1F400)


def sanitize_filename(filename: str) -> str:
    name = PurePath(filename.replace("\\", "/")).name
    name = _CONTROL_CHARS.sub("", name).strip().strip(".")
    name = name.replace("/", "_").replace("\\", "_")
    if not name:
        name = "upload"
    if _is_reserved(name):
        name = f"_{name}"
    name = _fit_byte_limit(name)
    if _is_reserved(name):
        name = _fit_byte_limit(f"_{name}")
    return name


def _is_reserved(name: str) -> bool:
    return name.split(".", maxsplit=1)[0].upper() in _WINDOWS_RESERVED_NAMES


def _utf8_size(text: str) -> int:
    return len(text.encode("utf-8", errors="surrogatepass"))


def _fit_byte_limit(name: str) -> str:
    """Shorten `name` to `MAX_FILENAME_BYTES` UTF-8 bytes by cutting the stem and keeping the (multi-)suffix.

    When the whole suffix leaves no room for the stem, its leading parts are dropped; a name whose last suffix alone
    does not fit is cut like a name without one.
    """
    if _utf8_size(name) <= MAX_FILENAME_BYTES:
        return name
    suffixes = Path(name).suffixes
    while suffixes:
        suffix = "".join(suffixes)
        stem = _truncate_utf8(name[: len(name) - len(suffix)], MAX_FILENAME_BYTES - _utf8_size(suffix))
        if stem:
            return f"{stem}{suffix}"
        suffixes.pop(0)
    return _truncate_utf8(name, MAX_FILENAME_BYTES)


def _truncate_utf8(text: str, max_bytes: int) -> str:
    """The longest prefix of `text` within `max_bytes` UTF-8 bytes; it never splits a character.

    The cut also moves back so a base character does not lose its combining marks, emoji modifiers or zero-width
    joined parts, unless that would leave nothing.
    """
    size = 0
    for index, char in enumerate(text):
        size += _utf8_size(char)
        if size > max_bytes:
            cut = index
            break
    else:
        return text
    boundary = cut
    while boundary > 0 and (_extends_previous(text[boundary]) or text[boundary - 1] == _ZERO_WIDTH_JOINER):
        boundary -= 1
    return text[: boundary or cut]


def _extends_previous(char: str) -> bool:
    return (
        char == _ZERO_WIDTH_JOINER or ord(char) in _EMOJI_MODIFIERS or unicodedata.category(char) in {"Mn", "Mc", "Me"}
    )
