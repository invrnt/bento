# Estadísticas de uso

English: [Usage statistics](../en/telemetry.md).

Bento envía cada día un resumen pequeño de cómo se usa: cuántas veces se usó cada función y, una vez por semana, rangos aproximados del tamaño de la biblioteca y de los espacios compartidos. Con eso decidimos qué mejorar, por ejemplo si los espacios compartidos se quedan cortos con su límite actual de personas. Esta página lista todo lo que se envía, dato por dato.

## En pocas palabras

- Viene encendido en el nivel **Mínimo**. Lo apagas en un toque y deja de enviar al instante.
- Va con un **seudónimo aleatorio** de la instalación, no con tu cuenta, tu número ni tu equipo. No es anónimo: con el seudónimo se pueden unir los resúmenes de una misma instalación. Por eso puedes cambiarlo y borrar lo enviado.
- **Nunca** incluye archivos ni su contenido, nombres de archivos, carpetas, álbumes o espacios, texto de búsquedas, rutas, tu número, tu cuenta de Telegram ni nada de las personas con quienes compartes.
- El servidor no guarda tu dirección IP y borra cada resumen a los 25 meses.
- Todo el código es público: el que envía está en `apps/engine/crates/bento-domain/src/telemetry.rs` y el que recibe en `apps/site/server/telemetry.js`.

## Cómo apagarlo

- **Escritorio:** Ajustes › General › Estadísticas de uso › Enviar estadísticas de uso.
- **Android:** Ajustes › Acerca de › Estadísticas de uso.
- **Terminal:** `bento telemetry off` (y `bento telemetry on` para volver a encenderlo). `bento telemetry status` muestra el nivel y el último envío.
- **Variables de entorno:** `DO_NOT_TRACK=1` lo apaga siempre, digan lo que digan los ajustes. `BENTO_TELEMETRY=off` o `BENTO_TELEMETRY=minimal` fija el nivel en ese equipo.
- **Integración continua:** si existe una variable como `CI`, `GITHUB_ACTIONS` o `GITLAB_CI`, no se envía nada, salvo que `BENTO_TELEMETRY=minimal` lo pida.
- Las versiones de desarrollo (compiladas sin optimizar o con la nube de pruebas) nunca envían.

Al apagarlo, Bento descarta lo que tenía contado y pendiente y no vuelve a conectarse a `bentocloud.app` para esto.

## Ver lo que se envía

En el escritorio, **Ver lo que se envía** abre los envíos de los últimos 30 días y los que esperan, tal como salen del equipo. En la terminal, `bento telemetry status --json` muestra lo mismo.

Un envío típico se ve así:

```json
{
  "schema": 1,
  "install": "3f0c…64 caracteres…9a1e",
  "day": "2027-01-10",
  "app_version": "0.8.0",
  "channel": "stable",
  "platform": "windows",
  "runtime": "desktop",
  "os_major": "10",
  "arch": "x64",
  "events": [
    { "name": "app.active", "background_only": false },
    { "name": "usage.daily", "counts": { "files_uploaded": 12, "search_queries": 3 } }
  ]
}
```

## Borrar lo enviado

- **Nuevo seudónimo:** los próximos envíos usan un seudónimo nuevo, sin relación con el anterior.
- **Borrar mis datos enviados** (o `bento telemetry delete`): pide al servidor borrar todo lo asociado a tus seudónimos recientes (hasta tres) y empieza con uno nuevo.

Si desinstalas Bento, el seudónimo se pierde con su carpeta de datos y ya no hay forma de relacionar lo enviado contigo. Lo que quede se borra a los 25 meses.

## Qué se envía

Cada envío lleva estos datos comunes:

| Dato | Qué es |
|---|---|
| `schema` | Versión del formato (hoy, `1`). |
| `install` | El seudónimo: la huella SHA-256 de un identificador aleatorio guardado en `telemetry.json`, en la carpeta de datos de Bento. Se renueva solo cada 13 meses. |
| `day` | El día (sin hora) al que corresponde el resumen. |
| `app_version`, `channel` | La versión de Bento y si es estable (`stable`) o beta (`beta`). |
| `platform`, `runtime` | `windows`, `macos`, `linux`, `android` o `ios`, y si es la app de escritorio (`desktop`), un servidor sin pantalla o la CLI (`headless`) o el teléfono (`android` o `ios`). |
| `os_major`, `arch` | Solo la versión mayor del sistema (por ejemplo, `14`) y la arquitectura (`x64`, `arm64`). |

Y una lista de eventos:

| Evento | Cuándo | Datos |
|---|---|---|
| `app.active` | Cada día que Bento estuvo en marcha. | `background_only`: si solo trabajó en segundo plano, sin que nadie abriera una pantalla o un comando. |
| `usage.daily` | Cada día con uso. | `counts`: cuántas veces se usó cada función (solo las que se usaron, máximo 999 cada una). La lista está abajo. |
| `space.limit_reached` | Cuando un espacio compartido rechaza a alguien por su límite. | `limit`: `members` (personas) u `open_invites` (invitaciones abiertas), y `count`: el límite que se alcanzó. |
| `settings.weekly` | Una vez por semana. | Si están activos el respaldo automático, el reconocimiento de texto y la búsqueda inteligente, y cuántos equipos tienes (`0` a `9`, o `10+`). |
| `library.weekly` | Una vez por semana. | Rangos del número de elementos (`0`, `1-99`, `100-999`, `1k-10k`, `10k-100k`, `100k+`) y del tamaño (`<1GB`, `1-10GB`, `10-100GB`, `100GB-1TB`, `1TB+`), en total y solo de fotos y vídeos. |
| `spaces.weekly` | Una vez por semana. | Cuántos espacios compartidos creaste y a cuántos te uniste, cuántas personas hay en cada uno (solo el número, ordenado) y el mayor número de invitaciones abiertas en uno de ellos. |
| `onboarding.step` | Una vez por paso. | `step`: conectar la biblioteca, primera subida, segundo equipo, primer espacio creado o primer espacio al que te uniste, e `install_age`: cuánto tardó, en rangos (`0d`, `1-6d`, `7-29d`, `30-89d`, `90d+`). |
| `update.result` | El día que arranca una versión nueva. | La versión anterior, la nueva y el resultado. |

Las funciones que cuenta `usage.daily`: `files_uploaded`, `files_downloaded`, `files_opened`, `folders_created`, `search_queries`, `albums_created`, `favorites_changed`, `photo_edits`, `items_trashed`, `items_restored`, `telegram_shares`, `inbox_imports`, `takeout_imports`, `folder_imports`, `backup_sources_added`, `device_pairings`, `spaces_created`, `space_invites_created`, `space_joins` y `space_items_moved`. Se cuenta la acción, nunca sobre qué se hizo.

## Cómo viaja y se guarda

- Bento envía un resumen al día y otro semanal (también el día que se actualiza) a `https://bentocloud.app/api/telemetry/v1/events`, por HTTPS y sin cookies. Si falla, lo reintenta unas pocas veces durante una semana y luego lo descarta.
- El servidor rechaza cualquier dato que no esté en esta lista, vuelve a cifrar el seudónimo con una clave secreta antes de guardarlo y no guarda la dirección IP ni otros datos de la conexión.
- Los resúmenes se guardan 25 meses en una base de datos de Cloudflare. Solo publicaremos cifras agregadas.

Más detalle legal en la [política de privacidad](https://bentocloud.app/privacy/#telemetria).
