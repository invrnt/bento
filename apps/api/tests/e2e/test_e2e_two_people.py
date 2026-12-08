"""Two people on one fake Telegram cloud: each instance's QR signs in to its own person's account."""

from __future__ import annotations

from collections.abc import Iterator

import pytest
from tests.e2e.harness import World, sigterm_as_interrupt

pytestmark = pytest.mark.e2e


@pytest.fixture
def world(tmp_path_factory: pytest.TempPathFactory) -> Iterator[World]:
    world = World(tmp_path_factory.mktemp("e2e-people"))
    with sigterm_as_interrupt():
        try:
            yield world
        finally:
            world.stop()


def test_each_person_signs_in_to_their_own_account(world: World) -> None:
    ana = world.person("ana").device("laptop", start=False).start(worker=False)
    carlos = world.person("carlos").device("laptop", start=False).start(worker=False)
    assert ana.root == world.root / "ana" / "laptop" and carlos.name == "carlos-laptop"

    ana.sign_in_with_qr()
    carlos.sign_in_with_qr()

    ana_account = ana.get("/account")["account"]
    carlos_account = carlos.get("/account")["account"]
    assert (ana_account["user_id"], ana_account["display_name"]) == (777000001, "Ana Demo")
    assert (carlos_account["user_id"], carlos_account["display_name"]) == (777000002, "Carlos Ruiz")
