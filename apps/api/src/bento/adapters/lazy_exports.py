"""Lazy package exports (PEP 562): a package's names import their submodule on first use.

Used by adapter packages whose light modules are imported by the standalone `bento-ocr` bundle, which excludes
SQLAlchemy and FastAPI: importing `bento.adapters.media.image_formats` must not import the SQLite catalogs.
"""

from __future__ import annotations

import sys
from collections.abc import Callable, Mapping
from importlib import import_module
from typing import Any


def lazy_exports(package: str, exports: Mapping[str, str]) -> Callable[[str], Any]:
    """A module `__getattr__` resolving each name in `exports` (name -> submodule) of `package` once."""

    def module_getattr(name: str) -> Any:
        submodule = exports.get(name)
        if submodule is None:
            raise AttributeError(f"module {package!r} has no attribute {name!r}")
        value = getattr(import_module(f"{package}.{submodule}"), name)
        setattr(sys.modules[package], name, value)
        return value

    return module_getattr
