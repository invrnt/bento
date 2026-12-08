from __future__ import annotations

import asyncio

import pytest
from fastapi.testclient import TestClient
from starlette.applications import Starlette
from starlette.routing import WebSocketRoute
from starlette.websockets import WebSocket, WebSocketDisconnect
from tests.integration.db.support import migrated_session_factory

from bento import __version__
from bento.adapters import process_secrets
from bento.infrastructure.settings import Settings
from bento.interfaces.desktop.security import DesktopSecurityConfig, DesktopSecurityMiddleware
from bento.interfaces.http.main import create_app

TOKEN = "desktop-test-token-with-more-than-32-characters"
ORIGIN = "bento://app"
ENVIRON = {
    "BENTO_DESKTOP_API_TOKEN": TOKEN,
    "BENTO_DESKTOP_ORIGIN": ORIGIN,
}


def _desktop_client(tmp_path) -> TestClient:
    data_dir = tmp_path / "data"
    (data_dir / "db").mkdir(parents=True)
    migrated_session_factory(data_dir / "db")
    app = create_app(
        Settings(data_dir=str(data_dir), runtime_mode="desktop"),
        desktop_environ=ENVIRON,
    )
    return TestClient(app)


def test_desktop_mode_refuses_to_start_without_per_launch_credentials(tmp_path) -> None:
    settings = Settings(data_dir=str(tmp_path), runtime_mode="desktop")

    with pytest.raises(RuntimeError, match="BENTO_DESKTOP_API_TOKEN"):
        create_app(settings, desktop_environ={})


def test_desktop_api_requires_exact_origin_and_bearer_on_every_route(tmp_path) -> None:
    client = _desktop_client(tmp_path)

    assert client.get("/api/health").status_code == 403
    assert client.get("/api/health", headers={"Origin": ORIGIN}).status_code == 401
    assert (
        client.get(
            "/api/health",
            headers={"Origin": "bento://hostile", "Authorization": f"Bearer {TOKEN}"},
        ).status_code
        == 403
    )
    assert (
        client.get(
            "/api/health",
            headers={"Origin": ORIGIN, "Authorization": "Bearer incorrect"},
        ).status_code
        == 401
    )

    response = client.get(
        "/api/health",
        headers={"Origin": ORIGIN, "Authorization": f"Bearer {TOKEN}"},
    )
    assert response.status_code == 200


def test_desktop_preflight_accepts_only_the_configured_origin(tmp_path) -> None:
    client = _desktop_client(tmp_path)
    headers = {
        "Origin": ORIGIN,
        "Access-Control-Request-Method": "GET",
        "Access-Control-Request-Headers": "authorization",
    }

    response = client.options("/api/health", headers=headers)

    assert response.status_code == 200
    assert response.headers["access-control-allow-origin"] == ORIGIN
    assert client.options("/api/health", headers={**headers, "Origin": "bento://hostile"}).status_code == 400


def test_authenticated_readiness_reports_only_fixed_runtime_metadata(tmp_path) -> None:
    client = _desktop_client(tmp_path)

    response = client.get(
        "/api/desktop/readiness",
        headers={"Origin": ORIGIN, "Authorization": f"Bearer {TOKEN}"},
    )

    assert response.status_code == 200
    assert response.json() == {"status": "ready", "version": __version__}
    assert str(tmp_path) not in response.text
    assert TOKEN not in response.text


def test_readiness_stays_unavailable_until_database_is_migrated(tmp_path) -> None:
    data_dir = tmp_path / "data"
    client = TestClient(
        create_app(
            Settings(data_dir=str(data_dir), runtime_mode="desktop"),
            desktop_environ=ENVIRON,
        )
    )

    response = client.get(
        "/api/desktop/readiness",
        headers={"Origin": ORIGIN, "Authorization": f"Bearer {TOKEN}"},
    )

    assert response.status_code == 503
    assert response.json() == {"status": "starting", "code": "database_not_migrated"}


def test_headless_mode_keeps_existing_unauthenticated_contract(tmp_path) -> None:
    client = TestClient(create_app(Settings(data_dir=str(tmp_path), runtime_mode="headless")))

    response = client.get("/api/health")

    assert response.status_code == 200


def test_desktop_token_is_read_from_the_process_private_holder(tmp_path) -> None:
    data_dir = tmp_path / "data"
    (data_dir / "db").mkdir(parents=True)
    migrated_session_factory(data_dir / "db")
    process_secrets.clear()
    process_secrets.adopt_environment_secrets(("BENTO_DESKTOP_API_TOKEN",), {"BENTO_DESKTOP_API_TOKEN": TOKEN})
    try:
        app = create_app(
            Settings(data_dir=str(data_dir), runtime_mode="desktop"),
            desktop_environ={"BENTO_DESKTOP_ORIGIN": ORIGIN},
        )
    finally:
        process_secrets.clear()
    client = TestClient(app)

    assert client.get("/api/health", headers={"Origin": ORIGIN}).status_code == 401
    assert client.get("/api/health", headers={"Origin": ORIGIN, "Authorization": f"Bearer {TOKEN}"}).status_code == 200


CLI_TOKEN = "desktop-cli-token-with-more-than-32-characters"


def _desktop_cli_client(tmp_path) -> TestClient:
    data_dir = tmp_path / "data"
    (data_dir / "db").mkdir(parents=True)
    migrated_session_factory(data_dir / "db")
    app = create_app(
        Settings(data_dir=str(data_dir), runtime_mode="desktop"),
        desktop_environ={**ENVIRON, "BENTO_DESKTOP_CLI_TOKEN": CLI_TOKEN},
    )
    return TestClient(app)


def test_cli_token_is_accepted_only_without_an_origin(tmp_path) -> None:
    client = _desktop_cli_client(tmp_path)
    cli = {"Authorization": f"Bearer {CLI_TOKEN}"}

    assert client.get("/api/health", headers=cli).status_code == 200
    assert client.post("/api/drive/folders/ensure", headers=cli, json={"path": "/CLI"}).status_code == 200
    for origin in (ORIGIN, "bento://hostile", "null"):
        rejected = client.get("/api/health", headers={**cli, "Origin": origin})
        assert rejected.status_code == 403, origin
        assert rejected.json()["detail"]["code"] == "desktop_origin_rejected"

    missing = client.get("/api/health")
    assert missing.status_code == 401 and missing.headers["www-authenticate"] == "Bearer"
    assert client.get("/api/health", headers={"Authorization": "Bearer incorrect"}).status_code == 401
    # The renderer token is not valid without its exact origin.
    assert client.get("/api/health", headers={"Authorization": f"Bearer {TOKEN}"}).status_code == 401
    # The renderer path is unchanged.
    assert client.get("/api/health", headers={"Origin": ORIGIN, "Authorization": f"Bearer {TOKEN}"}).status_code == 200
    assert client.get("/api/health", headers={"Origin": ORIGIN}).status_code == 401


def test_without_cli_token_requests_without_origin_stay_rejected(tmp_path) -> None:
    client = _desktop_client(tmp_path)

    assert client.get("/api/health", headers={"Authorization": f"Bearer {CLI_TOKEN}"}).status_code == 403
    assert client.get("/api/health", headers={"Authorization": f"Bearer {TOKEN}"}).status_code == 403


def test_short_cli_token_refuses_to_start(tmp_path) -> None:
    with pytest.raises(RuntimeError, match="BENTO_DESKTOP_CLI_TOKEN"):
        create_app(
            Settings(data_dir=str(tmp_path), runtime_mode="desktop"),
            desktop_environ={**ENVIRON, "BENTO_DESKTOP_CLI_TOKEN": "short"},
        )


def test_cli_token_is_read_from_the_process_private_holder(tmp_path) -> None:
    data_dir = tmp_path / "data"
    (data_dir / "db").mkdir(parents=True)
    migrated_session_factory(data_dir / "db")
    process_secrets.clear()
    process_secrets.adopt_environment_secrets(("BENTO_DESKTOP_CLI_TOKEN",), {"BENTO_DESKTOP_CLI_TOKEN": CLI_TOKEN})
    try:
        app = create_app(Settings(data_dir=str(data_dir), runtime_mode="desktop"), desktop_environ=ENVIRON)
    finally:
        process_secrets.clear()

    assert TestClient(app).get("/api/health", headers={"Authorization": f"Bearer {CLI_TOKEN}"}).status_code == 200


CLI_TOKEN = "desktop-cli-token-with-more-than-32-characters"


def _desktop_websocket_client() -> TestClient:
    async def echo(websocket: WebSocket) -> None:
        await websocket.accept()
        await websocket.send_text("ok")
        await websocket.close()

    config = DesktopSecurityConfig(token=TOKEN, origin=ORIGIN, cli_token=CLI_TOKEN)
    app = DesktopSecurityMiddleware(Starlette(routes=[WebSocketRoute("/ws", echo)]), config=config)
    return TestClient(app)


@pytest.mark.parametrize(
    "headers",
    [
        {},
        {"Origin": ORIGIN},
        {"Origin": ORIGIN, "Authorization": "Bearer wrong"},
        {"Origin": "bento://hostile", "Authorization": f"Bearer {TOKEN}"},
        {"Origin": ORIGIN, "Authorization": f"Bearer {CLI_TOKEN}"},
        {"Authorization": f"Bearer {TOKEN}"},
    ],
)
def test_desktop_websocket_handshake_needs_the_same_origin_and_token(headers: dict[str, str]) -> None:
    client = _desktop_websocket_client()
    with pytest.raises(WebSocketDisconnect) as closed, client.websocket_connect("/ws", headers=headers):
        pass
    assert closed.value.code == 1008


def test_desktop_websocket_accepts_renderer_and_cli_credentials() -> None:
    client = _desktop_websocket_client()
    for headers in ({"Origin": ORIGIN, "Authorization": f"Bearer {TOKEN}"}, {"Authorization": f"Bearer {CLI_TOKEN}"}):
        with client.websocket_connect("/ws", headers=headers) as websocket:
            assert websocket.receive_text() == "ok"


def test_desktop_middleware_rejects_unknown_scope_types() -> None:
    config = DesktopSecurityConfig(token=TOKEN, origin=ORIGIN)
    calls: list[str] = []

    async def inner(scope, receive, send) -> None:
        calls.append(scope["type"])

    middleware = DesktopSecurityMiddleware(inner, config=config)
    asyncio.run(middleware({"type": "lifespan"}, None, None))
    with pytest.raises(RuntimeError, match="Unsupported ASGI scope type"):
        asyncio.run(middleware({"type": "custom"}, None, None))
    assert calls == ["lifespan"]
