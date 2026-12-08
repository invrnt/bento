"""Arranges the scenes into README.md and README.es.md.

The page is HTML inside Markdown because that is what lets images join without gaps, follow GitHub's theme and
act as links and drawer fronts. The mechanics are explained in docs/design/readme.md.
"""

from __future__ import annotations

from html import escape

ASSETS = "docs/assets/readme"
REPO = "https://github.com/invrnt/bento"
SITE = "https://bentocloud.app"
RAW = "https://raw.githubusercontent.com/invrnt/bento/main/scripts/install"
RELEASES = f"{REPO}/releases/latest"
ISSUES = f"{REPO}/issues?q=is%3Aissue%20state%3Aopen%20label%3A%22good%20first%20issue%22"
CI = f"{REPO}/actions/workflows/ci.yml"
SCORECARD = "github.com/invrnt/bento"
# Status badges (image, link). The release badge reads releases/latest, which is always the vX.Y.Z release:
# Android and model-mirror releases are published with --latest=false.
BADGES = [
    (f"{CI}/badge.svg?branch=main", f"{CI}?query=branch%3Amain"),
    (f"https://api.scorecard.dev/projects/{SCORECARD}/badge", f"https://scorecard.dev/viewer/?uri={SCORECARD}"),
    ("https://img.shields.io/github/v/release/invrnt/bento", RELEASES),
    ("https://img.shields.io/badge/license-AGPL--3.0-blue", "LICENSE"),
]


def themed(name: str, lang: str, alt: str, href: str | None = None) -> str:
    """A scene that follows GitHub's theme: two links, each hidden in the other theme."""
    out = []
    for theme in ("light", "dark"):
        base = f"{ASSETS}/{name}-{lang}-{theme}"
        target = href or f"{base}.svg"
        out.append(
            f'<a href="{target}#gh-{theme}-mode-only"><picture>'
            f'<source media="(max-width: 600px)" srcset="{base}-m.svg">'
            f'<img src="{base}.svg" width="100%" align="top" alt="{escape(alt)}"></picture></a>'
        )
    return "\n".join(out)


def neutral(name: str, lang: str, alt: str, width: str = "100%", align: str = "top") -> str:
    """A theme-neutral control (drawer front, key)."""
    base = f"{ASSETS}/{name}-{lang}"
    return (
        f'<picture><source media="(max-width: 600px)" srcset="{base}-m.svg">'
        f'<img src="{base}.svg" width="{width}" align="{align}" alt="{escape(alt)}"></picture>'
    )


def keys(lang: str, items: list[tuple[str, str, str]], width: str) -> str:
    """Several keys on one line: no whitespace between them, or the line would wrap."""
    return "".join(f'<a href="{href}">{neutral(name, lang, alt, width)}</a>' for name, alt, href in items)


def badges(alts: list[str]) -> str:
    """Live status badges, one centred line of plain linked images (they come from outside, unlike the scenes)."""
    links = "\n".join(
        f'<a href="{href}"><img src="{src}" alt="{escape(alt)}"></a>'
        for (src, href), alt in zip(BADGES, alts, strict=True)
    )
    return f'<p align="center">\n{links}\n</p>'


def drawer(name: str, lang: str, alt: str, body: str, group: str | None = None, is_open: bool = False,
           anchor: str | None = None) -> str:  # fmt: skip
    """A native drawer. An `anchor` inside the body lets a link open it: browsers reveal a closed <details> that
    holds the target of a page load or of a link to another URL (GitHub handles same-page #links itself)."""
    attrs = (f' name="{group}"' if group else "") + (" open" if is_open else "")
    front = neutral(name, lang, alt, "94%", "middle")
    target = f'<a id="{anchor}"></a>\n' if anchor else ""
    return f"<details{attrs}>\n<summary>{front}</summary>\n{target}\n{body.strip()}\n\n</details>"


# --- copy ----------------------------------------------------------------------------------

EN = {
    "hero": "Bento. Your private cloud, with no storage limit, kept in your Telegram. Bento backs up your photos and "
    "files to your own Telegram account, encrypted before they leave your device, and keeps them in order on all "
    "your devices. Free and open source. No bots. No Bento servers.",
    "nav": ["Bento website", "Install", "How it works", "Privacy", "For AI agents", "Leer en español"],
    "install": "Install Bento on your computer, your phone or a server. Choose your platform; its steps open below.",
    "pick": ["Linux", "macOS", "Windows", "Android", "Terminal and AI agents"],
    "linux": "Linux: desktop app for any distro, no sudo",
    "macos": "macOS 13 or later, Apple silicon or Intel",
    "windows": "Windows x64 installer",
    "android": "Android 10 or later, signed APK",
    "terminal": "Terminal and AI agents: the bento CLI",
    "panel_linux": "Paste the line in a terminal, open Bento from your app menu and connect your Telegram.",
    "panel_macos": "Download the .dmg for your chip, drag Bento to Applications and connect your Telegram.",
    "panel_windows": "Download the installer, run it and connect your Telegram.",
    "panel_android": "Install the signed APK, scan the QR from your computer and your photos back up encrypted.",
    "panel_terminal": "Install the CLI with one line, run bento setup and let your assistant file things for you.",
    "download": "Download for {}",
    "how": "How it works. 1: Connect your Telegram by scanning a QR code; Bento creates three private channels. "
    "2: Choose what to back up; folders upload in the background. 3: Keep your recovery kit; with your Telegram and "
    "that code you can recover everything.",
    "privacy": "Privacy. What leaves your device is already encrypted with AES-256-GCM: content, names, folders, "
    "dates, location and recognized text. Telegram only sees sizes, times and your device sessions. No accounts, no "
    "Bento servers, no analytics, no ads, and nothing is used to train AI.",
    "features": "Every day: photos by date, search by the text inside photos and PDFs, send things from Telegram, add "
    "a device with one code and four emojis, a 30-day trash, and Bento for Android.",
    "agents": "For AI agents: a CLI your assistant can drive. Ask in your own words; it reads bento guide, looks at "
    "your folders and uploads each file to its place.",
    "limits": "Limits, no fine print. “No storage limit” is not a contract: Telegram can change its terms. If you "
    "lose every device and your recovery kit, nobody can open your cloud. No iPhone app, public links or family "
    "clouds yet. Keep another copy of anything irreplaceable.",
    "contribute": "Open source: free software under AGPL-3.0. One Python package for API and worker, a React "
    "interface, an Electron host, an Android app and a stateless pairing relay. Everything in its place.",
    "keys": ["Contributing guide", "Good first issues", "Security policy", "Developer docs"],
    "site": "bentocloud.app",
    "guides": "User guides",
    "source": "Build from source",
    "text": "Text edition: this whole page as plain text",
    "badges": ["CI status", "OpenSSF Scorecard", "Latest release", "License: AGPL-3.0"],
}

ES = {
    "hero": "Bento. Tu nube privada, sin límite de espacio, guardada en tu Telegram. Bento respalda tus fotos y "
    "archivos en tu propia cuenta de Telegram, cifrados antes de salir de tu equipo, y los mantiene en orden en todos "
    "tus dispositivos. Libre y de código abierto. Sin bots. Sin servidores de Bento.",
    "nav": ["Sitio de Bento", "Instalar", "Cómo funciona", "Privacidad", "Para agentes de IA", "Read in English"],
    "install": "Instala Bento en tu computador, tu teléfono o un servidor. Elige tu plataforma; sus pasos se abren "
    "abajo.",
    "pick": ["Linux", "macOS", "Windows", "Android", "Terminal y agentes de IA"],
    "linux": "Linux: app de escritorio para cualquier distro, sin sudo",
    "macos": "macOS 13 o posterior, Apple silicon o Intel",
    "windows": "Windows x64, instalador",
    "android": "Android 10 o posterior, APK firmado",
    "terminal": "Terminal y agentes de IA: el CLI bento",
    "panel_linux": "Pega la línea en una terminal, abre Bento desde tu menú de aplicaciones y conecta tu Telegram.",
    "panel_macos": "Descarga el .dmg de tu procesador, arrastra Bento a Aplicaciones y conecta tu Telegram.",
    "panel_windows": "Descarga el instalador, ejecútalo y conecta tu Telegram.",
    "panel_android": "Instala el APK firmado, escanea el QR desde tu computador y tus fotos se respaldan cifradas.",
    "panel_terminal": "Instala el CLI con una línea, ejecuta bento setup y deja que tu asistente ordene por ti.",
    "download": "Descargar para {}",
    "how": "Cómo funciona. 1: Conecta tu Telegram escaneando un QR; Bento crea tres canales privados. 2: Elige qué "
    "respaldar; las carpetas se suben en segundo plano. 3: Guarda tu kit de recuperación; con tu Telegram y ese "
    "código puedes recuperar todo.",
    "privacy": "Privacidad. Lo que sale de tu equipo ya va cifrado con AES-256-GCM: contenido, nombres, carpetas, "
    "fechas, ubicación y texto reconocido. Telegram solo ve tamaños, horas y las sesiones de tus equipos. Sin "
    "cuentas, sin servidores de Bento, sin analíticas ni publicidad, y nada se usa para entrenar IA.",
    "features": "Cada día: fotos por fecha, búsqueda por el texto de tus fotos y PDF, mandar cosas desde Telegram, "
    "añadir un equipo con un código y cuatro emojis, papelera de 30 días y Bento para Android.",
    "agents": "Para agentes de IA: un CLI que tu asistente sabe usar. Pídelo con tus palabras; lee bento guide, mira "
    "tus carpetas y sube cada archivo a su sitio.",
    "limits": "Límites, sin letra pequeña. «Sin límite de espacio» no es un contrato: Telegram puede cambiar sus "
    "condiciones. Si pierdes todos tus equipos y el kit de recuperación, nadie puede abrir tu nube. Aún no hay app "
    "para iPhone, enlaces públicos ni nubes familiares. Conserva otra copia de lo irreemplazable.",
    "contribute": "Código abierto: software libre bajo AGPL-3.0. Un paquete Python para API y worker, una interfaz "
    "React, un anfitrión Electron, una app Android y un relay de emparejamiento sin estado. Todo en su lugar.",
    "keys": ["Guía para contribuir", "Primeros issues", "Política de seguridad", "Docs de desarrollo"],
    "site": "bentocloud.app",
    "guides": "Guías de uso",
    "source": "Compilar desde el código",
    "text": "Edición en texto: toda esta página en texto plano",
    "badges": ["Estado de CI", "OpenSSF Scorecard", "Última versión", "Licencia: AGPL-3.0"],
}

LINUX = {
    "en": f"""
```sh
curl -fsSL {RAW}/install-desktop.sh | sh
```

Installs the desktop app for your user on x64 and arm64: Ubuntu, Debian, Mint, Pop!_OS, Fedora, Arch, Omarchy,
Manjaro, openSUSE and others. The release signature and the download's SHA-256 are checked before anything is
installed. Prefer a package?
The [latest release]({RELEASES}) has a `.deb` for Ubuntu 22.04 and Debian-based systems. To remove it, run the
same line ending in `| sh -s -- --uninstall`; your library stays untouched.
[Verify your download](docs/user/en/verify-downloads.md) · [Getting started](docs/user/en/getting-started.md) · [Code signing policy](CODE_SIGNING.md)
""",
    "es": f"""
```sh
curl -fsSL {RAW}/install-desktop.sh | sh
```

Instala la app de escritorio para tu usuario en x64 y arm64: Ubuntu, Debian, Mint, Pop!_OS, Fedora, Arch, Omarchy,
Manjaro, openSUSE y otras. Se comprueban la firma de la versión y el SHA-256 de la descarga antes de instalar nada.
¿Prefieres un paquete?
La [última versión]({RELEASES}) trae un `.deb` para Ubuntu 22.04 y sistemas basados en Debian. Para quitarla,
ejecuta la misma línea terminada en `| sh -s -- --uninstall`; tu biblioteca queda intacta.
[Verifica tu descarga](docs/user/es/verificar-descargas.md) · [Primeros pasos](docs/user/es/primeros-pasos.md) · [Política de firma de código](CODE_SIGNING.md)
""",
}

MACOS = {
    "en": f"""
From the [latest release]({RELEASES}), pick the `.dmg` for your processor (Apple silicon or Intel) and drag Bento
to Applications. macOS 13 or later. Bento is not signed or notarized by Apple yet, so Gatekeeper blocks the first
launch: [verify your download](docs/user/en/verify-downloads.md), then run this once in Terminal (or use System
Settings › Privacy & Security › Open Anyway when macOS offers it):

```sh
xattr -dr com.apple.quarantine /Applications/Bento.app
```

Until the app is signed, updates on macOS are manual: download the new `.dmg` from the releases page.
[Getting started](docs/user/en/getting-started.md)

Only want the terminal? This installs the `bento` CLI:

```sh
curl -fsSL {RAW}/install.sh | sh
```
""",
    "es": f"""
En la [última versión]({RELEASES}), elige el `.dmg` de tu procesador (Apple silicon o Intel) y arrastra Bento a
Aplicaciones. macOS 13 o posterior. Bento aún no está firmado ni notarizado por Apple, así que Gatekeeper bloquea
la primera apertura: [verifica tu descarga](docs/user/es/verificar-descargas.md) y luego ejecuta esto una vez en
Terminal (o usa Ajustes del Sistema › Privacidad y seguridad › Abrir igualmente cuando macOS lo ofrezca):

```sh
xattr -dr com.apple.quarantine /Applications/Bento.app
```

Mientras la app no esté firmada, en macOS las actualizaciones son manuales: descarga el nuevo `.dmg` de la página
de versiones. [Primeros pasos](docs/user/es/primeros-pasos.md)

¿Solo quieres la terminal? Esto instala el CLI `bento`:

```sh
curl -fsSL {RAW}/install.sh | sh
```
""",
}

WINDOWS = {
    "en": f"""
From the [latest release]({RELEASES}), download `Bento-<version>-Setup.exe` and run it. The installer is not
code-signed yet, so SmartScreen may show “Windows protected your PC”:
[verify your download](docs/user/en/verify-downloads.md), then choose **More info** › **Run anyway**. Bento
installs for your user, adds itself to Start and to “Send to” and updates itself from inside the app.
[Getting started](docs/user/en/getting-started.md)

Only want the terminal? In PowerShell, this installs the `bento` CLI:

```powershell
irm {RAW}/install.ps1 | iex
```
""",
    "es": f"""
En la [última versión]({RELEASES}), descarga `Bento-<versión>-Setup.exe` y ejecútalo. El instalador aún no tiene
firma de código, así que SmartScreen puede mostrar «Windows protegió su PC»:
[verifica tu descarga](docs/user/es/verificar-descargas.md) y luego elige **Más información** › **Ejecutar de todas
formas**. Bento se instala para tu usuario, se añade a Inicio y a «Enviar a» y se actualiza desde la propia app.
[Primeros pasos](docs/user/es/primeros-pasos.md)

¿Solo quieres la terminal? En PowerShell, esto instala el CLI `bento`:

```powershell
irm {RAW}/install.ps1 | iex
```
""",
}

ANDROID = {
    "en": f"""
Signed APK in the [GitHub releases]({REPO}/releases): `arm64-v8a` (recommended) or universal, with its SHA-256 in
`SHA256SUMS-android`. Android 10 or later, 64-bit; not on Google Play yet. Join from your computer: Settings ›
Devices › Add device, and scan the QR with your phone's camera. Updates come from inside the app (signed manifest,
SHA-256 and certificate checked) and you always confirm them in Android's installer.
[Bento for Android](docs/user/en/android.md)
""",
    "es": f"""
APK firmado en las [versiones de GitHub]({REPO}/releases): `arm64-v8a` (recomendado) o universal, con su SHA-256
en `SHA256SUMS-android`. Android 10 o posterior, 64 bits; todavía no está en Google Play. Únete desde tu
computador: Ajustes › Dispositivos › Añadir dispositivo, y escanea el QR con la cámara del teléfono. Las
actualizaciones llegan desde la app (manifiesto firmado, SHA-256 y certificado comprobados) y siempre las
confirmas tú en el instalador de Android. [Bento para Android](docs/user/es/android.md)
""",
}

TERMINAL = {
    "en": f"""
```sh
curl -fsSL {RAW}/install.sh | sh
bento setup                     # connect your Telegram or create your cloud
bento join K7Q2-MXR9-T4WA       # or join this computer with the code from Settings › Devices › Add device
```

For Debian, Ubuntu, Raspberry Pi, macOS and, with `irm {RAW}/install.ps1 | iex` in PowerShell, Windows. It installs
for your user, needs no Python and no administrator password, and checks the release signature and the download's
SHA-256 first.
[Bento in the terminal](docs/user/en/cli.md)
""",
    "es": f"""
```sh
curl -fsSL {RAW}/install.sh | sh
bento setup                     # conecta tu Telegram o crea tu nube
bento join K7Q2-MXR9-T4WA       # o une este equipo con el código de Ajustes › Dispositivos › Añadir dispositivo
```

Para Debian, Ubuntu, Raspberry Pi, macOS y, con `irm {RAW}/install.ps1 | iex` en PowerShell, Windows. Se instala
para tu usuario, no necesita Python ni contraseña de administrador y comprueba antes la firma de la versión y el
SHA-256 de la descarga.
[Bento en la terminal](docs/user/es/cli.md)
""",
}

PROMPT = {
    "en": """
Paste this into Claude Code, Codex or any assistant that can use a terminal:

```text
I have loose photos and PDFs in ~/Downloads. Use the bento command (read `bento guide` first)
to upload them to my Bento and put them in the right folders. Use the folders I already have
before creating new ones. Don't delete anything permanently and, when you're done, tell me
what you put where.
```
""",
    "es": """
Pega esto en Claude Code, Codex o cualquier asistente que use la terminal:

```text
Tengo fotos y PDF sueltos en ~/Descargas. Usa el comando bento (lee primero `bento guide`)
para subirlos a mi Bento y ponerlos en las carpetas correctas. Usa las carpetas que ya tengo
antes de crear nuevas. No borres nada de forma definitiva y, al terminar, dime qué pusiste
en cada sitio.
```
""",
}

SOURCE = """
Bento is a local-first modular monolith: a FastAPI API and a background worker share one Python package, a React
renderer runs in the browser or inside an Electron host, and each device keeps a local SQLite replica. With Telegram
storage, the user's own account (MTProto via Telethon) is both the encrypted blob store and the replication log
between devices. Start with the [developer docs](docs/dev/README.md), the
[architecture overview](docs/dev/architecture.md) and the [agent guide](AGENTS.md).

```sh
git lfs install         # Android screenshot goldens live in Git LFS
cp .env.example .env    # Windows: copy .env.example .env
make setup              # local deps, data dirs, Alembic migrations (needs uv >=0.11,<0.13)
make doctor
make seed               # deterministic demo Drive and Photos assets
make up                 # Docker Compose local mode
```

Open the app at `http://127.0.0.1:5173`; the API is at `http://127.0.0.1:8000/api`.

This development mode has no API authentication: browsers are kept out by Host, header and CORS checks, but any
local process or other user on the machine can use the API. Run it only on a single-user machine, keep `HOST` on
loopback, or set `BENTO_API_TOKEN` for API-only use (the browser UI does not send it). See the
[threat model](docs/security/threat-model.md#9-another-process-user-or-host-that-can-reach-the-local-api).

| Path | Purpose |
| --- | --- |
| `apps/api` | Python package `bento`: API and worker (domain, application, ports, adapters, infrastructure, interfaces). |
| `apps/web` | React + Vite + TypeScript renderer. |
| `apps/desktop` | Electron host with API/worker sidecars, tray, deep links and signed updates. |
| `apps/android` | Kotlin + Compose over the same `bento` package embedded with Chaquopy ([docs](docs/dev/android.md)). |
| `apps/relay` | Cloudflare Worker + Durable Object for device pairing ([docs](docs/dev/relay.md)). |
| `apps/site` | Static public website on Cloudflare Pages ([docs](docs/dev/site.md)). |
| `docs` | User guides, legal, architecture, API and design contracts ([index](docs/README.md)). |

```sh
make lint                       # Ruff + import-linter + Biome, check only
make format                     # Ruff + Biome, fix
make test                       # backend, web and desktop tests
scripts/local-ci.sh --light     # what CI runs for every non-Android component
scripts/local-ci.sh --merge     # light + fast Android checks
uv run scripts/readme/build.py  # rebuild this README (docs/design/readme.md)
```

GitHub Actions runs the checks on every pull request, and the `CI result` check must be green to merge
([continuous integration](docs/dev/ci.md)). `scripts/local-ci.sh` reproduces them locally and also runs the Android
emulator journeys ([local CI](docs/dev/local-ci.md)).

| `STORAGE_BACKEND` | What it does | Needs |
| --- | --- | --- |
| `local` (default) | Everything stays on this device. No sync, no pairing. | Nothing. |
| `telegram` | Encrypted vault in three private channels of the user's Telegram account; sync and pairing. | `BENTO_TELEGRAM_API_ID` and `BENTO_TELEGRAM_API_HASH` ([how to get them](docs/dev/telegram-credentials.md)). |
| `fake` | Filesystem simulation of the Telegram cloud for development and tests. Rejected in production. | Optional `BENTO_FAKE_TELEGRAM_DIR` ([multi-device development](docs/dev/multi-device.md)). |

More: [desktop install and first run](docs/desktop/install-first-run.md) · [Android](docs/dev/android.md) ·
[CLI](docs/dev/cli.md) · [releasing](docs/dev/releasing.md) · [brand book](docs/design-system/brand.md).
Never commit API hashes, Telegram sessions, wrapping keys or anything under `data/`.
"""

TEXT = {
    "en": f"""
# Bento

**Your private cloud, with no storage limit, kept in your Telegram.**

**[bentocloud.app]({SITE}/en/)** · [Español](README.es.md)

Bento backs up your photos and files to your own Telegram account, encrypted before they leave your device, and
keeps them in order on all your devices. No bots, no Bento servers and nothing technical to set up.

> Bento uses the Telegram API and is not affiliated with Telegram.

## Download

Get the [latest release]({RELEASES}):

| System | File |
| --- | --- |
| Windows x64 | Installer `Bento-<version>-Setup.exe` (not code-signed yet) |
| macOS 13 or later (Apple silicon or Intel) | `.dmg` for your processor (not signed or notarized yet) |
| Linux x64 and arm64 | `curl -fsSL {RAW}/install-desktop.sh \\| sh`, or the `.deb` for Ubuntu 22.04 and Debian-based systems |
| Android 10 or later | Signed APK, `arm64-v8a` (recommended) or universal |

Check your download against the signed `SHA256SUMS` of each release:
[how to do it](docs/user/en/verify-downloads.md). The Windows and macOS packages are not code-signed yet, so the
system warns before the first launch: [Getting started](docs/user/en/getting-started.md#install-bento) shows how to
open them. Changes per version are in the [changelog](CHANGELOG.md).

## Bento for Android

Back up your phone's photos and videos, encrypted, to your Telegram and carry your whole library with you:
Photos, Files, Search and Collections, share to Bento from any app, free up space with what is already backed up,
and fingerprint lock. Join from your computer: Settings › Devices › Add device, and scan the QR with your phone's
camera. Guide: [Bento for Android](docs/user/en/android.md).

## How it works

1. **Connect your Telegram.** Scan a QR code from Telegram on your phone (Settings › Devices › Link Desktop
   Device). Bento creates three private channels in your account, “Bento · Archivos”, “Bento · Sync” and
   “Bento · Bandeja”, inside a “Bento” folder.
2. **Choose what to back up.** Pictures, Documents, Desktop or other folders upload in the background, with
   retries and resume.
3. **Keep your recovery kit.** With your Telegram and that code you can recover everything, even if you lose your
   devices.

Another device? Settings › Devices › Add device shows a code like `K7Q2-MXR9-T4WA`: type it on the new device,
check that the four emojis match on both screens and confirm. Every day you have the Telegram inbox to send things
from your phone, sending copies through Telegram, importing from Saved Messages, a 30-day trash, quick look, and
search by the text inside your photos and PDFs. Prefer not to use Telegram? Choose “Use only on this computer”.

Guides: [English](docs/user/en/README.md) · [español](docs/user/es/README.md).

## Bento in the terminal

For AI assistants (Claude Code, Codex…) that organize your files for you, and for servers without a screen
(Debian, Ubuntu, Raspberry Pi, macOS, Windows):

```sh
curl -fsSL {RAW}/install.sh | sh
bento setup                     # connect your Telegram or create your cloud
bento join K7Q2-MXR9-T4WA       # or join this computer with the code from Settings › Devices › Add device
```

Then ask your assistant: “use `bento` (read `bento guide` first) to put the files in `~/Downloads` where they
belong in my Bento”. Guide: [Bento in the terminal](docs/user/en/cli.md).

## Privacy in short

- Everything that leaves your device is encrypted with AES-256-GCM: content, names, folders, dates, location,
  recognized text and the list of changes between devices.
- Telegram only sees content-free data: that you use Bento, the size and time of the encrypted parts, and your
  device sessions.
- Bento has no accounts and no servers that store your files. The pairing relay only passes encrypted messages
  between two devices for a few minutes.
- No analytics, no ads, and nothing is used to train artificial intelligence.
- What you choose to share through Telegram leaves unencrypted, and Bento tells you first.

More: [Privacy and security](docs/user/en/privacy-and-security.md) · [Privacy policy](docs/legal/en/privacy.md) ·
[Terms of use]({SITE}/en/terms/) · [Security policy](SECURITY.md) · [Threat model](docs/security/threat-model.md).

## Limits, no fine print

- “No storage limit” means Telegram does not announce a total limit for its cloud today; it is not a contractual
  guarantee. Telegram can change its terms, limit speed or restrict accounts, and it deletes accounts that stay
  inactive for too long.
- If you lose all your devices and also the recovery kit, nobody can open your cloud again.
- There is no iPhone app, no public links and no shared family clouds yet.
- For anything irreplaceable, keep another copy too.

## License

Bento is free software under the [GNU Affero General Public License v3.0](LICENSE) (AGPL-3.0-only). You can use,
study, modify and redistribute it; if you distribute a modified version, or offer it as a network service (the
relay, for example), you must publish its code under the same license.

## Contributing

Read the [contributing guide](CONTRIBUTING.md) and the [code of conduct](CODE_OF_CONDUCT.md). Security problems are
reported privately, never in a public issue: [security policy](SECURITY.md).
""",
    "es": f"""
# Bento

**Tu nube privada, sin límite de espacio, guardada en tu Telegram.**

**[bentocloud.app]({SITE})** · [English](README.md)

Bento respalda tus fotos y archivos en tu propia cuenta de Telegram, cifrados antes de salir de tu equipo, y los
mantiene en orden en todos tus dispositivos. Sin bots, sin servidores de Bento y sin configurar nada técnico.

> Bento usa la API de Telegram y no está afiliado a Telegram.

## Descargar

Descarga la [última versión]({RELEASES}):

| Sistema | Archivo |
| --- | --- |
| Windows x64 | Instalador `Bento-<versión>-Setup.exe` (aún sin firma de código) |
| macOS 13 o posterior (Apple silicon o Intel) | `.dmg` de tu procesador (aún sin firmar ni notarizar) |
| Linux x64 y arm64 | `curl -fsSL {RAW}/install-desktop.sh \\| sh`, o el `.deb` para Ubuntu 22.04 y sistemas basados en Debian |
| Android 10 o posterior | APK firmado, `arm64-v8a` (recomendado) o universal |

Comprueba la descarga con el `SHA256SUMS` firmado de cada versión:
[cómo hacerlo](docs/user/es/verificar-descargas.md). Los paquetes de Windows y macOS aún no tienen firma de
código, así que el sistema avisa antes de la primera apertura:
[Primeros pasos](docs/user/es/primeros-pasos.md#instalar-bento) explica cómo abrirlos. Los cambios de cada versión
están en el [registro de cambios](CHANGELOG.md).

## Bento para Android

Respalda las fotos y videos del teléfono cifrados en tu Telegram y lleva toda tu biblioteca contigo: Fotos,
Archivos, Buscar y Colecciones, compartir a Bento desde cualquier app, liberar espacio con lo ya respaldado y
bloqueo con huella. Únete desde tu computador: Ajustes › Dispositivos › Añadir dispositivo y escanea el QR con la
cámara del teléfono. Guía: [Bento para Android](docs/user/es/android.md).

## Cómo funciona

1. **Conecta tu Telegram.** Escanea un QR desde Telegram en tu móvil (Ajustes › Dispositivos › Vincular
   dispositivo de escritorio). Bento crea en tu cuenta tres canales privados, «Bento · Archivos», «Bento · Sync» y
   «Bento · Bandeja», dentro de una carpeta «Bento».
2. **Elige qué respaldar.** Imágenes, Documentos, Escritorio u otras carpetas se suben en segundo plano, con
   reintentos y reanudación.
3. **Guarda tu kit de recuperación.** Con tu Telegram y ese código puedes recuperar todo, aunque pierdas tus
   equipos.

¿Otro equipo? En Ajustes › Dispositivos › Añadir dispositivo aparece un código como `K7Q2-MXR9-T4WA`: escríbelo en
el equipo nuevo, comprueba que los cuatro emojis coinciden en las dos pantallas y confirma. Cada día tienes la
Bandeja de Telegram para mandar cosas desde el móvil, envío de copias por Telegram, importación desde Mensajes
guardados, papelera de 30 días, vista rápida y búsqueda por el texto de tus fotos y PDF. ¿Prefieres no usar
Telegram? Elige «Usar solo en este equipo».

Guías: [español](docs/user/es/README.md) · [English](docs/user/en/README.md).

## Bento en la terminal

Para asistentes de IA (Claude Code, Codex…) que ordenan tus archivos por ti, y para servidores sin pantalla
(Debian, Ubuntu, Raspberry Pi, macOS, Windows):

```sh
curl -fsSL {RAW}/install.sh | sh
bento setup                     # conecta Telegram o crea tu nube
bento join K7Q2-MXR9-T4WA       # o une este equipo con el código de Ajustes › Dispositivos › Añadir dispositivo
```

Después, pídele a tu asistente: «usa `bento` (lee primero `bento guide`) para poner los archivos de `~/Descargas`
en su sitio en mi Bento». Guía: [Bento en la terminal](docs/user/es/cli.md).

## Privacidad en resumen

- Todo lo que sale de tu equipo va cifrado con AES-256-GCM: contenido, nombres, carpetas, fechas, ubicación, texto
  reconocido y la lista de cambios entre equipos.
- Telegram solo ve datos sin contenido: que usas Bento, el tamaño y la hora de las partes cifradas y las sesiones
  de tus equipos.
- Bento no tiene cuentas ni servidores que guarden tus archivos. El relay de emparejamiento solo pasa mensajes
  cifrados entre dos equipos durante unos minutos.
- Sin analíticas ni publicidad, y nada se usa para entrenar inteligencia artificial.
- Lo que decides compartir por Telegram sale sin cifrar, y Bento te lo avisa antes.

Más: [Privacidad y seguridad](docs/user/es/privacidad-y-seguridad.md) ·
[Política de privacidad](docs/legal/es/privacidad.md) · [Términos de uso](docs/legal/es/terminos.md) ·
[Avisos de terceros](docs/legal/es/avisos-de-terceros.md) · [Modelo de amenazas](docs/security/threat-model.md) (en inglés).

## Límites, sin letra pequeña

- «Sin límite de espacio» significa que Telegram no anuncia hoy un límite total para su nube; no es una garantía
  contractual. Telegram puede cambiar sus condiciones, limitar la velocidad o restringir cuentas, y elimina las
  cuentas que pasan demasiado tiempo inactivas.
- Si pierdes todos tus equipos y también el kit de recuperación, nadie puede volver a abrir tu nube.
- Aún no hay app para iPhone, enlaces públicos ni nubes compartidas en familia.
- Para lo irreemplazable, conserva también otra copia.

## Licencia

Bento es software libre bajo la [GNU Affero General Public License v3.0](LICENSE) (AGPL-3.0-only). Puedes usarlo,
estudiarlo, modificarlo y redistribuirlo; si distribuyes una versión modificada, o la ofreces como servicio en red
(por ejemplo el relay), debes publicar su código bajo la misma licencia.

## Participar

Lee la [guía para contribuir](CONTRIBUTING.md) y el [código de conducta](CODE_OF_CONDUCT.md). Los problemas de
seguridad se reportan en privado, nunca en un issue público: [política de seguridad](SECURITY.md).
""",
}


def render_readme(lang: str) -> str:
    t = EN if lang == "en" else ES
    other = "README.es.md" if lang == "en" else "README.md"
    site = f"{SITE}/en/" if lang == "en" else SITE
    guides = f"docs/user/{lang}/README.md"
    nav_targets = [site, "#install", "#how-it-works", "#privacy", "#agents", other]
    nav_names = ["nav-brand", "nav-install", "nav-how", "nav-privacy", "nav-agents", "nav-lang"]
    nav = keys(lang, list(zip(nav_names, t["nav"], nav_targets, strict=True)), "16.666%")

    # Absolute URLs on purpose: GitHub scrolls to same-page #links itself without opening the drawer, while a link
    # to the page's own URL lets the browser reveal the <details> around the anchor. GitHub prefixes ids with
    # user-content-.
    page = REPO if lang == "en" else f"{REPO}/blob/main/README.es.md"
    platforms = ["linux", "macos", "windows", "android", "terminal"]
    picks = keys(
        lang,
        [(f"pick-{p}", alt, f"{page}#user-content-{p}") for p, alt in zip(platforms, t["pick"], strict=True)],
        "20%",
    )

    def download(platform: str, label: str, href: str) -> str:
        key = keys(lang, [(f"key-download-{platform}", t["download"].format(label), href)], "50%")
        return f"<p>{key}</p>"

    def panel(platform: str) -> str:
        return f"<p>\n{themed(f'panel-{platform}', lang, t[f'panel_{platform}'])}\n</p>"

    drawers = [
        drawer("drawer-linux", lang, t["linux"], panel("linux") + "\n" + LINUX[lang], "platform", is_open=True,
               anchor="linux"),
        drawer(
            "drawer-macos", lang, t["macos"],
            panel("macos") + "\n\n" + download("macos", "macOS", RELEASES) + "\n" + MACOS[lang], "platform",
            anchor="macos",
        ),
        drawer(
            "drawer-windows", lang, t["windows"],
            panel("windows") + "\n\n" + download("windows", "Windows", RELEASES) + "\n" + WINDOWS[lang], "platform",
            anchor="windows",
        ),
        drawer(
            "drawer-android", lang, t["android"],
            panel("android") + "\n\n" + download("android", "Android", f"{REPO}/releases") + "\n" + ANDROID[lang],
            "platform", anchor="android",
        ),
        drawer(
            "drawer-terminal", lang, t["terminal"], panel("terminal") + "\n" + TERMINAL[lang], "platform",
            anchor="terminal",
        ),
    ]  # fmt: skip

    contribute_keys = keys(
        lang,
        list(
            zip(
                ["key-contributing", "key-issues", "key-security", "key-docs"],
                t["keys"],
                ["CONTRIBUTING.md", ISSUES, "SECURITY.md", "docs/dev/README.md"],
                strict=True,
            )
        ),
        "25%",
    )
    closing_keys = keys(lang, [("key-site", t["site"], site), ("key-guides", t["guides"], guides)], "50%")

    parts = [
        "<!-- Generated by scripts/readme/build.py. Edit the builder, not this file: docs/design/readme.md -->",
        f"<p>\n{themed('hero', lang, t['hero'], site)}\n{nav}\n</p>",
        f'<p id="install">\n{themed("install", lang, t["install"], site)}\n{picks}\n</p>',
        "\n\n".join(drawers),
        (
            f'<p id="how-it-works">\n{themed("how", lang, t["how"])}\n<a id="privacy"></a>'
            f"{themed('privacy', lang, t['privacy'])}\n{themed('features', lang, t['features'])}\n</p>"
        ),
        f'<p id="agents">\n{themed("agents", lang, t["agents"])}\n</p>',
        PROMPT[lang].strip(),
        (
            f"<p>\n{themed('limits', lang, t['limits'])}\n{themed('contribute', lang, t['contribute'])}\n"
            f"{contribute_keys}\n{closing_keys}\n</p>"
        ),
        badges(t["badges"]),
        drawer("drawer-source", lang, t["source"], SOURCE),
        drawer("drawer-text", lang, t["text"], TEXT[lang]),
    ]
    return "\n\n".join(parts) + "\n"
