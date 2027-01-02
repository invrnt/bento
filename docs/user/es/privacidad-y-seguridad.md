# Privacidad y seguridad

English: [Privacy and security](../en/privacy-and-security.md). Política de privacidad: [docs/legal](../../legal/es/privacidad.md).

Bento está hecho para que tu nube sea ilegible para todos menos para tus equipos. Esta guía explica, sin letra pequeña, qué se cifra, qué puede ver Telegram, qué ve el relay de emparejamiento y qué no podemos proteger. Es el mismo texto que la página de seguridad del sitio web, salvo el apartado de [espacios compartidos](#espacios-compartidos), que están en beta.

## En pocas palabras

- Todo lo que Bento sube a Telegram se cifra antes en tu equipo, con llaves que solo tienen tus equipos y tu kit de recuperación.
- Telegram guarda datos ilegibles. Sabe que usas Bento, cuánto ocupa tu nube y cuándo subes o descargas.
- El relay pasa mensajes cifrados entre dos equipos mientras los emparejas y no guarda nada de eso más de 10 minutos. Para «Entrar con mi teléfono» guarda además, hasta 30 días, cómo avisar a tus equipos.
- Bento no tiene cuentas propias ni servidores con tus archivos. Envía estadísticas de uso seudónimas, sin contenido, que puedes apagar ([qué se envía](telemetria.md)).
- Si pierdes todos tus equipos y también tu kit de recuperación, nadie puede recuperar tu nube. Tampoco nosotros.

## Qué se cifra

Antes de subir nada, Bento cifra en tu equipo:

- el contenido de cada archivo, sus miniaturas y sus vistas previas;
- los nombres de archivos, carpetas y álbumes, y el tipo de cada archivo;
- las fechas, los datos de la cámara y la ubicación guardados en tus fotos;
- tus favoritos y cómo organizas tu biblioteca;
- las caras, los gatos y los perros que Bento encuentra en tus fotos y los nombres que les pones (Personas y mascotas: se analizan en tu computador, nunca en un servidor; puedes apagarlo y borrar esos datos en Ajustes);
- la lista de cambios con la que tus equipos se mantienen sincronizados.

### Cómo se cifra

- **AES-256-GCM**, un cifrado autenticado estándar: además de ocultar el contenido, detecta cualquier modificación. Si alguien altera, reordena o recorta un archivo cifrado, Bento lo rechaza.
- Cada nube tiene una **llave maestra aleatoria de 256 bits**. De ella salen llaves distintas para archivos, sincronización y cada uso, y cada archivo se cifra con su propia llave.
- Los archivos se cifran en bloques de 1 MiB, así Bento puede reproducir un vídeo o reanudar una descarga sin bajarlo entero. Al terminar comprueba la huella SHA-256 del archivo completo.
- En cada equipo, la sesión de Telegram y las llaves se guardan cifradas con una llave del dispositivo protegida por el almacén seguro del sistema (Llavero en macOS, protección de datos de Windows, Secret Service o KWallet en Linux). Si el sistema no ofrece almacén seguro, Bento usa un archivo protegido dentro de su carpeta de datos y te lo avisa; en la línea de comandos puedes [protegerlo con una contraseña](cli.md#proteger-la-llave-con-una-contraseña).

## Qué ve Telegram

Telegram es donde se guarda tu nube, así que conoce algunos datos sin contenido:

- **Que usas Bento.** Los tres canales privados se llaman «Bento · Archivos», «Bento · Sync» y «Bento · Bandeja», están en una carpeta de chats «Bento» y su descripción indica que los creó Bento.
- **Cuánto guardas y cuándo.** El número y el tamaño de las partes cifradas, y la hora de cada subida y descarga.
- **Tus equipos.** Cada equipo con Bento es una sesión de tu cuenta, visible en Telegram › Ajustes › Dispositivos con el nombre de la app, el modelo o sistema del equipo y su dirección IP, como cualquier otra app de Telegram.
- **Datos técnicos de tu nube.** Un mensaje fijado en «Bento · Sync» con identificadores internos, la fecha de creación, cuántas veces se cambiaron las llaves y una copia de tus llaves cifrada con tu código de recuperación.
- **Lo que ya sabe de tu cuenta.** Tu número de teléfono, tus contactos y tus chats. Bento no cambia nada de eso.

Telegram **no** ve el contenido de tus archivos, sus nombres, tipos, fechas o ubicación, tus carpetas, álbumes y favoritos, tus búsquedas ni el texto reconocido.

Los chats normales de Telegram se cifran entre tu app y los servidores de Telegram, pero Telegram puede leerlos. Por eso Bento cifra tus archivos antes de subirlos.

## Lo que tú decides enviar sin cifrar

Algunas funciones usan Telegram tal cual. Bento siempre te lo indica antes:

- **Compartir por Telegram**: Envía una copia normal, sin cifrar y con su nombre original, al chat que elijas. Telegram y las personas de ese chat pueden verla.
- **Bandeja de Telegram**: Lo que reenvías a «Bento · Bandeja» es un mensaje normal de Telegram. Bento lo importa, lo cifra en tu nube y borra el mensaje de la Bandeja a las 24 horas (puedes cambiar el plazo). El mensaje original sigue donde estaba.
- **Importar de Telegram**: Bento copia a tu nube, cifrados, los archivos de los chats que elijas. Los mensajes originales no se tocan.
- **Emparejar sin relay**: Si el relay no está disponible, el equipo nuevo publica en «Bento · Sync» una solicitud con su nombre, su sistema y su llave pública, y la borra al terminar. Las llaves de tu nube nunca viajan sin cifrar.

## Qué ve el relay de emparejamiento

Para que dos equipos se encuentren al emparejarlos, Bento usa un relay: un pequeño servicio en Cloudflare que reenvía mensajes entre ellos durante unos minutos.

- **Ve** las direcciones IP de los dos equipos (Cloudflare las procesa para entregar la conexión), los cuatro primeros caracteres del código, que nombran la «sala», la hora, y cuántos mensajes cifrados pasan y de qué tamaño.
- **No ve** los otros ocho caracteres del código, que nunca salen de tus equipos, ni el contenido de los mensajes, cifrados de extremo a extremo. Tampoco puede hacerse pasar por uno de tus equipos: sin esos ocho caracteres cualquier intento falla y el código se anula.
- **No guarda** las salas: cada sala dura como máximo 10 minutos y después se borra. Sus registros solo contienen nombres de eventos, cantidades y códigos de error. Para frenar abusos cuenta los intentos por un hash de tu dirección IP, y nunca escribe la IP ni su hash en un registro.
- **Para «Entrar con mi teléfono»** cada uno de tus equipos deja en el relay un identificador al azar y, en Android, la dirección para avisarle, bajo un fragmento del hash de tu número de Telegram que comparten muchísimos números. Se guarda hasta 30 días desde que el equipo lo renovó por última vez. La solicitud de un equipo nuevo va cifrada con tu número completo y se borra a los 10 minutos, y el aviso que despierta a tus equipos no lleva nombres ni números.

## Emparejar equipos con seguridad

Un código de emparejamiento como `K7Q2-MXR9-T4WA` tiene dos partes: los cuatro primeros caracteres identifican la sala en el relay y los ocho restantes son una contraseña de un solo uso.

- Con esa contraseña, tus dos equipos acuerdan una llave secreta con SPAKE2, un protocolo pensado para contraseñas cortas: quien observe o controle la conexión no puede deducir la contraseña ni probar otras sin que se note.
- Los cuatro emojis salen de esa llave. Si coinciden en las dos pantallas, estás conectado con tu equipo y no con otro. Si no coinciden, pulsa «No soy yo».
- Solo cuando apruebas en el equipo que ya usas, este envía las llaves de tu nube al nuevo, cifradas para ese equipo en concreto.
- El código caduca a los 10 minutos y sirve una sola vez.
- El enlace web lleva el código después del signo «#»: tu navegador no lo envía a ningún servidor.

## Kit de recuperación

- Es un código de 36 caracteres en 9 grupos, con 160 bits aleatorios y una suma de control que detecta errores al escribirlo.
- Tu nube en Telegram guarda una copia de tus llaves cifrada con ese código. Sin el código, esa copia no sirve: es imposible de adivinar.
- Con tu cuenta de Telegram y el código, cualquiera puede abrir tu nube. Guárdalo fuera de tus equipos: impreso o en un gestor de contraseñas.
- Tus equipos no guardan el código. Si lo pierdes, genera uno nuevo desde cualquier equipo con Bento; Bento borra la copia de tus llaves que abría el anterior, así que deja de funcionar.
- Bento no puede recuperarlo ni restablecerlo por ti.

## Quitar un equipo

Cuando quitas un equipo desde Ajustes › Dispositivos:

1. Bento cierra la sesión de Telegram de ese equipo. Si Telegram todavía no lo permite (ocurre cuando el equipo desde el que lo quitas inició sesión hace poco), te pedirá que la cierres en Telegram › Ajustes › Dispositivos.
2. Crea llaves nuevas para tu nube y se las da solo a los equipos que siguen.
3. Te muestra un kit de recuperación nuevo; el anterior deja de servir.

Lo que el equipo quitado ya había descargado sigue en ese equipo: no se puede borrar a distancia. Las llaves nuevas protegen lo que añadas desde entonces; lo que ya estaba en tu nube no se vuelve a cifrar, así que un equipo quitado que todavía entre a tu Telegram podría leerlo. Revisa Telegram › Ajustes › Dispositivos y cierra cualquier sesión que no reconozcas. Detalles en el [modelo de amenazas](../../security/threat-model.md) (en inglés).

## Espacios compartidos

Cómo se usan: [Espacios compartidos](espacios-compartidos.md).

Un espacio compartido se cifra igual que tu nube, con sus propias llaves. Las tienen solo las personas del espacio.

**Telegram ve:**

- qué cuentas participan, quién organiza el espacio y quién pide entrar;
- dos canales privados por espacio, «Bento · Compartido · Archivos» y «Bento · Compartido · Sync», que pertenecen a la cuenta de quien organiza;
- qué cuenta sube cada parte cifrada, su tamaño y la hora.

**Telegram no ve** el contenido de los archivos, sus nombres, las carpetas ni los álbumes. El nombre del espacio no aparece en los canales.

**La invitación** lleva el nombre del espacio, el de quien invita y un código secreto, pero ninguna llave que abra los archivos. En el enlace web todo eso va después del «#», así que no llega al servidor del sitio. Si la envías por un chat de Telegram, Telegram puede leerla. Quien la intercepte no entra sin que la persona que organiza admita su cuenta.

**Los emojis de verificación** protegen de un ataque poco probable pero posible: que alguien que lea la invitación y además controle los mensajes de Telegram ponga sus llaves en lugar de las del invitado. Si los diez emojis coinciden en las dos pantallas, eso no ha pasado. No te dicen si esa persona es de fiar.

**Lo que no podemos proteger:**

- Una persona del espacio puede descargar, copiar y enseñar todo lo que hay en él.
- Tienes que confiar en quien organiza el espacio: decide quién entra, puede borrar cualquier cosa del espacio y puede acabar con él para todos.
- Alguien del espacio con una app modificada puede hacer que deje de sincronizarse. Quien lo organiza lo arregla con **Reparar acceso** en **Personas**.
- Al quitar a alguien, Bento retira su cuenta de los canales y cambia las llaves, pero lo que ya descargó se queda en sus equipos.
- Las fotos conservan los datos de la cámara y la ubicación, y las personas del espacio pueden verlos.
- El espacio depende de la cuenta de Telegram de quien lo organiza. Si esa cuenta se elimina, o si alguien borra sus canales desde ella, se pierde para todos.
- Quien consiga a la vez tu cuenta de Telegram y tu kit de recuperación puede abrir también tus espacios compartidos.

## Tus equipos

Bento no pide contraseña al abrirse. En cada equipo, tu biblioteca (nombres, miniaturas y archivos descargados) está al alcance de tu usuario del sistema: protégelo con contraseña de inicio de sesión y, si puedes, con cifrado de disco.

## Lo que Bento no puede proteger

- Un equipo con software malicioso o en manos de otra persona con tu sesión abierta.
- Tu nube frente a quien consiga a la vez tu cuenta de Telegram y tu kit de recuperación.
- Tu nube si Telegram elimina o restringe tu cuenta, o si borras los canales de Bento.
- Las copias que compartes sin cifrar y lo que otras personas hagan con ellas.
- Los datos sin contenido que Telegram puede ver, descritos arriba.

## Actualizaciones

Bento consulta GitHub para saber si hay versiones nuevas. Las descarga en segundo plano, comprueba su tamaño y su huella SHA-256 antes de ofrecerlas y nunca se instala sin que pulses «Reiniciar para actualizar». La lista de versiones está firmada, y Bento la ignora si la firma no es válida. Los paquetes de Windows y macOS aún no tienen firma de código: compruébalos con el `SHA256SUMS` firmado ([Verificar tus descargas](verificar-descargas.md)). Las actualizaciones automáticas en macOS necesitan una app firmada, así que mientras tanto instalas tú las versiones nuevas desde la página de versiones.

## Búsqueda inteligente

La búsqueda por significado está apagada hasta que la activas, y funciona por completo en tu equipo:

- **Lo único que se descarga es el modelo.** Cuando eliges **Descargar y activar**, Bento descarga el modelo (EmbeddingGemma 2, unos 310 MB, licencia Apache-2.0) desde Hugging Face o, si no está disponible, desde las versiones de Bento en GitHub. Ese servicio ve tu dirección IP y qué archivo se pide; la descarga no lleva cookies ni identificadores tuyos, ni nada sobre tus archivos.
- **Se comprueba antes de usarlo.** El modelo está fijado a una versión exacta. Bento comprueba su tamaño y su huella SHA-256 y lo borra si no coincide.
- **Nada sale del equipo.** El motor que ejecuta el modelo viene dentro de Bento (Bento nunca descarga programas) y solo escucha en tu equipo, con una llave nueva cada vez que arranca. Tus archivos, su texto y tus búsquedas no se envían a ninguna parte.
- **Con batería** y poca carga, Bento pausa la revisión de tus archivos y sigue cuando conectas el cargador.
- **Quítalo cuando quieras** en Ajustes › Búsqueda inteligente: Bento borra el modelo y libera el espacio. La búsqueda por nombre, fecha y texto sigue funcionando.

Los resultados por significado son aproximados: pueden no encontrar un archivo o mostrar otros poco relacionados.

## Este sitio web

- No usa cookies, analíticas, fuentes ni scripts de terceros. Una política de seguridad de contenido estricta impide que sus páginas carguen o envíen nada fuera de este dominio.
- La página para añadir un equipo lee el código de la parte de la dirección que va tras «#», que los navegadores no envían al servidor, y no lo transmite.
- El sitio está alojado en Cloudflare Pages, que, como cualquier servidor web, recibe tu IP y los datos técnicos de cada visita.

## Reportar un problema de seguridad

Escríbenos a `security@bentocloud.app`. Te pedimos que no publiques los detalles hasta que hayamos podido corregirlo.
