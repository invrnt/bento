# Primeros pasos

Bento guarda tus fotos y archivos en tu equipo y, si conectas tu cuenta de Telegram, una copia cifrada en tu propio Telegram. Así tienes tu biblioteca en todos tus equipos y una copia fuera de ellos.

## Antes de empezar

- Un ordenador con Windows (x64), macOS 13 o posterior (Apple silicon o Intel) o Ubuntu 22.04 (x64).
- Tu cuenta de Telegram y el móvil donde la usas, para escanear un código QR. Si prefieres no usar Telegram, puedes usar Bento solo en un equipo.
- Para el teléfono está [Bento para Android](android.md) (Android 10 o posterior); esta guía es para el equipo.

## Instalar Bento

Lo más sencillo es una línea pegada en una terminal. Descarga Bento de la [página de versiones](https://github.com/invrnt/bento/releases/latest), comprueba por ti la firma de la versión y el SHA-256 del archivo, se detiene si algo no coincide e instala Bento para tu usuario, sin permisos de administrador.

- **Windows:** abre **PowerShell** (Inicio › escribe «PowerShell») y pega:

  ```powershell
  irm https://bentocloud.app/install.ps1 | iex
  ```

  Bento se instala, se abre y aparece en Inicio. A partir de ahí se actualiza solo.
- **macOS:** abre **Terminal** y pega:

  ```sh
  curl -fsSL https://bentocloud.app/install.sh | sh
  ```

  Bento queda en tu carpeta Aplicaciones (`~/Applications`); ábrelo desde Launchpad o Spotlight. Mientras la app no esté firmada, vuelve a ejecutar la misma línea para actualizarla.
- **Linux:** la misma línea que en macOS, en una terminal. Funciona en la mayoría de distribuciones x64 y añade Bento a tu menú de aplicaciones. Si prefieres un paquete, instala el `.deb` con tu gestor de software o con `sudo apt install ./bento-desktop_*.deb`; también hay una versión portátil (`.zip`) y un `.AppImage` que funciona sin instalar (`chmod +x Bento-*.AppImage` y ábrelo).

**¿Por qué un comando y no un botón de descarga?** Los paquetes de Bento para Windows y macOS aún no tienen firma de código (el certificado está en trámite, ver la [política de firma de código](https://github.com/invrnt/bento/blob/main/CODE_SIGNING.md)). Cuando un navegador descarga una app sin firmar, SmartScreen en Windows y Gatekeeper en macOS avisan de que podría ser insegura. El comando hace la comprobación que esos avisos piden: verifica que el archivo es exactamente el que Bento publicó y firmó. Los scripts son cortos y abiertos: si quieres, lee [`install-desktop.ps1`](https://github.com/invrnt/bento/blob/main/scripts/install/install-desktop.ps1) e [`install-desktop.sh`](https://github.com/invrnt/bento/blob/main/scripts/install/install-desktop.sh) antes de ejecutarlos. En Windows 11 con **Control inteligente de aplicaciones** activado, Windows puede seguir bloqueando Bento hasta que esté firmado; en ese caso usa la descarga manual de abajo, solo después de comprobarla.

**Descarga manual.** También puedes descargar tú el instalador de la [página de versiones](https://github.com/invrnt/bento/releases/latest), comprobarlo ([Verificar tus descargas](verificar-descargas.md)) y abrirlo:

- **Windows:** `Bento-<versión>-Setup.exe`. SmartScreen puede mostrar «Windows protegió su PC»: elige **Más información** › **Ejecutar de todas formas**.
- **macOS:** el `.dmg` de tu procesador (Apple silicon o Intel); arrastra Bento a Aplicaciones. macOS bloquea la primera apertura: ejecuta `xattr -dr com.apple.quarantine /Applications/Bento.app` en Terminal (o usa Ajustes del Sistema › Privacidad y seguridad › **Abrir igualmente** cuando macOS lo ofrezca). Mientras la app no esté firmada, en macOS se actualiza descargando el nuevo `.dmg`.

## Primer inicio

1. **Bienvenida.** Pulsa **Empezar con respaldo en Telegram** (la opción recomendada). Si ya usas Bento en otro equipo, elige **Ya uso Bento en otro dispositivo** y sigue [Añadir un dispositivo](anadir-dispositivo.md).
2. **Conecta tu Telegram.** Abre Telegram en tu móvil › Ajustes › Dispositivos › Vincular dispositivo de escritorio y escanea el QR. También puedes usar tu número de teléfono. Más detalles en [Conectar tu Telegram](conectar-telegram.md).
3. **Creando tu nube.** En unos segundos Bento crea tus canales privados y tus llaves, y te muestra «Conectado como» y tu nombre.
4. **Guarda tu kit de recuperación.** Es la llave de repuesto de tu nube. Guárdalo en PDF, imprímelo o cópialo, y confirma escribiendo el código completo desde donde lo guardaste. Puedes pulsar **Más tarde**, pero Bento te lo recordará hasta que lo guardes. Más en [Kit de recuperación](kit-de-recuperacion.md).
5. **Listo.** Todo lo que guardes en Bento estará también en tu Telegram, cifrado.

### Probar Bento sin cuenta

En la bienvenida, **Probar sin cuenta** abre Bento al instante, sin Telegram. Tus fotos y archivos quedan solo en ese equipo: sin nube, sin sincronización con otros dispositivos y sin kit de recuperación. Mientras no tengas respaldo, la barra lateral muestra **Sin respaldo** y Fotos te recuerda cuántos archivos están solo ahí (puedes pulsar **Ahora no** para ocultarlo una semana).

Cuando quieras, pulsa **Activar respaldo**: escaneas el QR con Telegram (o usas tu número) y listo. Bento sube cifrado todo lo que ya tenías; no se pierde nada. Después guarda tu kit de recuperación desde el aviso que aparece en Actividad.

## Saber qué está haciendo Bento

- **Pie de la barra lateral:** tu foto de Telegram, el espacio que ocupa tu nube y una línea de estado, por ejemplo «Todo al día ✓», «Subiendo 12 archivos · 3 min», «Sin conexión — se reanudará solo» o «Telegram pidió esperar 4 min». Haz clic para abrir **Actividad**.
- **Actividad:** lo que se está subiendo o descargando, la cola, si está en pausa y los avisos que necesitan algo de ti, cada uno con un botón (**Reintentar**, **Abrir ajustes**, **Guardar kit**).
- **Icono en la bandeja del sistema o en la barra de menús:** el mismo estado y las opciones **Abrir Bento**, **Pausar respaldo** o **Reanudar respaldo** y **Salir**.

Bento solo te avisa con notificaciones cuando tienes que hacer algo.

## Bento sigue funcionando en segundo plano

Al cerrar la ventana, Bento sigue respaldando y sincronizando en segundo plano; la primera vez te lo avisa. Para cerrarlo del todo, usa **Salir** en el icono. Después del primer inicio, Bento se abre solo al iniciar sesión en el equipo. Puedes cambiar ambas cosas en Ajustes › General.

## Añadir archivos

- Arrastra archivos o carpetas a cualquier parte de la ventana, o pega desde el portapapeles.
- Desde tu sistema: **Enviar a › Bento** en Windows, o **Abrir con › Bento** en macOS y Linux.
- Desde el móvil: reenvíalos a la [Bandeja de Telegram](bandeja-de-telegram.md).
- O deja que el [respaldo automático](respaldo-automatico.md) suba tus carpetas.

## Organizar archivos

- Para seleccionar varios elementos con el ratón, haz clic en un espacio vacío de la lista o la cuadrícula y arrastra: se
  dibuja un recuadro y se seleccionan los elementos que toca. Con Ctrl (Cmd en macOS) o Mayús se añaden a la selección
  actual; Esc cancela; un clic en un espacio vacío limpia la selección.
- Para seleccionar varios elementos seguidos, marca la casilla del primero y luego, con Mayús pulsada, la del último:
  también se seleccionan todos los que hay en medio, en el orden en que los ves. Mayús+clic sobre un elemento (no su
  casilla) selecciona el mismo rango.
- Arrastra archivos o carpetas sobre otra carpeta, en la lista, en el árbol de carpetas de la izquierda o en la ruta de arriba (para subirlos de nivel), para moverlos. Si arrastras un elemento seleccionado, se mueve toda la selección. Mantén el puntero sobre una carpeta cerrada del árbol para abrirla.
- O usa **Mover** en el menú del elemento y elige la carpeta de destino.
- Justo después de mover, **Deshacer** en el aviso (o <kbd>Ctrl</kbd> + <kbd>Z</kbd>) lo devuelve todo a su sitio.

## Buscar y ver

- <kbd>Ctrl</kbd> + <kbd>K</kbd> (<kbd>⌘</kbd> + <kbd>K</kbd> en macOS) abre la búsqueda: por nombre y, si está activado, por el texto que aparece en tus imágenes y PDF.
- El reconocimiento de texto se activa automáticamente en equipos con al menos 4 núcleos y 8 GB de RAM; en otros puedes activarlo en Ajustes › Búsqueda inteligente.
- **Buscar por significado** encuentra cosas aunque no recuerdes las palabras exactas, como «cumpleaños en la playa». Es opcional: activa el interruptor en Ajustes › Búsqueda inteligente, revisa el tamaño (unos 310 MB), la licencia y desde dónde se descarga, y elige **Descargar y activar**. Bento descarga el modelo en segundo plano (puedes pausarlo y se reanuda solo si se corta la conexión), lo comprueba y después revisa tus archivos poco a poco, sin frenar el equipo. Tus archivos no salen del equipo; consulta [Privacidad y seguridad](privacidad-y-seguridad.md#búsqueda-inteligente).
- Pulsa <kbd>Espacio</kbd> sobre un archivo para verlo al momento: fotos, vídeos (con avance), PDF y texto.

## Editar una foto

En el visor de fotos, elige **Editar** (o pulsa <kbd>E</kbd>) para recortar, girar o voltear una foto, señalar con
flechas, recuadros y números, escribir encima o tapar algo con un bloque o pixelado. Cada marca se puede mover hasta
que guardas, y <kbd>Ctrl</kbd> + <kbd>Z</kbd> deshace. **Guardar copia** añade la foto editada junto a la original,
cifrada como las demás; la original no cambia. La copia no lleva la ubicación.

## Siguientes pasos

- [Añadir otro equipo](anadir-dispositivo.md)
- [Privacidad y seguridad](privacidad-y-seguridad.md)
- [Preguntas frecuentes](preguntas-frecuentes.md)
