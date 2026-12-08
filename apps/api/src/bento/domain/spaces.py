"""Library spaces (architecture `shared-spaces.md`): the personal space and, later, shared spaces.

Stage 32 only mounts the personal space (`personal`): every vault-scoped table row and sync state key carries a
`space_id`, and every `space` parameter accepts only `personal`. Not to be confused with embedding spaces
(`domain/smart_search.py`), which reuse the word for vector indexes.
"""

from __future__ import annotations

from collections.abc import Mapping
from dataclasses import dataclass
from enum import StrEnum
from typing import Any

from bento.domain.errors import DomainError

PERSONAL_SPACE_ID = "personal"
"""Local id of this person's own vault, the space every existing row belongs to."""
ALL_SPACES = "all"
"""`space` value of the routes that may search every mounted space (`GET /search`, `GET /activity`)."""
SPACE_ID_PARAM = "space_id"
"""Key of the space in job payloads; jobs queued before 0015 have none and belong to the personal space."""

MAX_SHARED_SPACES = 4
MAX_SPACE_MEMBERS = 10
MAX_OPEN_INVITES = 20
INVITE_LIFETIME_DAYS = 7
SPACE_NAME_MAX_CHARS = 40


class SpaceKind(StrEnum):
    PERSONAL = "personal"
    SHARED = "shared"


class SpaceRole(StrEnum):
    OWNER = "owner"
    MEMBER = "member"


class SpaceState(StrEnum):
    ACTIVE = "active"
    BOOTSTRAPPING = "bootstrapping"
    LEFT = "left"
    REMOVED = "removed"
    CLOSED = "closed"


@dataclass(frozen=True, slots=True)
class SpaceInfo:
    """A mounted space as this device knows it (the `spaces` row)."""

    space_id: str
    kind: SpaceKind
    role: SpaceRole
    state: SpaceState = SpaceState.ACTIVE
    name: str | None = None
    color: str | None = None


PERSONAL_SPACE = SpaceInfo(space_id=PERSONAL_SPACE_ID, kind=SpaceKind.PERSONAL, role=SpaceRole.OWNER)


class SpaceNotFoundError(DomainError):
    def __init__(self, space_id: str) -> None:
        super().__init__("space_not_found", "Space not found", {"space_id": space_id})


class SpaceNotReadyError(DomainError):
    def __init__(self, space_id: str) -> None:
        super().__init__("space_not_ready", "Space is not ready on this device", {"space_id": space_id})


class SpaceMismatchError(DomainError):
    """A request mixes two spaces (a parent of another space, a move across spaces)."""

    def __init__(self, space_id: str, other_space_id: str) -> None:
        super().__init__(
            "space_mismatch",
            "The item belongs to another space",
            {"space_id": space_id, "parent_space_id": other_space_id},
        )


def resolve_space(value: str | None, *, allow_all: bool = False) -> str:
    """The space a request addresses. Empty means the personal space; `all` only where the route allows it.

    Only the personal space exists until shared spaces ship (contract § 1): any other id is `space_not_found`.
    """
    space_id = (value or "").strip() or PERSONAL_SPACE_ID
    if space_id == PERSONAL_SPACE_ID or (allow_all and space_id == ALL_SPACES):
        return space_id
    raise SpaceNotFoundError(space_id)


def job_space_id(payload: Mapping[str, Any] | None) -> str:
    """The space a job acts in; jobs queued before migration 0015 carry none and belong to `personal`."""
    value = (payload or {}).get(SPACE_ID_PARAM)
    return value if isinstance(value, str) and value else PERSONAL_SPACE_ID


def with_space(payload: Mapping[str, Any], space_id: str = PERSONAL_SPACE_ID) -> dict[str, Any]:
    """A job payload that names its space."""
    return {**payload, SPACE_ID_PARAM: space_id}
