# Añadir un dispositivo

Puedes usar Bento en todos tus ordenadores. Todos ven la misma biblioteca y los cambios llegan solos: si renombras, mueves o borras algo en uno, los demás lo reflejan.

## Con un código (lo habitual)

**En el equipo que ya usa Bento:**

1. Ve a Ajustes › Dispositivos › **Añadir dispositivo**.
2. Verás un QR grande, un código como `K7Q2-MXR9-T4WA` (con botón para copiarlo), un enlace y el tiempo que le queda.

**En el equipo nuevo:**

1. Instala Bento y ábrelo.
2. En la bienvenida, elige **Ya uso Bento en otro dispositivo**.
3. Escribe el código o pega el enlace. Si alguien te mandó el enlace por Telegram u otra app, ábrelo en este equipo: la página web te ofrece **Abrir Bento** con el código ya puesto.
4. Verás cuatro emojis y el mensaje «Confirma en tu otro dispositivo».

**De vuelta en el equipo que ya usa Bento:**

1. Aparece la pregunta ¿Añadir «Portátil de Ana · Linux»? con cuatro emojis.
2. Comprueba que los emojis son **los mismos y en el mismo orden** que en el equipo nuevo.
3. Si coinciden, pulsa **Añadir**. Si no coinciden, pulsa **No soy yo**: alguien podría estar intentando colarse.

El equipo nuevo muestra «Descargando tu biblioteca…» con el avance, y tu biblioteca va apareciendo poco a poco. Las miniaturas llegan en segundo plano y los originales se descargan cuando los abres.

### Bueno saber

- El código caduca a los 10 minutos y sirve una sola vez. Si caduca, crea otro.
- Si el equipo nuevo todavía no tiene Telegram conectado, normalmente no tienes que hacer nada más: el equipo que ya usas lo autoriza al aprobar. Si Telegram no lo permite, el equipo nuevo te mostrará su propio QR de Telegram para escanearlo con el móvil.
- El código y los emojis existen para que solo **tu** equipo pueda unirse. Bento nunca te pedirá el código por chat, correo o teléfono.

## Entrar con tu teléfono

Lo más rápido si tu teléfono ya usa Bento:

1. En el equipo nuevo, elige **Entrar con mi teléfono** y escribe el número de tu cuenta de Telegram, con el código del país.
2. Tu teléfono (o cualquier otro dispositivo donde uses Bento) muestra «¿Estás entrando en Bento?». Ábrelo.
3. El equipo nuevo muestra un número de dos cifras. Escríbelo en el teléfono; Bento pide antes tu huella o el bloqueo de pantalla.
4. El equipo nuevo conecta tu Telegram y descarga tu biblioteca.

Si el aviso no llega, abre Bento en el teléfono: la solicitud espera en **Ajustes › Dispositivos**. Dura 10 minutos. Si escribes otro número o tocas **No fui yo**, no se comparte nada, la solicitud se cierra y ese dispositivo ignora las entradas con el teléfono durante 15 minutos (el código QR sigue funcionando). Bento nunca te pedirá este número por chat o por teléfono. Si la cuenta de Telegram que responde no es la del número que escribiste, el equipo nuevo no instala nada.

Los avisos llegan al teléfono por tu app de UnifiedPush si usas una, o si no por el servicio de avisos de Google. El relay de Bento guarda la solicitud cifrada con tu número durante esos 10 minutos; solo conoce un código corto que comparten muchos números.

## Si no tienes el otro equipo a mano

En el equipo nuevo, después de **Ya uso Bento en otro dispositivo**, pulsa **No tengo el otro dispositivo**:

1. Conecta tu Telegram (QR o número de teléfono).
2. Escribe tu [kit de recuperación](kit-de-recuperacion.md).
3. Bento abre tu nube y descarga tu biblioteca.

Esto también funciona si ya no tienes ningún otro equipo con Bento.

## Si el emparejamiento por código no funciona

Si el código no conecta (por ejemplo, porque una red bloquea la conexión), el equipo nuevo puede pedir acceso a través de tu Telegram:

1. En el equipo nuevo, conecta tu Telegram y pulsa **Pedir acceso a mis otros dispositivos** (o **Conectar Telegram en su lugar** tras **Entrar con mi teléfono**).
2. El equipo nuevo muestra un número de dos cifras.
3. Tu teléfono u otro equipo que ya usa Bento pregunta «¿Estás entrando en Bento?». Escribe el número que ves en el equipo nuevo. En el teléfono, Bento pide antes tu huella o el bloqueo de pantalla.
4. El equipo nuevo pregunta «¿Fuiste tú?». Responde que sí y termina.

Si escribes otro número, no se comparte nada y la solicitud se cierra; pide acceso de nuevo desde el equipo nuevo. Bento nunca te pedirá este número por chat o por teléfono: si alguien lo hace, toca **No fui yo**. Un dispositivo con un Bento anterior muestra cuatro emojis en su lugar: comprueba que coinciden en las dos pantallas.

Con este método, el nombre y el sistema del equipo nuevo se ven sin cifrar en tu canal «Bento · Sync» hasta que termina. Las llaves de tu nube siempre viajan cifradas.

## Renombrar un dispositivo

Ajustes › Dispositivos: elige el equipo y cambia su nombre. El nombre nuevo llega a todos tus equipos.

## Quitar un dispositivo

Hazlo cuando vendas, regales o pierdas un equipo. Desde **otro** equipo con Bento: Ajustes › Dispositivos, elige el equipo y quítalo. Bento:

1. Cierra la sesión de Telegram de ese equipo. Si Telegram todavía no lo permite (pasa cuando el equipo desde el que lo quitas inició sesión hace poco), te dirá que la cierres tú en Telegram › Ajustes › Dispositivos.
2. Cambia las llaves de tu nube y se las da solo a los equipos que siguen.
3. Te muestra un **kit de recuperación nuevo**. Guárdalo: el anterior deja de funcionar.

Lo que el equipo quitado ya había descargado sigue en ese equipo: no se puede borrar a distancia. Si puedes, borra Bento y su carpeta de datos en ese equipo antes de darlo.

> **Espacios compartidos.** Al añadir un dispositivo llegan con él tus [espacios compartidos](espacios-compartidos.md#tus-dispositivos-y-tu-kit), y al quitarlo Bento renueva también tu acceso a ellos, sin que hagas nada más. Quitar un dispositivo tuyo no te saca de ningún espacio.
