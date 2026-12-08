"""Pure helpers of the vault session: stored layout JSON, keyring merge, account check, recovery kit check."""

from __future__ import annotations

import hashlib
import json

from bento.domain.account import AccountStatus, TelegramAccount
from bento.domain.errors import IntegrityError, TelegramAccountError, ValidationFailedError
from bento.domain.security import VaultKeyring
from bento.domain.vault import VaultLayout

_CROCKFORD_ALIASES = str.maketrans({"O": "0", "I": "1", "L": "1"})


def authorized(status: AccountStatus) -> TelegramAccount:
    if not status.authorized or status.account is None:
        raise TelegramAccountError("telegram_not_authorized", "This device is not signed in to Telegram")
    return status.account


def merge_keyrings(first: VaultKeyring, second: VaultKeyring) -> VaultKeyring:
    for epoch in set(first.keys) & set(second.keys):
        if first.keys[epoch] != second.keys[epoch]:
            raise IntegrityError("vault_keyring")
    return VaultKeyring(
        vault_id=first.vault_id,
        current_epoch=max(first.current_epoch, second.current_epoch),
        keys={**first.keys, **second.keys},
    )


def layout_to_json(layout: VaultLayout, user_id: int) -> str:
    return json.dumps(
        {
            "vault_id": layout.vault_id,
            "files": layout.files_channel_id,
            "sync": layout.sync_channel_id,
            "inbox": layout.inbox_channel_id,
            "account_user_id": user_id,
        },
        sort_keys=True,
        separators=(",", ":"),
    )


def layout_from_json(raw: str) -> tuple[VaultLayout, int | None]:
    try:
        data = json.loads(raw)
        layout = VaultLayout(
            vault_id=str(data["vault_id"]),
            files_channel_id=int(data["files"]),
            sync_channel_id=int(data["sync"]),
            inbox_channel_id=int(data["inbox"]),
        )
        user_id = data.get("account_user_id")
        return layout, int(user_id) if user_id is not None else None
    except (KeyError, TypeError, ValueError) as exc:
        raise ValidationFailedError("Stored vault layout is invalid") from exc


def kit_check(vault_id: str, last_group: str) -> str:
    normalized = "".join(last_group.split()).replace("-", "").upper().translate(_CROCKFORD_ALIASES)
    return hashlib.sha256(f"bento/v1/recovery-kit-check:{vault_id}:{normalized}".encode()).hexdigest()
