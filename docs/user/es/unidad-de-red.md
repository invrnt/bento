# Abrir Bento como unidad de red

Con `bento serve webdav` tu biblioteca de Bento aparece en el explorador de archivos de tu equipo como una unidad de
red: recorres tus carpetas y fotos, abres archivos y los copias fuera, sin descargarlo todo antes. También funciona con
[rclone](https://rclone.org) y con cualquier app que hable WebDAV.

English: [Open Bento as a network drive](../en/network-drive.md).

La unidad es **de solo lectura**: puedes abrir y copiar, pero nada se puede cambiar, mover ni borrar desde ella, así que
un explorador de archivos o una herramienta de sincronización nunca pueden estropear tu biblioteca. Para añadir o
cambiar cosas usa la app o las [órdenes `bento`](cli.md).

## Ponerla en marcha

Necesitas la [orden `bento`](cli.md) en un equipo donde Bento ya esté configurado. Escribe:

```sh
bento serve webdav
```

Muestra la dirección (`http://127.0.0.1:8765/`) y cómo conectarte, y sigue funcionando hasta que pulses **Ctrl+C**.
Tus archivos se descifran en este equipo, como siempre; la unidad solo existe mientras la orden está en marcha.

Dentro encontrarás dos carpetas:

- **Files**: tu unidad, con las mismas carpetas que en la app.
- **Photos**: tus fotos y vídeos por año y mes de captura (`Photos/2024/05`).

Opciones:

| Opción | Qué hace |
|---|---|
| `--port 9000` | Usa otro puerto (por defecto 8765; `0` elige uno libre). |
| `--space Familia` | Muestra un [espacio compartido](espacios-compartidos.md) en lugar de tu biblioteca. |
| `--bind 0.0.0.0 --allow-remote` | Deja que otros dispositivos de tu red se conecten (mira más abajo). |

## Windows

1. Abre el **Explorador de archivos**, haz clic derecho en **Este equipo** y elige **Conectar a unidad de red**.
2. En **Carpeta** escribe `\\localhost@8765\DavWWWRoot` (o `http://localhost:8765/`) y pulsa **Finalizar**.

La unidad aparece en **Este equipo**. Si Windows dice que no puede acceder a la carpeta, comprueba que el servicio
**WebClient** esté en marcha (Servicios ▸ WebClient ▸ Iniciar). Windows no abre archivos de más de 50 MB desde una
unidad de red salvo que subas ese límite: en la clave del registro
`HKEY_LOCAL_MACHINE\SYSTEM\CurrentControlSet\Services\WebClient\Parameters` pon `FileSizeLimitInBytes` en
`4294967295` y reinicia el servicio WebClient. rclone no tiene ese límite.

## macOS

1. En el **Finder** elige **Ir ▸ Conectarse al servidor…** (⌘K).
2. Escribe `http://localhost:8765/` y pulsa **Conectar**. Si lo pregunta, elige **Invitado**.

La unidad aparece en la barra lateral del Finder, en **Ubicaciones**, marcada como de solo lectura.

## Linux

- **Archivos de GNOME**: **Otras ubicaciones** y escribe `dav://localhost:8765/` en **Conectar al servidor**.
- **Dolphin de KDE**: escribe `webdav://localhost:8765/` en la barra de direcciones.
- Desde la terminal: `gio mount dav://localhost:8765/`, o `davfs2` si prefieres un punto de montaje.

## rclone

Úsalo directamente, sin archivo de configuración:

```sh
rclone lsf --webdav-url http://127.0.0.1:8765/ :webdav:Files
rclone copy --webdav-url http://127.0.0.1:8765/ :webdav:Photos/2024 ~/Imágenes/2024
```

O guárdalo una vez como remoto y luego usa `bento:`:

```sh
rclone config create bento webdav url=http://127.0.0.1:8765/ vendor=other
rclone copy bento:Files/Documentos ~/copia-documentos
```

## Desde otro dispositivo de tu red

Por defecto solo este equipo puede conectarse. Para abrir la unidad desde otro dispositivo (un portátil, un TV box),
ponla en marcha así:

```sh
bento serve webdav --bind 0.0.0.0 --allow-remote
```

Bento pedirá entonces un usuario (`bento`) y una contraseña generada para esta vez, que se muestra una sola vez al
arrancar. Conéctate con la dirección de red de este equipo en lugar de `localhost`, por ejemplo
`http://192.168.1.20:8765/`. La conexión es HTTP sin cifrar, así que la contraseña y tus archivos viajan sin cifrar
por tu red: hazlo solo en una red de confianza y detén el servidor al terminar. Con rclone añade
`--webdav-user bento --webdav-pass "$(rclone obscure CONTRASEÑA)"`. Windows solo envía contraseñas por HTTP sin
cifrar si cambias `BasicAuthLevel` a `2` en la clave del registro de WebClient de arriba.

## Conviene saber

- Si dos elementos de una carpeta tienen el mismo nombre, la unidad muestra el más nuevo como `nombre (2).ext`.
- Lo que subas aparece en pocos segundos; actualiza la carpeta en tu explorador.
- Los archivos que solo están en tu Telegram se traen al abrirlos, así que la primera vez que abras un vídeo grande
  puede tardar un poco.
- Escribir desde la unidad (soltar archivos, renombrar) llegará en una versión posterior.
