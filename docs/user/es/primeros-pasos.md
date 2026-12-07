# Primeros pasos

Bento guarda tus fotos y archivos en tu equipo y, si conectas tu cuenta de Telegram, una copia cifrada en tu propio Telegram. Así tienes tu biblioteca en todos tus equipos y una copia fuera de ellos.

## Antes de empezar

- Un ordenador con Windows (x64), macOS 13 o posterior (Apple silicon o Intel) o Ubuntu 22.04 (x64).
- Tu cuenta de Telegram y el móvil donde la usas, para escanear un código QR. Si prefieres no usar Telegram, puedes usar Bento solo en un equipo.
- Para el teléfono está [Bento para Android](android.md) (Android 10 o posterior); esta guía es para el equipo.

## Instalar Bento

- **Windows:** descarga el instalador (`Bento-<versión>-Setup.exe`) y ábrelo. Aún no tiene firma de código, así que SmartScreen puede mostrar «Windows protegió su PC»: elige **Más información** › **Ejecutar de todas formas**. Bento se instala para tu usuario y aparece en Inicio.
- **macOS:** descarga el `.dmg` de tu procesador (Apple silicon o Intel) y arrastra Bento a Aplicaciones. Aún no está firmado ni notarizado por Apple, así que macOS bloquea la primera apertura: ejecuta `xattr -dr com.apple.quarantine /Applications/Bento.app` en Terminal (o usa Ajustes del Sistema › Privacidad y seguridad › **Abrir igualmente** cuando macOS lo ofrezca) y abre Bento. Mientras la app no esté firmada, en macOS se actualiza descargando el nuevo `.dmg`.
- **Linux:** instala el paquete `.deb` con tu gestor de software o con `sudo apt install ./bento_*.deb`. También hay una versión portátil (`.zip`).

Las descargas están en la [página de versiones](https://github.com/invrnt/bento/releases/latest). Antes de abrir una descarga de Windows o macOS, comprueba que es auténtica: [Verificar tus descargas](verificar-descargas.md).

## Primer inicio

1. **Bienvenida.** Pulsa **Empezar**. Si ya usas Bento en otro equipo, elige **Ya uso Bento en otro dispositivo** y sigue [Añadir un dispositivo](anadir-dispositivo.md).
2. **Conecta tu Telegram.** Abre Telegram en tu móvil › Ajustes › Dispositivos › Vincular dispositivo de escritorio y escanea el QR. También puedes usar tu número de teléfono. Más detalles en [Conectar tu Telegram](conectar-telegram.md).
3. **Creando tu nube.** En unos segundos Bento crea tus canales privados y tus llaves, y te muestra «Conectado como» y tu nombre.
4. **Elige qué respaldar.** Activa las carpetas que quieras subir (Bento te sugiere Imágenes, Documentos y Escritorio) o añade otras con **Añadir carpeta…**. Pulsa **Continuar** y el respaldo empieza en segundo plano. Puedes elegir **Ahora no**. Más en [Respaldo automático](respaldo-automatico.md).
5. **Guarda tu kit de recuperación.** Es la llave de repuesto de tu nube. Guárdalo en PDF, imprímelo o cópialo, y confirma escribiendo su último grupo. Puedes pulsar **Más tarde**, pero Bento te lo recordará hasta que lo guardes. Más en [Kit de recuperación](kit-de-recuperacion.md).
6. **Listo.** Todo lo que guardes en Bento estará también en tu Telegram, cifrado.

### Usar Bento solo en este equipo

En la bienvenida, el enlace **Usar solo en este equipo** deja tu biblioteca únicamente en ese equipo: sin Telegram, sin nube, sin sincronización con otros dispositivos y sin kit de recuperación. Si cambias de idea, el tipo de almacenamiento está en Ajustes › Avanzado.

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
- Arrastra archivos o carpetas sobre otra carpeta, en la lista, en el árbol de carpetas de la izquierda o en la ruta de arriba (para subirlos de nivel), para moverlos. Si arrastras un elemento seleccionado, se mueve toda la selección. Mantén el puntero sobre una carpeta cerrada del árbol para abrirla.
- O usa **Mover** en el menú del elemento y elige la carpeta de destino.
- Justo después de mover, **Deshacer** en el aviso (o <kbd>Ctrl</kbd> + <kbd>Z</kbd>) lo devuelve todo a su sitio.

## Buscar y ver

- <kbd>Ctrl</kbd> + <kbd>K</kbd> (<kbd>⌘</kbd> + <kbd>K</kbd> en macOS) abre la búsqueda: por nombre y, si está activado, por el texto que aparece en tus imágenes y PDF.
- El reconocimiento de texto se activa automáticamente en equipos con al menos 4 núcleos y 8 GB de RAM; en otros puedes activarlo en Ajustes › Búsqueda inteligente.
- **Buscar por significado** encuentra cosas aunque no recuerdes las palabras exactas, como «cumpleaños en la playa». Es opcional: activa el interruptor en Ajustes › Búsqueda inteligente, revisa el tamaño (unos 310 MB), la licencia y desde dónde se descarga, y elige **Descargar y activar**. Bento descarga el modelo en segundo plano (puedes pausarlo y se reanuda solo si se corta la conexión), lo comprueba y después revisa tus archivos poco a poco, sin frenar el equipo. Tus archivos no salen del equipo; consulta [Privacidad y seguridad](privacidad-y-seguridad.md#búsqueda-inteligente).
- Pulsa <kbd>Espacio</kbd> sobre un archivo para verlo al momento: fotos, vídeos (con avance), PDF y texto.

## Siguientes pasos

- [Añadir otro equipo](anadir-dispositivo.md)
- [Privacidad y seguridad](privacidad-y-seguridad.md)
- [Preguntas frecuentes](preguntas-frecuentes.md)
