"""Export conformance vectors from the Python reference implementation for the Rust engine.

Writes `apps/engine/conformance/<name>.json`, read by the `#[cfg(test)]` modules of `apps/engine` (Rust migration,
docs/architecture/rust-migration.md § Invariants). Everything is deterministic: fixed keys and nonces, and wherever
the Python code draws randomness it gets a `DeterministicRandom` (SHA-256 in counter mode) that the Rust tests
implement byte for byte, so both sides consume the same random stream in the same order.

Run from `apps/api`:

    uv run python scripts/export_conformance.py
"""

from __future__ import annotations

import asyncio
import hashlib
import json
import math
import os
import struct
import sys
import tempfile
import zlib
from collections.abc import Callable
from pathlib import Path
from typing import Any
from unittest import mock

from cryptography.hazmat.primitives.asymmetric.x25519 import X25519PrivateKey, X25519PublicKey
from spake2 import SPAKE2_A, SPAKE2_B

from bento.adapters.security import (
    SAS_EMOJIS,
    LocalAesGcmEncryptionAdapter,
    PairingCryptoFactory,
    PairingCryptoSession,
    StreamingBlobCipher,
    VaultCrypto,
    WrappedFileKeyStore,
    decode_encryption_key,
    verify_commitment,
)
from bento.adapters.security.pairing_crypto import pairing_commitment, sas_from_bits
from bento.adapters.security.primitives import b64url_decode, b64url_encode, hkdf_sha256, hmac_sha256, vault_subkey
from bento.adapters.security.stream_aead import blob_file_key, blob_header_digest, encode_blob_header
from bento.adapters.security.vault_crypto import grant_auth_key, recovery_wrap_key
from bento.domain import sync_codec, thumbnail_pack
from bento.domain.errors import DomainError
from bento.domain.pairing import PairingRole
from bento.domain.security import BlobCipherParams, KeyPurpose, SealPurpose, VaultKeyring
from bento.domain.vault import canonical_json

OUTPUT = Path(__file__).resolve().parents[2] / "engine" / "conformance"
VAULT_ID = "vlt_kat"
PAIRING_PASSWORD = b"MXR9T4WA"
OTHER_PAIRING_PASSWORD = b"MXR9T4WB"


class DeterministicRandom:
    """Reproducible byte stream: SHA-256(seed || u64 BE counter) blocks, consumed in order.

    Same algorithm as `tests/unit/security/crypto_support.py` and the Rust `test_support::DeterministicRandom`.
    """

    def __init__(self, seed: bytes) -> None:
        self._seed = seed
        self._counter = 0
        self._buffer = b""

    def __call__(self, size: int) -> bytes:
        while len(self._buffer) < size:
            self._buffer += hashlib.sha256(self._seed + self._counter.to_bytes(8, "big")).digest()
            self._counter += 1
        chunk, self._buffer = self._buffer[:size], self._buffer[size:]
        return chunk


def pattern(size: int) -> bytes:
    """Plaintext used by every blob vector: `i % 251` (Rust: `test_support::pattern`)."""
    return bytes(index % 251 for index in range(size))


def keyring() -> VaultKeyring:
    return VaultKeyring(vault_id=VAULT_ID, current_epoch=2, keys={1: bytes(range(32)), 2: bytes(range(32, 64))})


def keyring_json(value: VaultKeyring) -> dict[str, Any]:
    return {
        "vault_id": value.vault_id,
        "current_epoch": value.current_epoch,
        "keys": {str(epoch): key.hex() for epoch, key in sorted(value.keys.items())},
    }


def outcome(call: Callable[[], Any]) -> dict[str, Any]:
    """Run `call` and describe its result or the domain error it raised (`{"error": code, "what": ...}`)."""
    try:
        value = call()
    except DomainError as exc:
        error: dict[str, Any] = {"error": exc.code}
        if "what" in exc.details:
            error["what"] = exc.details["what"]
        return error
    except ValueError as exc:  # non-domain errors (e.g. the no-op adapter) are only tagged
        return {"error": type(exc).__name__}
    if isinstance(value, bytes):
        return {"ok": value.hex()}
    if isinstance(value, tuple):
        return {"ok": list(value)}
    return {"ok": value}


# Primitives


def export_primitives() -> dict[str, Any]:
    hkdf_cases = [
        (bytes(range(32)), None, b"bento/v1/sync", 32),
        (bytes(range(32)), b"", b"bento/v1/blob", 32),
        (b"\x0b" * 22, bytes(range(13)), bytes(range(0xF0, 0xFA)), 42),  # RFC 5869 A.1
        (bytes(range(80)), bytes(range(0x60, 0xB0)), bytes(range(0xB0, 0x100)), 82),  # RFC 5869 A.2
        (b"\x0b" * 22, None, b"", 42),  # RFC 5869 A.3 (salt absent)
        (bytes(range(20)), b"vault", b"bento/v1/pairing/sas", 3),
        (b"", None, b"", 32),
    ]
    hmac_cases = [
        (b"", b""),
        (bytes(32), b"host-confirm"),
        (b"\x0b" * 20, b"Hi There"),  # RFC 4231 case 1
        (b"Jefe", b"what do ya want for nothing?"),  # RFC 4231 case 2
        (b"\xaa" * 131, b"Test Using Larger Than Block-Size Key - Hash Key First"),  # RFC 4231 case 6
    ]
    decode_inputs = [
        "",
        "AA",
        "AAA",
        "AAAA",
        "AA==",
        "AA=",
        "AAA=",
        "AA===",
        "A",
        "A=",
        "AB",
        "AB==",
        "_-_-",
        "+/+/",
        "AAAA====",
        " AA",
        "AA ",
        "ñ",
        "QUJD",
        "QUJDRA",
        "QUJDRA==",
        b64url_encode(bytes(range(32))),
    ]
    labels = [purpose.value for purpose in KeyPurpose] + ["pairing"]
    rings = [keyring(), VaultKeyring(vault_id="vlt_ñandú", current_epoch=1, keys={1: b"\x07" * 32})]
    return {
        "hkdf_sha256": [
            {
                "ikm": ikm.hex(),
                "salt": None if salt is None else salt.hex(),
                "info": info.hex(),
                "length": length,
                "okm": hkdf_sha256(ikm, salt=salt, info=info, length=length).hex(),
            }
            for ikm, salt, info, length in hkdf_cases
        ],
        "hmac_sha256": [
            {"key": key.hex(), "message": message.hex(), "mac": hmac_sha256(key, message).hex()}
            for key, message in hmac_cases
        ],
        "b64url_encode": [
            {"data": data.hex(), "text": b64url_encode(data)}
            for data in (b"", b"\x00", b"\xff\xfe", b"abc", b"abcd", b"\xfb\xff\xbf", bytes(range(32)))
        ],
        "b64url_decode": [{"text": text, **outcome(lambda text=text: b64url_decode(text))} for text in decode_inputs],
        "vault_subkey": [
            {
                "keyring": keyring_json(ring),
                "label": label,
                "epoch": epoch,
                "key": vault_subkey(ring, label, epoch).hex(),
            }
            for ring in rings
            for label in labels
            for epoch in sorted(ring.keys)
        ],
        "constants": {"KEY_BYTES": 32, "NONCE_BYTES": 12, "TAG_BYTES": 16, "U32_MAX": 0xFFFFFFFF},
    }


# Legacy v1 envelopes (aes_gcm)


def export_aes_gcm(tmp: Path) -> dict[str, Any]:
    key = bytes(range(32))
    key_id = "primary"
    real_urandom = os.urandom
    vectors: list[dict[str, Any]] = []
    for size in (0, 1, 15, 16, 17, 1000, 1024 * 1024, 1024 * 1024 + 5):
        nonce = DeterministicRandom(f"aes-gcm-{size}".encode())(12)
        source = tmp / f"legacy-plain-{size}"
        source.write_bytes(pattern(size))
        adapter = LocalAesGcmEncryptionAdapter(key=key, key_id=key_id, temp_dir=tmp / "legacy")

        def fake_urandom(count: int, nonce: bytes = nonce) -> bytes:
            return nonce if count == 12 else real_urandom(count)

        with mock.patch("os.urandom", fake_urandom):
            encrypted, metadata = asyncio.run(adapter.encrypt(str(source)))
        ciphertext = Path(encrypted).read_bytes()
        decrypted = asyncio.run(adapter.decrypt(encrypted, metadata))
        assert Path(decrypted).read_bytes() == pattern(size)
        entry: dict[str, Any] = {
            "plaintext_size": size,
            "nonce": nonce.hex(),
            "metadata": {
                "mode": metadata.mode.value,
                "key_id": metadata.key_id,
                "nonce": metadata.nonce,
                "tag": metadata.tag,
            },
            "ciphertext_size": len(ciphertext),
            "ciphertext_sha256": hashlib.sha256(ciphertext).hexdigest(),
            "header": ciphertext[: 9 + 1 + len(key_id) + 12].hex(),
        }
        if size <= 1000:
            entry["ciphertext"] = ciphertext.hex()
        vectors.append(entry)
    decode_cases = ["", "AAAA", b64url_encode(key), b64url_encode(key) + "==", "  " + b64url_encode(key) + "\n", "A"]
    return {
        "key": key.hex(),
        "key_id": key_id,
        "magic": b"BENTOENC\x01".hex(),
        "envelopes": vectors,
        "decode_encryption_key": [
            {"text": text, **outcome(lambda text=text: decode_encryption_key(text))} for text in decode_cases
        ],
    }


# Blob format v2 (stream_aead)


def export_stream_aead(tmp: Path) -> dict[str, Any]:
    ring = keyring()
    params = BlobCipherParams(
        epoch=1, file_salt=bytes(range(100, 116)), nonce_prefix=bytes(range(200, 207)), segment_size=4096
    )
    cipher = StreamingBlobCipher(segment_size=4096)
    blobs: list[dict[str, Any]] = []
    for size in (0, 1, 4095, 4096, 4097, 8192, 9000, 3 * 4096 + 1):
        source = tmp / f"plain-{size}"
        destination = tmp / f"blob-{size}"
        source.write_bytes(pattern(size))
        result = asyncio.run(cipher.encrypt_file(source, destination, keyring=ring, params=params))
        ciphertext = destination.read_bytes()
        entry: dict[str, Any] = {
            "plaintext_size": result.plaintext_size,
            "ciphertext_size": result.ciphertext_size,
            "plaintext_sha256": result.plaintext_sha256,
            "ciphertext_sha256": hashlib.sha256(ciphertext).hexdigest(),
        }
        if size <= 4097:
            entry["ciphertext"] = ciphertext.hex()
        blobs.append(entry)

    big = (tmp / "blob-9000").read_bytes()

    async def read(offset: int, length: int) -> bytes:
        return big[offset : offset + length]

    ranges = []
    for start, length in ((0, 0), (0, 1), (4095, 2), (4096, 4096), (100, 8900), (8999, 1), (0, 9000), (8192, 808)):
        data = asyncio.run(
            cipher.decrypt_range(read, ciphertext_size=len(big), start=start, length=length, keyring=ring)
        )
        ranges.append({"start": start, "length": length, "sha256": hashlib.sha256(data).hexdigest()})

    random_params = StreamingBlobCipher(random_bytes=DeterministicRandom(b"blob-params")).new_params(ring)

    legacy_key = bytes(range(32))
    legacy_source = tmp / "legacy-source"
    legacy_source.write_bytes(pattern(5000))
    legacy_adapter = LocalAesGcmEncryptionAdapter(key=legacy_key, key_id="primary", temp_dir=tmp / "legacy-v1")
    legacy_path, _ = asyncio.run(legacy_adapter.encrypt(str(legacy_source)))
    legacy_ciphertext = Path(legacy_path).read_bytes()
    legacy_plain_sha = asyncio.run(
        StreamingBlobCipher(legacy_keys={"primary": legacy_key}).decrypt_file(
            Path(legacy_path), tmp / "legacy-plain", keyring=ring
        )
    )

    sizes = []
    for plaintext_size, segment_size in ((0, 4096), (1, 4096), (4096, 4096), (4097, 4096), (10**9, 1024 * 1024)):
        sizes.append(
            {
                "plaintext_size": plaintext_size,
                "segment_size": segment_size,
                "ciphertext_size": cipher.ciphertext_size(plaintext_size, segment_size),
            }
        )
    header = encode_blob_header(params)
    return {
        "keyring": keyring_json(ring),
        "params": {
            "epoch": params.epoch,
            "file_salt": params.file_salt.hex(),
            "nonce_prefix": params.nonce_prefix.hex(),
            "segment_size": params.segment_size,
        },
        "header": header.hex(),
        "header_digest": blob_header_digest(header),
        "file_keys": {str(epoch): blob_file_key(ring, epoch, params.file_salt).hex() for epoch in (1, 2)},
        "blobs": blobs,
        "range_source_plaintext_size": 9000,
        "ranges": ranges,
        "new_params": {
            "seed": "blob-params",
            "epoch": random_params.epoch,
            "file_salt": random_params.file_salt.hex(),
            "nonce_prefix": random_params.nonce_prefix.hex(),
            "segment_size": random_params.segment_size,
        },
        "ciphertext_sizes": sizes,
        "legacy_v1": {
            "key_id": "primary",
            "key": legacy_key.hex(),
            "plaintext_size": 5000,
            "ciphertext": legacy_ciphertext.hex(),
            "plaintext_sha256": legacy_plain_sha,
        },
    }


# Vault crypto


def export_vault_crypto() -> dict[str, Any]:
    ring = keyring()
    fixed = VaultCrypto()

    generator = VaultCrypto(random_bytes=DeterministicRandom(b"gen-keyring"))
    generated = generator.generate_keyring("vlt_gen")
    rotated = generator.rotate_keyring(generated)

    envelopes = []
    for purpose in SealPurpose:
        seed = f"envelope-{purpose.name.lower()}"
        crypto = VaultCrypto(random_bytes=DeterministicRandom(seed.encode()))
        plaintext, aad = b"envelope payload \xe2\x9c\x93", b"aad"
        envelopes.append(
            {
                "purpose": purpose.value,
                "name": purpose.name.lower(),
                "seed": seed,
                "plaintext": plaintext.hex(),
                "aad": aad.hex(),
                "envelope": crypto.seal(ring, purpose, plaintext, aad=aad).hex(),
            }
        )
    epoch_one = VaultKeyring(vault_id=VAULT_ID, current_epoch=1, keys={1: bytes(range(32))})
    old_envelope = VaultCrypto(random_bytes=DeterministicRandom(b"envelope-old")).seal(
        epoch_one, SealPurpose.SYNC, b"old ops"
    )

    json_payload = {"bento": "sync-batch", "v": 1, "ops": [{"filename": "café ✓.jpg", "favorite": True, "n": -3}]}
    json_crypto = VaultCrypto(random_bytes=DeterministicRandom(b"seal-json"))
    json_envelope = json_crypto.seal_json(ring, SealPurpose.SYNC, json_payload, aad=b"batch")
    bomb = VaultCrypto(random_bytes=DeterministicRandom(b"bomb")).seal(
        ring, SealPurpose.SNAPSHOT, zlib.compress(b"[" + b"0," * 10_000 + b"0]")
    )
    bad_payloads = []
    for index, raw in enumerate((b"not zlib", zlib.compress(b"{not json"), zlib.compress(b"{}") + b"trailing")):
        sealed = VaultCrypto(random_bytes=DeterministicRandom(f"bad-json-{index}".encode())).seal(
            ring, SealPurpose.SNAPSHOT, raw
        )
        bad_payloads.append(sealed.hex())

    unsigned = canonical_json({"bento": "vault-header", "v": 1, "vault_id": VAULT_ID, "current_epoch": 2})

    recovery = VaultCrypto(random_bytes=DeterministicRandom(b"recovery"))
    code = recovery.generate_recovery_code()
    wrap = recovery.wrap_for_recovery(ring, code)
    secret = recovery_wrap_secret(code)
    normalize_inputs = [
        code,
        code.lower(),
        code.replace("-", ""),
        code.replace("-", " "),
        "  " + code.replace("-", "  -  ") + "\n",
        code.replace("0", "O").replace("1", "I"),
        code.replace("1", "l"),
        code.replace("-", "‑"),
        code.replace("-", "—"),
        code.replace("-", "−"),
        code[:-1],
        code + "0",
        "",
        "U" + code[1:],
        "é" + code[1:],
        "З" + code[1:],
        code[:-1] + ("0" if code[-1] != "0" else "1"),
    ]

    device = VaultCrypto(random_bytes=DeterministicRandom(b"device"))
    identity = device.generate_device_identity()
    sealed_crypto = VaultCrypto(random_bytes=DeterministicRandom(b"sealed"))
    sealed = sealed_crypto.seal_for_device(identity.public_key, b"sealed keyring", aad=VAULT_ID.encode())

    grants = VaultCrypto(random_bytes=DeterministicRandom(b"keys-grant"))
    sender, recipient = grants.generate_device_identity(), grants.generate_device_identity()

    b32 = b64url_encode(bytes(32)).encode()
    br = b64url_encode(bytes(range(32))).encode()
    invalid_keyrings = [
        b"",
        b"not json",
        b"\xff\xfe",
        b"[]",
        b'{"vault_id":"v","current_epoch":1}',
        b'{"vault_id":"v","current_epoch":1,"keys":{"1":"AAAA"}}',
        b'{"vault_id":"v","current_epoch":true,"keys":{"1":"' + b32 + b'"}}',
        b'{"vault_id":"v","current_epoch":2,"keys":{"1":"' + b32 + b'"}}',
        b'{"vault_id":"v","current_epoch":1,"keys":{"01":"' + b32 + b'"}}',
        b'{"vault_id":"v","current_epoch":1,"keys":{"1":"' + b32 + b'*"}}',
        b'{"vault_id":"","current_epoch":1,"keys":{"1":"' + b32 + b'"}}',
        b'{"vault_id":"v","current_epoch":1,"keys":{"1":"' + b32 + b'"},"x":1}',
        b'{"vault_id":"v","current_epoch":1.0,"keys":{"1":"' + b32 + b'"}}',
        b'{"vault_id":"v","current_epoch":4294967296,"keys":{"4294967296":"' + b32 + b'"}}',
    ]
    invalid_identities = [
        b"",
        b"{}",
        b'{"v":2,"device_id":"dev_1","private_key":"' + br + b'"}',
        b'{"v":1,"device_id":"bad","private_key":"' + br + b'"}',
        b'{"v":1,"device_id":"dev_1","private_key":"' + b64url_encode(bytes(31)).encode() + b'"}',
        b'{"v":1,"device_id":"dev_1","private_key":"!!"}',
        b'{"v":1,"device_id":7,"private_key":"' + br + b'"}',
    ]
    for payload in invalid_keyrings:
        assert "error" in outcome(lambda payload=payload: fixed.keyring_from_bytes(payload))
    for payload in invalid_identities:
        assert "error" in outcome(lambda payload=payload: fixed.device_identity_from_bytes(payload))

    x25519 = []
    for index in range(4):
        private = DeterministicRandom(f"x25519-{index}".encode())(32)
        public = X25519PrivateKey.from_private_bytes(private).public_key().public_bytes_raw()
        x25519.append({"private": private.hex(), "public": public.hex()})
    first = X25519PrivateKey.from_private_bytes(bytes.fromhex(x25519[0]["private"]))
    shared = first.exchange(X25519PublicKey.from_public_bytes(bytes.fromhex(x25519[1]["public"])))

    return {
        "keyring": keyring_json(ring),
        "keyring_json": fixed.keyring_to_bytes(ring).decode(),
        "generated": {
            "seed": "gen-keyring",
            "vault_id": "vlt_gen",
            "keyring": keyring_json(generated),
            "rotated": keyring_json(rotated),
            "keyring_json": generator.keyring_to_bytes(rotated).decode(),
        },
        "envelopes": envelopes,
        "old_epoch_envelope": {"seed": "envelope-old", "envelope": old_envelope.hex(), "plaintext": b"old ops".hex()},
        "seal_json": {
            "seed": "seal-json",
            "payload": json_payload,
            "aad": b"batch".hex(),
            "canonical": canonical_json(json_payload).decode(),
            "envelope": json_envelope.hex(),
            "compressed": fixed.open(ring, SealPurpose.SYNC, json_envelope, aad=b"batch").hex(),
        },
        "open_json_bomb": {"envelope": bomb.hex(), "items": 10_001, "small_limit": 1024},
        "open_json_invalid": bad_payloads,
        "header_mac": {"unsigned": unsigned.decode(), "mac": fixed.header_mac(ring, unsigned)},
        "recovery": {
            "seed": "recovery",
            "code": code,
            "secret": secret.hex(),
            "wrap_key": recovery_wrap_key(secret, VAULT_ID).hex(),
            "wrap": {"alg": wrap.alg, "nonce": wrap.nonce, "wrapped_keyring": wrap.wrapped_keyring},
        },
        "recovery_normalize": [
            {"input": text, **outcome(lambda text=text: fixed.normalize_recovery_code(text))}
            for text in normalize_inputs
        ],
        "device_identity": {
            "seed": "device",
            "device_id": identity.device_id,
            "private_key": identity.private_key.hex(),
            "public_key": identity.public_key.hex(),
            "serialized": fixed.device_identity_to_bytes(identity).decode(),
        },
        "sealed_box": {
            "seed": "sealed",
            "plaintext": b"sealed keyring".hex(),
            "aad": VAULT_ID.encode().hex(),
            "sealed": sealed.hex(),
        },
        "grant_auth": {
            "seed": "keys-grant",
            "sender": fixed.device_identity_to_bytes(sender).decode(),
            "recipient": fixed.device_identity_to_bytes(recipient).decode(),
            "payload": b"keys grant payload".hex(),
            "key": grant_auth_key(sender, recipient.public_key).hex(),
            "auth": fixed.grant_auth(sender, recipient.public_key, b"keys grant payload"),
        },
        "invalid_keyrings": [payload.hex() for payload in invalid_keyrings],
        "invalid_device_identities": [payload.hex() for payload in invalid_identities],
        "x25519": {"keys": x25519, "shared_0_1": shared.hex()},
    }


def recovery_wrap_secret(code: str) -> bytes:
    alphabet = "0123456789ABCDEFGHJKMNPQRSTVWXYZ"
    bits = int("".join(f"{alphabet.index(char):05b}" for char in code.replace("-", "")), 2)
    return (bits >> 20).to_bytes(20, "big")


# Pairing


def _pairing_exchange(host_password: bytes, guest_password: bytes, label: str) -> dict[str, Any]:
    host_entropy = DeterministicRandom(f"{label}-host".encode())
    guest_entropy = DeterministicRandom(f"{label}-guest".encode())
    host_bytes, guest_bytes = DeterministicRandom(f"{label}-host".encode())(64), DeterministicRandom(
        f"{label}-guest".encode()
    )(64)
    host = PairingCryptoSession(PairingRole.HOST, host_password, random_bytes=host_entropy)
    guest = PairingCryptoSession(PairingRole.GUEST, guest_password, random_bytes=guest_entropy)
    host_hello, guest_hello = host.start(), guest.start()
    host.finish(guest_hello)
    guest.finish(host_hello)

    raw_host = SPAKE2_A(
        host_password, idA=b"bento-host", idB=b"bento-guest", entropy_f=DeterministicRandom(f"{label}-host".encode())
    )
    raw_guest = SPAKE2_B(
        guest_password, idA=b"bento-host", idB=b"bento-guest", entropy_f=DeterministicRandom(f"{label}-guest".encode())
    )
    assert b"\x01" + raw_host.start() == host_hello
    assert b"\x01" + raw_guest.start() == guest_hello
    host_key = raw_host.finish(guest_hello[1:])
    guest_key = raw_guest.finish(host_hello[1:])

    entry: dict[str, Any] = {
        "host_password": host_password.decode(),
        "guest_password": guest_password.decode(),
        "host_seed": f"{label}-host",
        "guest_seed": f"{label}-guest",
        "host_entropy": host_bytes.hex(),
        "guest_entropy": guest_bytes.hex(),
        "host_hello": host_hello.hex(),
        "guest_hello": guest_hello.hex(),
        "host_key": host_key.hex(),
        "guest_key": guest_key.hex(),
        "host_confirmation": host.confirmation().hex(),
        "guest_confirmation": guest.confirmation().hex(),
        "host_sas": list(host.sas()),
        "guest_sas": list(guest.sas()),
    }
    if host_key == guest_key:
        guest.verify_peer_confirmation(host.confirmation())
        host.verify_peer_confirmation(guest.confirmation())
        g2h = [{"type": "join_request", "device_name": "Portátil · Linux", "n": index} for index in range(3)]
        h2g = [{"type": "vault_grant", "vault_id": "vlt_1", "n": index, "ok": True} for index in range(2)]
        entry["g2h"] = [
            {"message": message, "canonical": canonical_json(message).decode(), "frame": guest.encrypt_message(message).hex()}
            for message in g2h
        ]
        entry["h2g"] = [
            {"message": message, "canonical": canonical_json(message).decode(), "frame": host.encrypt_message(message).hex()}
            for message in h2g
        ]
        entry["direction_keys"] = {
            "h2g": hkdf_sha256(host_key, salt=None, info=b"bento/v1/pairing/h2g").hex(),
            "g2h": hkdf_sha256(host_key, salt=None, info=b"bento/v1/pairing/g2h").hex(),
        }
        entry["sas_bits"] = hkdf_sha256(host_key, salt=None, info=b"bento/v1/pairing/sas", length=3).hex()
    return entry


def export_pairing_crypto() -> dict[str, Any]:
    exchange = _pairing_exchange(PAIRING_PASSWORD, PAIRING_PASSWORD, "spake2")
    mismatch = _pairing_exchange(PAIRING_PASSWORD, OTHER_PAIRING_PASSWORD, "spake2-mismatch")
    assert mismatch["host_key"] != mismatch["guest_key"]

    bad_frames = [b"", b"\x01", b"\x02" + bytes(33), b"\x01" + bytes(33), b"\x01garbage", b"\x01A" + b"\xff" * 32, b"\x01A"]
    bad_results = []
    for frame in bad_frames:
        session = PairingCryptoFactory().guest_session(PAIRING_PASSWORD)
        session.start()
        bad_results.append({"frame": frame.hex(), **outcome(lambda frame=frame, session=session: session.finish(frame))})

    sas_cases = [b"\x00\x00\x00", b"\xff\xff\xff", bytes((0b00000100, 0b00100000, 0b11000100)), b"\x12\x34\x56"]

    guest_device_key = bytes(range(1, 33))
    commitments = []
    for eph, device, request_id in (
        (bytes(range(32)), guest_device_key, "req_7f3a"),
        (bytes(range(32, 64)), guest_device_key, "req_kat_ñ"),
    ):
        commitments.append(
            {
                "eph_pub": eph.hex(),
                "device_public_key": device.hex(),
                "request_id": request_id,
                "commitment": pairing_commitment(eph_pub=eph, device_public_key=device, request_id=request_id),
            }
        )
    assert all(
        verify_commitment(
            case["commitment"],
            eph_pub=bytes.fromhex(case["eph_pub"]),
            device_public_key=bytes.fromhex(case["device_public_key"]),
            request_id=case["request_id"],
        )
        for case in commitments
    )

    fallback = PairingCryptoFactory(random_bytes=DeterministicRandom(b"fallback"))
    first, second = fallback.fallback_keys(), fallback.fallback_keys()
    request_id = "req_kat_ñ"
    transcript = {
        "request_id": request_id,
        "guest_device_public_key": guest_device_key,
        "guest_ephemeral_public_key": first.public_key(),
        "host_ephemeral_public_key": second.public_key(),
    }
    guest_sas = first.sas_with(second.public_key(), **transcript)
    assert guest_sas == second.sas_with(first.public_key(), **transcript)
    grant_key = first.grant_key_with(second.public_key(), **transcript)
    grant = second.seal_grant(first.public_key(), b"sealed keyring", **transcript)
    assert first.open_grant(second.public_key(), grant, **transcript) == b"sealed keyring"

    return {
        "host_id": b"bento-host".decode(),
        "guest_id": b"bento-guest".decode(),
        "exchange": exchange,
        "mismatch": mismatch,
        "bad_spake2_frames": bad_results,
        "sas_from_bits": [{"bits": bits.hex(), "sas": list(sas_from_bits(bits))} for bits in sas_cases],
        "sas_emojis": list(SAS_EMOJIS),
        "commitments": commitments,
        "fallback": {
            "seed": "fallback",
            "public_keys": [first.public_key().hex(), second.public_key().hex()],
            "request_id": request_id,
            "guest_device_public_key": guest_device_key.hex(),
            "commitment": first.commitment(device_public_key=guest_device_key, request_id=request_id),
            "sas": list(guest_sas),
            "grant_key": grant_key.hex(),
            "sealed_keyring": b"sealed keyring".hex(),
            "grant": grant.hex(),
        },
    }


# Key store


def export_key_store(tmp: Path) -> dict[str, Any]:
    wrapping_key = bytes(range(64, 96))
    entries = []
    for name, value in (("vault.keyring", b"key store secret"), ("telegram.session", bytes(range(256))), ("a", b"")):
        seed = f"keystore-{name}"
        store = WrappedFileKeyStore(tmp / "secure", wrapping_key, random_bytes=DeterministicRandom(seed.encode()))
        asyncio.run(store.put(name, value))
        raw = (tmp / "secure" / f"{name}.bin").read_bytes()
        assert asyncio.run(store.get(name)) == value
        entries.append({"name": name, "value": value.hex(), "seed": seed, "file": raw.hex()})
    valid_names = ["a", "vault.keyring", "x" * 64, "a-b_c.d", "0"]
    invalid_names = ["", "x" * 65, "UPPER", "a/b", "../x", "a b", "é", "a\\b"]
    return {
        "wrapping_key": wrapping_key.hex(),
        "wrapping_key_file": (b64url_encode(wrapping_key) + "\n"),
        "entries": entries,
        "valid_names": valid_names,
        "invalid_names": invalid_names,
        "file_mode": "0600",
        "directory_mode": "0700",
    }


# Domain codecs


def export_sync_codec() -> dict[str, Any]:
    decode_inputs = ["", "AA", "AAA", "AAAA", "AA==", "A", "AB", "_-_-", "+/+/", "ñ", "QUJDRA", b64url_encode(b"\xfb\xff")]
    vectors = [[0.0], [1.0, -2.5, 0.1], [3.4028234663852886e38, -0.0, 1e-45]]
    decode_vector_cases = [
        (sync_codec.encode_vector([1.0, 2.0]), 2),
        (sync_codec.encode_vector([1.0, 2.0]), 3),
        (sync_codec.encode_vector([1.0]), 0),
        (sync_codec.b64url_encode(struct.pack("<f", math.nan)), 1),
        (sync_codec.b64url_encode(struct.pack("<f", math.inf)), 1),
        ("AA==", 1),
    ]
    return {
        "b64url_encode": [
            {"data": data.hex(), "text": sync_codec.b64url_encode(data)}
            for data in (b"", b"\x00", b"\xfb\xff\xbf", bytes(range(10)))
        ],
        "b64url_decode": [
            {"text": text, **outcome(lambda text=text: sync_codec.b64url_decode(text))} for text in decode_inputs
        ],
        "encode_vector": [{"vector": vector, "text": sync_codec.encode_vector(vector)} for vector in vectors],
        "decode_vector": [
            {
                "text": text,
                "dimensions": dimensions,
                **outcome(lambda text=text, dimensions=dimensions: list(sync_codec.decode_vector(text, dimensions))),
            }
            for text, dimensions in decode_vector_cases
        ],
    }


def export_thumbnail_pack() -> dict[str, Any]:
    webp = b"RIFF\x10\x00\x00\x00WEBPVP8 " + bytes(range(8))
    jpeg = b"\xff\xd8\xff\xe0" + bytes(range(20)) + b"\xff\xd9"
    inputs = [
        thumbnail_pack.PackEntryInput("ast_b", 256, 192, thumbnail_pack.PackFormat.WEBP, webp),
        thumbnail_pack.PackEntryInput("ast_a", 70000, -5, thumbnail_pack.PackFormat.JPEG, jpeg),
        thumbnail_pack.PackEntryInput("ast_ñ", 1, 1, thumbnail_pack.PackFormat.JPEG, b"\x01"),
    ]
    pack = thumbnail_pack.encode_pack(inputs)
    parsed = thumbnail_pack.decode_pack_index(pack)

    def mutate(index: int, value: int) -> bytes:
        data = bytearray(pack)
        data[index] = value
        return bytes(data)

    invalid = [
        b"",
        pack[:15],
        b"BTP2" + pack[4:],
        mutate(4, 2),
        mutate(5, 1),
        mutate(15, 1),
        pack[:-1],
        thumbnail_pack.HEADER_STRUCT.pack(b"BTP1", 1, 0, 0, 0, 0),
    ]
    encode_errors = [
        [],
        [thumbnail_pack.PackEntryInput("", 1, 1, thumbnail_pack.PackFormat.JPEG, b"x")],
        [thumbnail_pack.PackEntryInput("a" * 65, 1, 1, thumbnail_pack.PackFormat.JPEG, b"x")],
        [
            thumbnail_pack.PackEntryInput("a", 1, 1, thumbnail_pack.PackFormat.JPEG, b"x"),
            thumbnail_pack.PackEntryInput("a", 1, 1, thumbnail_pack.PackFormat.JPEG, b"y"),
        ],
        [thumbnail_pack.PackEntryInput("a", 1, 1, thumbnail_pack.PackFormat.JPEG, b"")],
    ]

    def entry_json(item: thumbnail_pack.PackEntryInput) -> dict[str, Any]:
        return {
            "asset_id": item.asset_id,
            "width": item.width,
            "height": item.height,
            "fmt": int(item.fmt),
            "data": item.data.hex(),
        }

    return {
        "inputs": [entry_json(item) for item in inputs],
        "pack": pack.hex(),
        "index": {
            "payload_offset": parsed.payload_offset,
            "total_bytes": parsed.total_bytes,
            "entries": [
                {
                    "asset_id": entry.asset_id,
                    "width": entry.width,
                    "height": entry.height,
                    "fmt": int(entry.fmt),
                    "offset": entry.offset,
                    "length": entry.length,
                    "data": thumbnail_pack.extract_entry(pack, entry, parsed.payload_offset).hex(),
                }
                for entry in parsed.entries
            ],
        },
        "invalid_packs": [
            {"pack": data.hex(), **outcome(lambda data=data: thumbnail_pack.decode_pack_index(data) and None)}
            for data in invalid
        ],
        "encode_errors": [
            {
                "inputs": [entry_json(item) for item in items],
                **outcome(lambda items=items: thumbnail_pack.encode_pack(items)),
            }
            for items in encode_errors
        ],
        "sniff": [
            {"data": data.hex(), "fmt": int(thumbnail_pack.sniff_pack_format(data))}
            for data in (webp, jpeg, b"RIFF", b"")
        ],
    }


def main() -> int:
    OUTPUT.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="bento-conformance-") as directory:
        tmp = Path(directory)
        exports: dict[str, Callable[[], dict[str, Any]]] = {
            "primitives": export_primitives,
            "aes_gcm": lambda: export_aes_gcm(tmp),
            "stream_aead": lambda: export_stream_aead(tmp),
            "vault_crypto": export_vault_crypto,
            "pairing_crypto": export_pairing_crypto,
            "key_store": lambda: export_key_store(tmp),
            "sync_codec": export_sync_codec,
            "thumbnail_pack": export_thumbnail_pack,
        }
        for name, export in exports.items():
            vectors = export()
            path = OUTPUT / f"{name}.json"
            path.write_text(json.dumps(vectors, ensure_ascii=False, indent=2, sort_keys=True) + "\n", encoding="utf-8")
            print(f"wrote {path.relative_to(OUTPUT.parents[1])}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
