# Release de escritorio

Los releases se construyen, firman y publican en la máquina del mantenedor con `scripts/release/bento-release`
([docs/dev/releasing.md](../dev/releasing.md)): versiones, tags, changelog, compilación en Windows y macOS,
publicación y pasos posteriores. GitHub Actions corre la CI ([docs/dev/ci.md](../dev/ci.md)) y, a mano,
`release-build.yml` construye paquetes sin firma y los deja en un borrador de release; `bento-release publish-remote`
firma y publica desde la máquina del mantenedor sin descargarlos. Actions nunca firma ni publica. **Las
claves de firma nunca van a GitHub Actions de este repositorio público.** Este documento cubre lo propio del
escritorio: la matriz de destinos, la firma de código, la configuración de compilación y los manifiestos del updater.

## Flujo de ramas y versiones

Bento usa GitHub Flow: `main` es la única rama permanente; cada cambio nace en una rama corta `feature/<tema>` o `fix/<tema>`, pasa por pull request y se integra solo con los checks requeridos en verde. No existen ramas `beta`/`stable` ni canales de prerelease. Los releases usan SemVer estable `MAJOR.MINOR.PATCH` y tags inmutables `vMAJOR.MINOR.PATCH`:

- `patch`: corrección compatible o hardening sin cambio funcional incompatible.
- `minor`: funcionalidad compatible nueva.
- `major`: contrato o migración incompatible que requiera intervención explícita.

Mientras Bento permanezca en `0.y.z`, un cambio incompatible puede avanzar `minor`, pero debe documentar migración y recuperación. Se favorecen releases pequeños y frecuentes; nunca se reutiliza ni mueve un tag publicado. La versión se sube con `bento-release version bump` y los tags firmados los crea `bento-release tag` ([versiones y tags](../dev/releasing.md#versions-and-tags)).

## Matriz soportada

El sidecar del motor Rust (`bento-sidecar`) se construye en su sistema nativo; no se cruzan arquitecturas. Los mismos runners usan
`desktop-native.yml` y `release-build.yml`.

| Destino | Runner | Makers publicados |
| --- | --- | --- |
| Windows x64 | `windows-2025` | Squirrel `Setup.exe`, `.nupkg`, `RELEASES` |
| macOS 13+ x64 | `macos-15-intel` | `.dmg`, `.zip` |
| macOS 13+ arm64 | `macos-15` | `.dmg`, `.zip` |
| Ubuntu 22.04 x64 | `ubuntu-22.04` | `.deb`, `.zip` (el release añade `.tar.xz`) |

`desktop-native.yml` corre en los PR y pushes que tocan el empaquetado de escritorio o el backend, cada semana y a mano, sin secretos, y sube artefactos sin firma. No representan soporte de distribución ni deben renombrarse como release.

## Firma de código

No hay certificados de Apple ni de Windows ([#67](https://github.com/invrnt/bento/issues/67)), así que Windows y macOS se publican sin firma de código: solo `SHA256SUMS` y los manifiestos del updater van firmados, y en macOS la actualización es manual. Para Windows, Bento solicitó la firma gratuita de SignPath Foundation: la clave queda en el HSM de SignPath, el workflow solo envía los archivos compilados y cada firma la aprueba un mantenedor a mano ([CODE_SIGNING.md](../../CODE_SIGNING.md)). Los paquetes de `release-build.yml` y `desktop-native.yml` salen sin firma: no se debe afirmar que un build de Actions, local o de PR está firmado o notarizado.

En una máquina macOS o Windows con certificado, `BENTO_MAC_SIGNING=1` (con `APPLE_SIGNING_IDENTITY`, `APPLE_ID`, `APPLE_APP_SPECIFIC_PASSWORD` y `APPLE_TEAM_ID` para `notarytool`) o `BENTO_WINDOWS_SIGNING=1` (con `WINDOWS_CERTIFICATE_FILE` y `WINDOWS_CERTIFICATE_PASSWORD`) firman el paquete; los comandos y las comprobaciones (`codesign`, Gatekeeper, ticket grapado, Authenticode `Valid`) están en [compilar en Windows y macOS](../dev/releasing.md#building-on-windows-and-macos).

## Configuración de compilación de Bento

Cada build empaquetado lleva la configuración que conecta Bento con Telegram, el relay y el sitio. El empaquetado la escribe en `resources/build-config.json` a partir del entorno y omite los valores ausentes; nunca se imprime en los logs. En local salen del [entorno de release](../dev/releasing.md#release-environment); en `release-build.yml`, de:

| Nombre | En `release-build.yml` | Sin él |
| --- | --- | --- |
| `BENTO_TELEGRAM_API_ID` | secret del entorno `release-build` | El inicio de sesión de Telegram devuelve `telegram_not_available`. |
| `BENTO_TELEGRAM_API_HASH` | secret del entorno `release-build` | Igual que el anterior. |
| `BENTO_RELAY_URL` | variable del repositorio | El emparejamiento usa el canal Sync de Telegram. |
| `BENTO_PUBLIC_SITE_URL` | fijo en el workflow (`https://bentocloud.app`) | El diálogo de emparejamiento no ofrece enlace web. |
| `BENTO_UPDATE_PUBLIC_KEY` | variable del repositorio | El build no verifica la firma de los manifiestos del updater (solo hashes de GitHub) y lo registra una vez en el log. Se escribe como `updatePublicKey`. |

Cómo obtener cada valor: [credenciales de Telegram](../dev/telegram-credentials.md), [relay](../dev/relay.md), [sitio público](../dev/site.md) y [clave del updater](#firma-de-manifiestos-del-updater). Un release de producción debe llevar los cinco.

## Manifiestos del updater controlado

Cada release publica un manifiesto por destino de escritorio:

- `bento-update-win32-x64.json`
- `bento-update-darwin-x64.json`
- `bento-update-darwin-arm64.json`
- `bento-update-linux-x64.json`

El renderer nunca descarga binarios. El proceso principal consulta únicamente este metadata, valida `schemaVersion`, SemVer estable, plataforma/arquitectura y HTTPS; cualquier esquema, destino o host inesperado falla cerrado. Cada asset declara `kind`, `filename`, URL exacta del GitHub Release, SHA-256 y tamaño. Windows incluye además el SHA-1/tamaño del `.nupkg` y un contenido `RELEASES` con URL absoluta para que, tras descargar y verificar todo, el runtime pueda servir el feed Squirrel desde loopback. La comprobación remota no instala nada: la descarga, verificación, confirmación del usuario y feed local pertenecen al runtime controlado.

`publishedAt` usa el timestamp del commit etiquetado para que el manifiesto sea determinista antes de crear el GitHub Release. `commit` enlaza el metadata con el SHA completo validado en `main`. El propio manifiesto queda incluido en el `SHA256SUMS-<destino>`. Nunca se publica un manifiesto apuntando a un archivo ausente: `bento-release publish` comprueba el inventario completo antes de publicar.

Con `BENTO_UPDATE_PUBLIC_KEY` configurada, cada manifiesto viaja con su firma `bento-update-<destino>.json.sig` y el runtime la verifica antes de leer el manifiesto (ver la sección siguiente).

No hay actualización silenciosa ni downgrade automático. Una descarga terminada persiste con metadata privada, sobrevive al relanzamiento y vuelve a validar ruta, destino, tamaño y hashes antes de ofrecer instalación; el staging conserva solo ese candidato válido y purga parciales/versiones antiguas. Los requests y streams inactivos abortan con un error reintentable. macOS requiere aplicación firmada para `autoUpdater`; Windows requiere la cadena Squirrel firmada. Si la firma, el hash, el tamaño, el feed local o la instalación fallan, Bento conserva la versión y datos actuales, recupera los sidecars y muestra recuperación manual.

### Linux install kinds

On Linux the main process first works out how this copy was installed (`apps/desktop/src/main/linux-install.ts`)
and only then picks the manifest asset:

- `portable`: the `install.sh` folder (`~/.local/opt/bento` by default) or any folder the user can write that no
  package manager owns. Bento downloads the `portable-archive` (`.zip`), unpacks it next to the install with `unzip`
  or `bsdtar` while it keeps running, stops its services, swaps the two folders with renames and relaunches. The
  previous folder (`<dir>.old`) is removed on the next launch.
- `deb`: the executable is listed in `/var/lib/dpkg/info/bento-desktop.list` and `pkexec` plus `apt-get` (or
  `dpkg`) exist. Bento downloads the `installer` (`.deb`), stops its services, runs
  `pkexec apt-get install -y <file>` (the desktop's polkit agent asks for the password) and relaunches. A dismissed
  prompt reports `updates_install_cancelled` and the services start again.
- `appimage`: `APPIMAGE` is an absolute path to a regular file (not a link) owned by the user and not writable by
  everyone, this executable runs from its mount (`APPDIR`) and the file's folder is writable. Bento downloads the
  `appimage` asset (`Bento-<version>-x86_64.AppImage`), copies it next to the old file as
  `.<name>.update` while it keeps running (mode `0755`, `fsync`, checked again against the manifest's size and
  SHA-256), stops its services, renames it over the old AppImage (same path, so desktop entries and autostart keep
  working) and relaunches the AppImage file itself (`app.relaunch({ execPath })`): a plain relaunch would start the
  executable inside the old AppImage's mount. A failed step removes the staged copy and leaves the old AppImage alone;
  a copy an interrupted update left behind is removed on the next launch. A release whose manifest has no `appimage`
  asset (or an `arm64` build) is offered the manual way, like the next point.
- Anything else (an AUR package owned by pacman, RPM, an AppImage Bento cannot replace, Flatpak, Snap or a read-only
  folder) is updated by its own manager: `installMode` is `manual`, nothing is downloaded and the install button opens
  the release page.

Manifest asset kinds a version does not know are ignored, so a release can add new Linux kinds without breaking older
clients' checks. The Linux x64 manifest lists `installer` (`.deb`), `portable-archive` (`.zip`) and `appimage`
(`Bento-X.Y.Z-x86_64.AppImage`); versions before the `appimage` kind skip it and keep pointing AppImages to the
release page.

## Firma de manifiestos del updater

Los hashes publicados por GitHub solo prueban que un archivo no cambió dentro del release; quien controle el repositorio o el release podría publicar otro manifiesto con otros hashes. En Windows (Squirrel) y Linux no hay otra comprobación de origen dentro de la app, así que el manifiesto de cada destino se firma con Ed25519 y cada build lleva la clave pública en `resources/build-config.json` (`updatePublicKey`, base64 de los 32 bytes de la clave).

- Firma: `bento-update-<destino>.json.sig`, JSON `{"schemaVersion":1,"algorithm":"ed25519","signatures":[{"keyId","signature"}]}` sobre `"bento-update-manifest:v1" || 0x00 || bytes exactos del manifiesto`. `keyId` son los primeros 16 hex de SHA-256 de la clave pública. Admite hasta cuatro firmas para rotar claves.
- Con clave pública embebida, falta de `.sig`, firma inválida, firma de otra clave o clave embebida inválida fallan cerrado (`updates_signature_missing`, `updates_signature_invalid`, `updates_signature_key_invalid`); no se descarga nada.
- Un build empaquetado sin clave embebida rechaza toda comprobación de actualizaciones (`updates_signature_key_missing`), sin hacer ninguna petición de red, y lo registra una sola vez en el log. Los builds de desarrollo sin empaquetar siguen sin actualizador (`updates_development_build`). `write-build-config.mjs --require-telegram` (builds de producción) también exige `BENTO_UPDATE_PUBLIC_KEY`; sin esa opción solo avisa.
- `bento-release build --release` (Linux) e `import` (Windows y macOS) firman los manifiestos en la máquina del mantenedor con `BENTO_UPDATE_SIGNING_KEY_FILE`; la clave privada nunca llega a GitHub Actions. `npm --prefix apps/desktop run release:manifest` también firma si `BENTO_UPDATE_SIGNING_KEY` está en el entorno. El script nunca imprime material privado y se niega a firmar si `BENTO_UPDATE_PUBLIC_KEY` no corresponde a ninguna de las claves.

### Generar la clave (una vez)

En una máquina de confianza, fuera del repositorio:

```sh
npm --prefix apps/desktop run release:sign-manifest -- --generate-key ~/bento-update-signing.pem
# Imprime BENTO_UPDATE_PUBLIC_KEY=<base64>; el archivo queda con permisos 0600 y nunca se sobrescribe.
```

Equivalente con OpenSSL 3:

```sh
openssl genpkey -algorithm ed25519 -out bento-update-signing.pem
openssl pkey -in bento-update-signing.pem -pubout -outform DER | tail -c 32 | base64
```

1. Deja el PEM (PKCS#8) fuera del repositorio con permisos 600, apunta a él `BENTO_UPDATE_SIGNING_KEY_FILE` en el [entorno de release](../dev/releasing.md#release-environment) y pon la clave pública en `BENTO_UPDATE_PUBLIC_KEY`. Nunca lo guardes como secret de GitHub Actions.
2. Guarda una copia cifrada del PEM fuera de GitHub (gestor de contraseñas o almacenamiento offline). Perderla obliga a rotar con reinstalación manual (ver abajo).
3. Comprueba localmente sin exponerla: `BENTO_UPDATE_SIGNING_KEY="$(cat ~/bento-update-signing.pem)" npm --prefix apps/desktop run release:sign-manifest -- --public-key` debe imprimir el mismo valor que la variable.

Todo release debe ir firmado: `bento-release build --release` se niega si falta la clave.

### Rotación

1. Genera la clave nueva como arriba.
2. Pon en `BENTO_UPDATE_SIGNING_KEY` los dos PEM seguidos (la antigua y la nueva) y cambia `BENTO_UPDATE_PUBLIC_KEY` a la clave pública nueva. Los manifiestos salen con dos firmas: los builds antiguos validan la suya y el nuevo build embebe la clave nueva.
3. Mantén la doble firma mientras haya versiones con la clave antigua en uso (como mínimo varios releases o seis meses). Después quita el PEM antiguo y destruye sus copias.
4. Un build que solo conoce una clave retirada falla cerrado con `updates_signature_invalid`; esos usuarios deben reinstalar desde el sitio o la página del release.

Si la clave privada se filtra: publica en cuanto sea posible un release con doble firma que embeba una clave nueva, retira la filtrada en el siguiente release y avisa a los usuarios. Mientras un build confíe en la clave filtrada, un atacante que además controle los releases podría ofrecerle un manifiesto; la firma de código de macOS/Windows sigue siendo una barrera adicional.

## Ejecución local

En el sistema destino:

```sh
make desktop-release-artifacts
```

Esto crea `dist/desktop/make`, ejecuta el smoke, genera `bento-sbom.cdx.json` y `SHA256SUMS`. Sin las variables `BENTO_MAC_SIGNING=1` o `BENTO_WINDOWS_SIGNING=1`, el resultado es explícitamente un build de prueba sin firma.

Para validar únicamente tooling de versión/manifiestos:

```sh
npm --prefix apps/desktop test -- tests/release-scripts.test.ts tests/packaging.test.ts
```

## Versiones y fuentes consultadas

- Electron `43.8.1`, Electron Forge `8.0.1` (ESM-only, Node 22.17+; `@electron/fuses` 2.x; DMGs land in `make/dmg/<arch>/`; `scripts/appdmg-detach.cjs` makes appdmg `0.6.6` detach its temporary image by device node, #146), el sidecar con el `Cargo.lock` de `apps/engine` (`cargo build --release -p bento-cli --locked`).
- Documentación oficial de Electron sobre distribución, firma, notarización y updates.
- Documentación oficial de Electron Forge de Packager/makers y firma.
- Documentación oficial de GitHub Actions sobre runners nativos, permisos mínimos, SHA completos y attestations.
- SemVer 2.0.0 para `MAJOR.MINOR.PATCH` estable.
