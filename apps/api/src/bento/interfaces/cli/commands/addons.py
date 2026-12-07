"""Optional runtime addons (OCR, llama-server): list, install (waits until ready), remove."""

from __future__ import annotations

import time
from typing import Any

from bento.interfaces.cli.catalog import Command, arg
from bento.interfaces.cli.context import Context
from bento.interfaces.cli.errors import CliError
from bento.interfaces.cli.output import Output, Progress, human_size

ADDON_IDS = ("ocr", "llama-server")
POLL_SECONDS = 1.0
DEFAULT_WAIT_SECONDS = 1800.0
_BUSY = frozenset({"downloading", "verifying"})


def _state_label(out: Output, state: Any) -> str:
    key = f"addons.state.{state}"
    return out.t(key) if out.t.has(key) else str(state or "-")


def _progress_text(out: Output, item: dict[str, Any]) -> str:
    done = item.get("bytes_done") or 0
    total = item.get("bytes_total") or 0
    if item.get("state") not in _BUSY or not isinstance(total, int) or total <= 0:
        return "-"
    percent = int(min(1.0, done / total) * 100)
    return f"{percent}% ({human_size(done, out.lang)}/{human_size(total, out.lang)})"


def _render_list(out: Output, doc: dict[str, Any]) -> None:
    rows = [
        [
            item.get("id"),
            _state_label(out, item.get("state")),
            item.get("source") or "-",
            _progress_text(out, item),
        ]
        for item in doc.get("items") or []
    ]
    out.table([out.t("col.id"), out.t("col.state"), out.t("col.source"), out.t("col.progress")], rows)
    for item in doc.get("items") or []:
        if item.get("state") == "error" and item.get("error"):
            out.line(f"! {item.get('id')}: {item['error']}")


def ls(ctx: Context) -> int:
    data = ctx.api.get("/addons")
    ctx.out.result({"items": list((data or {}).get("items") or [])}, _render_list)
    return 0


def _status(ctx: Context, addon_id: str) -> dict[str, Any]:
    data = ctx.api.get("/addons")
    for item in (data or {}).get("items") or []:
        if isinstance(item, dict) and item.get("id") == addon_id:
            return item
    raise CliError("addon_not_found", f"Unknown addon: {addon_id}", {"addon": addon_id})


def _failed(addon_id: str, status: dict[str, Any]) -> CliError:
    return CliError(
        "addon_install_failed",
        f"The {addon_id} addon could not be installed",
        {
            "addon": addon_id,
            "state": status.get("state"),
            "error": status.get("error") or f"state {status.get('state')}",
            "status": status,
        },
    )


class _Reporter:
    """Progress on stderr only: NDJSON `addon_progress` events with --json, a TTY bar for humans."""

    _KEYS = ("state", "bytes_done", "bytes_total")

    def __init__(self, ctx: Context, addon_id: str) -> None:
        self._ctx = ctx
        self._addon_id = addon_id
        self._previous: dict[str, Any] | None = None
        self._bar: Progress | None = None

    def update(self, status: dict[str, Any]) -> None:
        previous = self._previous
        if previous is not None and all(previous.get(key) == status.get(key) for key in self._KEYS):
            return
        self._previous = status
        self._ctx.out.event("addon_progress", {"id": self._addon_id, **{key: status.get(key) for key in self._KEYS}})
        state = status.get("state")
        if state == "verifying" and (previous is None or previous.get("state") != "verifying"):
            self.close()
            self._ctx.out.note(self._ctx.t("addons.verifying", id=self._addon_id))
            return
        total = status.get("bytes_total")
        done = status.get("bytes_done")
        if state == "downloading" and isinstance(total, int) and total > 0:
            if self._bar is None:
                self._bar = self._ctx.out.progress(total, self._ctx.t("addons.progress", id=self._addon_id))
            self._bar.total = total
            self._bar.done = done if isinstance(done, int) else 0
            self._bar.render()

    def close(self) -> None:
        if self._bar is not None:
            self._bar.close()
            self._bar = None


def install(ctx: Context) -> int:
    addon_id = ctx.args.addon
    status = dict(ctx.api.post(f"/addons/{addon_id}/install") or {})
    if status.get("state") == "error":
        raise _failed(addon_id, status)
    if ctx.args.no_wait or status.get("state") == "ready":
        ctx.out.result(status, _render_install)
        return 0
    limit = ctx.flag("timeout")
    deadline = time.monotonic() + (float(limit) if limit else DEFAULT_WAIT_SECONDS)
    ctx.out.note(ctx.t("addons.installing", id=addon_id))
    reporter = _Reporter(ctx, addon_id)
    try:
        while True:
            reporter.update(status)
            state = status.get("state")
            if state == "ready":
                break
            if state == "error" or (state not in _BUSY and not status.get("installed")):
                raise _failed(addon_id, status)
            if time.monotonic() >= deadline:
                raise CliError(
                    "addon_install_timeout",
                    f"The {addon_id} addon was still installing when the wait ended",
                    {"addon": addon_id, "state": state, "status": status},
                )
            time.sleep(POLL_SECONDS)
            status = _status(ctx, addon_id)
    finally:
        reporter.close()
    ctx.out.result(status, _render_install)
    return 0


def _render_install(out: Output, doc: dict[str, Any]) -> None:
    if doc.get("state") == "ready":
        out.line(out.t("addons.ready", id=doc.get("id"), source=doc.get("source") or "-"))
    else:
        out.line(out.t("addons.install_started", id=doc.get("id"), state=_state_label(out, doc.get("state"))))


def remove(ctx: Context) -> int:
    addon_id = ctx.args.addon
    ctx.require_confirmation("addons remove", ctx.t("addons.confirm_remove", id=addon_id))
    status = dict(ctx.api.delete(f"/addons/{addon_id}") or {})
    ctx.out.result(status, _render_removed)
    return 0


def _render_removed(out: Output, doc: dict[str, Any]) -> None:
    out.line(out.t("addons.removed", id=doc.get("id"), state=_state_label(out, doc.get("state"))))


ADDON = arg("addon", en="Addon id", es="Id del complemento", choices=ADDON_IDS)

COMMANDS = (
    Command(
        ("addons",),
        "Optional runtime addons (OCR, llama-server for smart search)",
        "Complementos opcionales (OCR, llama-server para la búsqueda inteligente)",
        default_child="list",
    ),
    Command(
        ("addons", "list"),
        "Show addon state, source and download progress",
        "Muestra estado, origen y progreso de los complementos",
        ls,
        output="AddonList",
    ),
    Command(
        ("addons", "install"),
        "Download and install an addon; waits until ready (--timeout, default 1800 s)",
        "Descarga e instala un complemento; espera a que esté listo (--timeout, 1800 s por defecto)",
        install,
        (
            ADDON,
            arg(
                "--no-wait",
                en="Return right after starting the download",
                es="Vuelve en cuanto empieza la descarga",
                action="store_true",
            ),
        ),
        output="AddonStatus",
    ),
    Command(
        ("addons", "remove"),
        "Remove a downloaded addon (needs --yes off a TTY)",
        "Quita un complemento descargado (requiere --yes fuera de una terminal)",
        remove,
        (ADDON,),
        output="AddonStatus",
    ),
)
