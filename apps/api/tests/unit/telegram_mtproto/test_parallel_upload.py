"""`upload_input_file`: parts go out several at a time and reassemble into exactly the file."""

from __future__ import annotations

import asyncio
import hashlib
from pathlib import Path
from typing import Any

from telethon import types
from telethon.tl.functions.upload import SaveBigFilePartRequest, SaveFilePartRequest

from bento.adapters.telegram_mtproto import upload
from bento.adapters.telegram_mtproto.upload import PART_SIZE, upload_input_file


class Recorder:
    """Answers part requests and tracks how many were in flight at once.

    With `release_at`, every request waits until that many are in flight together (then all proceed), so the
    parallelism check does not depend on timer resolution (about 15 ms on Windows). Otherwise it answers after a
    short delay.
    """

    def __init__(self, fail_first: int = 0, release_at: int = 0) -> None:
        self.parts: dict[int, bytes] = {}
        self.in_flight = 0
        self.max_in_flight = 0
        self.kinds: set[type] = set()
        self._fail = fail_first
        self._release_at = release_at
        self._released = asyncio.Event()

    async def __call__(self, request: Any) -> bool:
        self.kinds.add(type(request))
        self.in_flight += 1
        self.max_in_flight = max(self.max_in_flight, self.in_flight)
        try:
            if self._release_at:
                if self.in_flight >= self._release_at:
                    self._released.set()
                await asyncio.wait_for(self._released.wait(), timeout=5)
            else:
                await asyncio.sleep(0.01)
            if self._fail:
                self._fail -= 1
                raise ConnectionError("lost")
            self.parts[request.file_part] = bytes(request.bytes)
            return True
        finally:
            self.in_flight -= 1


def test_a_big_file_uploads_its_parts_in_parallel_and_in_order(tmp_path: Path, monkeypatch: Any) -> None:
    monkeypatch.setattr(upload, "BIG_FILE_BYTES", PART_SIZE * 2)  # keep the test file small
    data = bytes(range(256)) * (PART_SIZE * 5 // 256) + b"tail"
    source = tmp_path / "blob"
    source.write_bytes(data)
    client = Recorder(release_at=4)
    progress: list[float] = []

    async def report(sent: float, total: float) -> None:
        progress.append(sent)

    handle = asyncio.run(upload_input_file(client, source, name="x.bpart", parallel=4, progress=report))

    assert isinstance(handle, types.InputFileBig) and handle.parts == 6 and handle.name == "x.bpart"
    assert client.kinds == {SaveBigFilePartRequest}
    assert b"".join(client.parts[index] for index in range(6)) == data
    assert client.max_in_flight == 4
    assert progress[-1] == len(data) and progress == sorted(progress)


def test_a_small_file_carries_its_md5_and_survives_a_lost_part(tmp_path: Path, monkeypatch: Any) -> None:
    monkeypatch.setattr(upload.asyncio, "sleep", _no_sleep(asyncio.sleep))
    source = tmp_path / "small"
    source.write_bytes(b"s" * 1000)
    client = Recorder(fail_first=1)

    handle = asyncio.run(upload_input_file(client, source))

    assert isinstance(handle, types.InputFile) and handle.parts == 1 and handle.name == "small"
    assert handle.md5_checksum == hashlib.md5(b"s" * 1000).hexdigest()  # noqa: S324
    assert client.kinds == {SaveFilePartRequest} and client.parts[0] == b"s" * 1000


def _no_sleep(real: Any) -> Any:
    async def sleep(delay: float, *args: Any) -> Any:
        return await real(min(delay, 0.01), *args)

    return sleep
