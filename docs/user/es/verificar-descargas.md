# Verificar tus descargas

Antes de instalar Bento puedes comprobar dos cosas: que el archivo que descargaste es exactamente el que
publicamos, y que la lista de archivos la firmamos nosotros. Toma un par de minutos y no necesitas instalar
nada: las herramientas vienen con Windows 10 y 11, macOS y Linux.

English: [Verify your downloads](../en/verify-downloads.md).

## Qué hay en cada versión

En la [página de versiones](https://github.com/invrnt/bento/releases), cada versión trae, además de los
instaladores:

- `SHA256SUMS`: la huella SHA-256 de cada archivo de esa versión.
- `SHA256SUMS.sig`: la firma de esa lista, hecha con la clave de versiones de Bento.

La clave pública para comprobar la firma no está en la versión, sino en el repositorio de Bento:
[`allowed_signers`](https://github.com/invrnt/bento/blob/main/scripts/release/allowed_signers). Así, si alguien
cambiara los archivos de una versión, no podría cambiar también la clave.

Las versiones para Android están aparte (empiezan por `android-v`) y tienen su propio `SHA256SUMS`.

## 1. Descarga los archivos

En una misma carpeta (por ejemplo, Descargas), guarda:

1. el instalador que quieras, por ejemplo `Bento-0.6.0-Setup.exe`, `Bento-0.6.0-arm64.dmg` o
   `bento-desktop_0.6.0_amd64.deb`;
2. `SHA256SUMS` y `SHA256SUMS.sig` de la misma versión;
3. el archivo de la clave: abre
   [este enlace](https://raw.githubusercontent.com/invrnt/bento/main/scripts/release/allowed_signers) y guárdalo
   como `allowed_signers` (sin extensión).

## 2. Comprueba la firma

Abre una terminal en esa carpeta (en Windows, PowerShell; en macOS, Terminal) y ejecuta:

**macOS y Linux**

```sh
ssh-keygen -Y verify -f allowed_signers -I bento-release -n bento-release -s SHA256SUMS.sig < SHA256SUMS
```

**Windows (PowerShell)**

```powershell
cmd /c "ssh-keygen -Y verify -f allowed_signers -I bento-release -n bento-release -s SHA256SUMS.sig < SHA256SUMS"
```

Debe decir `Good "bento-release" signature`. Si dice otra cosa, o un error, **no instales** y avísanos.

## 3. Comprueba tu archivo

**Linux**

```sh
sha256sum --check --ignore-missing SHA256SUMS
```

**macOS**

```sh
shasum -a 256 --check --ignore-missing SHA256SUMS
```

Cada archivo que descargaste debe aparecer con `OK`.

**Windows (PowerShell)**

```powershell
(Get-FileHash .\Bento-0.6.0-Setup.exe -Algorithm SHA256).Hash.ToLower()
Select-String -Path SHA256SUMS -Pattern "Bento-0.6.0-Setup.exe"
```

Las dos líneas deben mostrar la misma huella de 64 caracteres.

## Firmas de la plataforma y primera apertura

El APK de Android lleva además la firma de su plataforma. Los paquetes de Windows y macOS todavía no: se
construyen en runners alojados por GitHub con atestaciones de procedencia, pero Bento aún no tiene certificado de
firma de código de Windows ni de Apple. Por eso el `SHA256SUMS` firmado de arriba es la forma de comprobarlos; no te
lo saltes.

- **Windows:** el instalador no tiene firma digital, así que SmartScreen puede mostrar «Windows protegió su PC».
  Después de comprobar el SHA-256, elige **Más información** › **Ejecutar de todas formas**.
- **macOS:** Bento no está firmado ni notarizado por Apple, así que Gatekeeper bloquea la primera apertura.
  Después de comprobar el SHA-256 y mover Bento a Aplicaciones, ejecuta
  `xattr -dr com.apple.quarantine /Applications/Bento.app` en Terminal, o usa Ajustes del Sistema › Privacidad y
  seguridad › **Abrir igualmente** cuando macOS lo ofrezca. Mientras la app no esté firmada, en macOS las
  actualizaciones son manuales: descarga el nuevo `.dmg` de la página de versiones.
- **Android:** el APK está firmado; la huella de su certificado es la que publica el sitio de Bento en
  `/.well-known/assetlinks.json`. Bento solo se actualiza desde dentro de la app si la nueva versión está
  firmada con el mismo certificado.

Instalada con los instaladores de una línea (`irm https://bentocloud.app/install.ps1 | iex` en Windows,
`curl -fsSL https://bentocloud.app/install.sh | sh` en macOS y Linux), la app de escritorio no dispara esos avisos:
lo que descargan PowerShell o `curl` no queda marcado como venido de internet, y el script hace las comprobaciones
de abajo antes de instalar nada. En Windows 11 con el Control inteligente de aplicaciones activado, Windows puede
seguir bloqueando una app sin firmar; eso termina cuando Bento tenga firma de código.

En macOS, la herramienta de línea de comandos `bento` instalada con `curl … | sh` no la detiene Gatekeeper. Si en
cambio la descargas con el navegador, quita el atributo de cuarentena de la misma forma
(`xattr -d com.apple.quarantine` sobre el archivo) antes de ejecutarla.

Donde Bento se actualiza solo, hace estas comprobaciones por ti: verifica una firma propia antes de descargar
nada. Los instaladores de `curl … | sh` e `irm … | iex` (`install.sh`, `install-desktop.sh`, `install.ps1`,
`install-desktop.ps1`) también hacen los pasos 2 y 3 por ti: llevan la clave de las versiones, comprueban `SHA256SUMS.sig` y se detienen
sin instalar nada si falta o no verifica. Solo donde `ssh-keygen` falta o es anterior a OpenSSH 8.1 omiten la
firma, lo avisan en una línea y comprueban solo el SHA-256.

## Si algo no coincide

No instales el archivo. Bórralo, descárgalo de nuevo solo desde
[github.com/invrnt/bento/releases](https://github.com/invrnt/bento/releases) y repite los pasos. Si sigue sin
coincidir, puede tratarse de un problema de seguridad: repórtalo de forma privada como se explica en la
[política de seguridad](https://github.com/invrnt/bento/blob/main/SECURITY.md).
