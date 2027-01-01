# Preguntas frecuentes

## ¿De verdad no tiene límite de espacio?

Telegram no cobra por espacio ni anuncia un límite total para lo que guardas en su nube, y Bento divide los archivos grandes en partes, así que el límite de Telegram por archivo no te afecta. Pero **no es un contrato**: Telegram puede cambiar sus condiciones, limitar la velocidad o restringir cuentas en cualquier momento, y Bento no puede evitarlo.

Además, Telegram elimina las cuentas que pasan demasiado tiempo sin conectarse (eliges el plazo en los ajustes de privacidad de Telegram), y con la cuenta se borraría tu nube. Para lo que no puedes perder, conserva también otra copia.

## ¿Qué puede ver Telegram?

Que tu cuenta tiene tres canales creados por Bento, el tamaño y la hora de cada parte cifrada que subes o descargas, y las sesiones de tus equipos, como con cualquier app de Telegram. **No** puede ver el contenido de tus archivos, sus nombres, las fechas o la ubicación de tus fotos, tus carpetas ni tus búsquedas.

Sí ve lo que tú decides enviar sin cifrar: las copias que compartes en un chat y lo que reenvías a la Bandeja hasta que Bento lo importa. Detalles en [Privacidad y seguridad](privacidad-y-seguridad.md).

## ¿Bento es una app oficial de Telegram?

No. Bento usa la API de Telegram con su propio identificador de aplicación y **no está afiliado a Telegram** ni respaldado por Telegram.

## ¿Lo permiten las condiciones de Telegram?

Bento es una app de Telegram de terceros. Usa la API oficial de Telegram (MTProto), la misma que usan todas las apps de Telegram, con el identificador de aplicación registrado de Bento (si compilas Bento tú mismo, registras el tuyo). Inicias sesión con tu propia cuenta, y Bento solo guarda tus propios archivos, cifrados, en canales privados que crea en esa cuenta. Solo actúa sobre otros chats cuando tú se lo pides: al compartir una copia o al importar de un chat que eliges.

Tu cuenta sigue sujeta a las [Condiciones de servicio de Telegram](https://telegram.org/tos), y Bento debe cumplir las [Condiciones de la API de Telegram](https://core.telegram.org/api/terms). Hicimos Bento para respetarlas, pero **no podemos garantizar cómo las aplica Telegram**: es decisión de Telegram, y las condiciones pueden cambiar. Telegram puede limitar o bloquear las cuentas que abusan de su API, por ejemplo con demasiadas peticiones («flood»).

Para quedarse lejos de esos límites, Bento limita cuántas transferencias hace a la vez, espera lo que Telegram pida cada vez que le dice que vaya más despacio (Actividad muestra entonces «Telegram pidió esperar un poco») y luego sigue solo. Como exigen las condiciones de la API, nunca usa lo que llega desde Telegram (tu Bandeja o los chats que importas) para el reconocimiento de texto ni para la búsqueda inteligente. Como con cualquier servicio que no controlas, conserva otra copia de lo que no puedes perder.

## ¿Puedo usar Bento sin Telegram?

Sí. En la bienvenida elige **Probar sin cuenta**: tu biblioteca se queda en ese equipo, sin nube, sin sincronización con otros dispositivos y sin kit de recuperación. Cuando quieras, **Activar respaldo** la sube cifrada a tu Telegram sin perder nada.

## ¿Qué pasa si pierdo el móvil?

Si tenía Bento para Android, quita el teléfono desde otro de tus dispositivos: Ajustes › Dispositivos, elige el teléfono y quítalo. Bento cierra su sesión de Telegram, cambia las llaves de tu nube y te da un kit de recuperación nuevo (guárdalo: el anterior deja de funcionar). Lo que el teléfono ya había descargado no se puede borrar a distancia; si activaste el [bloqueo de la app](android.md#bloqueo-de-la-app), para abrir Bento en él hace falta tu huella, tu rostro o el PIN del teléfono. Más en [Añadir un dispositivo](anadir-dispositivo.md#quitar-un-dispositivo).

Si solo usabas el móvil para Telegram, Bento no guardaba nada en él. En los dos casos tus otros dispositivos siguen funcionando: recupera tu cuenta de Telegram como harías normalmente y revisa en Telegram › Ajustes › Dispositivos qué sesiones están abiertas.

## ¿Qué pasa si pierdo un equipo?

Desde otro de tus equipos, en Ajustes › Dispositivos, quita el que perdiste: Bento cierra su sesión de Telegram, cambia las llaves de tu nube y te da un kit de recuperación nuevo. Lo que ese equipo ya tenía descargado no se puede borrar a distancia. Si era tu único equipo, instala Bento en otro, conecta tu Telegram y usa tu kit. Más en [Añadir un dispositivo](anadir-dispositivo.md#quitar-un-dispositivo).

## ¿Qué pasa si pierdo el kit de recuperación?

Mientras tengas un equipo con Bento, crea uno nuevo en Ajustes › Cuenta y nube; Bento cambia las llaves de tu nube y borra la copia que abría el anterior, así que deja de funcionar. Si pierdes **todos tus equipos y también el kit**, nadie, ni siquiera Bento, puede volver a abrir tu nube. Más en [Kit de recuperación](kit-de-recuperacion.md).

## ¿Necesito Telegram Premium?

No. Bento funciona con cuentas gratuitas de Telegram.

## ¿Hay app para móvil?

Sí, para Android. Bento para Android (Android 10 o posterior, 64 bits) es un dispositivo más de tu nube: respalda el carrete cifrado y tiene Fotos, Archivos, Buscar, compartir a Bento y bloqueo de la app. Todavía no está en Google Play: se instala desde el APK firmado de las [versiones de Bento en GitHub](https://github.com/invrnt/bento/releases). Para unirlo a tu nube, en tu computador abre Ajustes › Dispositivos › Añadir dispositivo y escanea el QR con el teléfono, o abre en él el enlace para unirte. Más en [Bento para Android](android.md).

Todavía no hay app para iPhone. En cualquier móvil puedes usar Telegram para mandar cosas a la [Bandeja](bandeja-de-telegram.md).

## ¿Puedo compartir con alguien que no usa Telegram?

Sí, las fotos: [crea un enlace público](compartir-e-importar.md#compartir-una-foto-con-un-enlace) que se abre en cualquier navegador durante 1 o 7 días. La foto se cifra en tu dispositivo y solo el enlace lleva la clave. Para otros archivos, [envía una copia por Telegram](compartir-e-importar.md).

## ¿Puedo compartir una biblioteca con mi familia?

Sí, con un [espacio compartido](espacios-compartidos.md): una segunda biblioteca que varias personas ven y completan, cada una con su propio Bento y su propia cuenta de Telegram. Esa guía explica cómo funciona y sus límites. No compartas para ello tu kit de recuperación ni tu cuenta de Telegram: darías acceso a toda tu nube.

## ¿Puedo ver mis archivos desde Telegram?

No. En los canales de Bento solo hay datos cifrados con nombres sin sentido. Para ver tus archivos usa Bento.

## ¿Qué pasa si borro los canales de Bento en Telegram?

Borras tu nube. Bento guarda ahí tus archivos y la información para sincronizar tus equipos. No borres, edites ni abandones «Bento · Archivos» ni «Bento · Sync».

## ¿Cuánto tarda la primera copia?

Depende de cuánto tengas, de tu conexión y de Telegram. Con muchos archivos puede tardar horas o días. Bento trabaja en segundo plano y sigue donde lo dejó.

## ¿Funciona sin conexión?

Sí, en parte: ves tu biblioteca, buscas y abres lo que ya está en el equipo. Lo nuevo se sube y se sincroniza cuando vuelve la conexión.

## ¿Bento usa mis archivos para entrenar inteligencia artificial?

No. El reconocimiento de texto y la búsqueda funcionan en tu equipo, solo sobre tus archivos, y nada se usa para entrenar modelos. Bento no muestra publicidad. Sí envía estadísticas de uso seudónimas (cuántas veces usas cada función, nunca qué archivos ni qué buscas), y puedes apagarlas: [qué se envía](telemetria.md).

## ¿La búsqueda por significado envía mis archivos a algún sitio?

No. Lo único que Bento descarga es el modelo, una vez, cuando activas la función en Ajustes › Búsqueda inteligente. Después todo funciona en tu equipo, incluso sin conexión. Más en [Privacidad y seguridad](privacidad-y-seguridad.md#búsqueda-inteligente).

## ¿Qué pasa si desinstalo Bento?

Tu nube sigue en tu Telegram y tus otros equipos siguen funcionando. La carpeta de datos de ese equipo no se borra automáticamente. Si dejas de usar ese equipo para siempre, quítalo desde otro para cerrar su sesión de Telegram y cambiar las llaves.
