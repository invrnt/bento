// Spanish copy of the invitation page (`/invite`) and the note of the first run;
// merged into `es` in ../dictionary.ts. Keep parity with ../en/spacesJoin.ts.
export const esSpacesJoin = {
  "joinSpace.ask": "Pedir entrar",
  "joinSpace.askAgain": "Pedir entrar otra vez",
  "joinSpace.back": "Volver a Bento",
  "joinSpace.blocked.already": "Ya estás en este espacio.",
  "joinSpace.blocked.expired": "Esta invitación caducó. Pídele a {owner} una nueva.",
  "joinSpace.blocked.former":
    "Tu cuenta de Telegram ya estuvo en este espacio y no puede volver a entrar. Pídele a {owner} que cree un espacio nuevo o que invite a otra cuenta tuya.",
  "joinSpace.blocked.limit":
    "Ya tienes {count} espacios compartidos, el máximo. Para entrar en este, antes sal de alguno.",
  "joinSpace.blocked.limit.requests":
    "Entre tus espacios y tus solicitudes ya llegas a {count}, el máximo. Para entrar en este, cancela antes una solicitud en Ajustes › Espacios.",
  "joinSpace.blocked.own": "Esta invitación es tuya. Envíasela a quien quieras invitar.",
  "joinSpace.blocked.used": "Esta invitación ya se usó o se canceló. Pídele a {owner} una nueva.",
  "joinSpace.body": "Un espacio compartido de Bento. Verás lo que hay y podrás añadir fotos y archivos.",
  "joinSpace.cancel.body":
    "Dejarás de pedir entrar en {space}. Mientras la invitación siga abierta, puedes volver a pedirlo con el mismo enlace.",
  "joinSpace.cancel.keep": "Seguir esperando",
  "joinSpace.cancel.late":
    "Ya te admitieron: {space} está a punto de aparecer. Si no lo quieres, podrás salir desde Personas.",
  "joinSpace.cancel.title": "¿Cancelar tu solicitud?",
  "joinSpace.cancelled": "Cancelaste tu solicitud.",
  "joinSpace.downloading.body": "Ya puedes entrar: lo que hay irá apareciendo.",
  "joinSpace.ended.expired":
    "La invitación caducó. Pídele a {owner} una nueva. Si tampoco funciona, puede invitar a otra cuenta de Telegram tuya.",
  "joinSpace.ended.generic": "Algo falló al entrar. Pídele a {owner} una invitación nueva.",
  "joinSpace.ended.gone": "Esta solicitud ya no existe. Abre otra vez el enlace de la invitación.",
  "joinSpace.ended.lost": "Se perdió el acceso a {space} antes de terminar de descargarlo. Habla con {owner}.",
  "joinSpace.ended.rejected":
    "{owner} no te admitió o cerró esta invitación. Si crees que es un error, pídele otra. Si tampoco funciona, puede invitar a otra cuenta de Telegram tuya.",
  "joinSpace.ended.rejected.noOwner":
    "No te admitieron o la invitación se cerró. Si crees que es un error, pide otra. Si tampoco funciona, pueden invitar a otra cuenta de Telegram tuya.",
  "joinSpace.ended.stale": "El espacio cambió después de crearse esta invitación. Pídele a {owner} una nueva.",
  "joinSpace.ended.title": "No pudiste entrar en {space}",
  "joinSpace.ended.unsafe":
    "Bento no pudo comprobar que la invitación sea de {owner}, así que no entró. Pídele una nueva.",
  "joinSpace.expires": "Válida hasta el {date}",
  "joinSpace.invalid": "El enlace está incompleto o no es de una invitación. Pide que te lo envíen otra vez.",
  "joinSpace.inviter": "quien te invitó",
  "joinSpace.joining.body":
    "Estamos preparando tu acceso. Puede tardar un poco si {owner} no tiene Bento abierto. Puedes cerrar esta pantalla.",
  "joinSpace.joining.title": "Ya te admitieron en {space}",
  "joinSpace.later": "Ahora no",
  "joinSpace.loading": "Leyendo la invitación…",
  "joinSpace.none":
    "Aquí no hay ninguna invitación abierta. Por seguridad, Bento no guarda el enlace: ábrelo otra vez.",
  "joinSpace.open": "Abrir {space}",
  "joinSpace.paste.label": "O pega aquí el enlace",
  "joinSpace.paste.submit": "Ver invitación",
  "joinSpace.preparing": "Tu Bento todavía se está preparando. En un momento podrás pedir entrar.",
  "joinSpace.private":
    "Tu espacio personal sigue siendo solo tuyo. Los espacios compartidos están en beta: guarda también en otro lugar lo que no quieras perder.",
  "joinSpace.readmission.body":
    "Tu cuenta ya estaba en {space}. Compara estos emojis con {owner}, en persona o por llamada: si ven los mismos y en el mismo orden, te devolverá el acceso.",
  "joinSpace.readmission.later": "Puedes cerrar esta pantalla. Para ver los emojis otra vez, abre el mismo enlace.",
  "joinSpace.readmission.title": "Esperando a que {owner} te devuelva el acceso",
  "joinSpace.ready.title": "Ya estás en {space}",
  "joinSpace.setUp": "Conectar mi Telegram",
  "joinSpace.setUp.body": "Para unirte necesitas conectar tu Telegram. Al terminar volverás a esta invitación.",
  "joinSpace.state.downloading": "Descargando…",
  "joinSpace.state.joining": "Ya te admitieron. Preparando tu acceso…",
  "joinSpace.state.readmission": "Esperando a que {owner} compare los emojis y te devuelva el acceso",
  "joinSpace.state.waiting": "Esperando a que te admitan",
  "joinSpace.title": "{owner} te invita a {space}",
  "joinSpace.title.expired": "La invitación a {space} caducó",
  "joinSpace.title.former": "No puedes volver a entrar en {space}",
  "joinSpace.title.noOwner": "Te invitaron a {space}",
  "joinSpace.title.own": "Tu invitación a {space}",
  "joinSpace.title.used": "La invitación a {space} ya no sirve",
  "joinSpace.unlock": "Desbloquear mi nube",
  "joinSpace.unlock.body":
    "Para unirte, primero desbloquea tu nube en este dispositivo. Al terminar volverás a esta invitación.",
  "joinSpace.waiting.body": "Avisamos a {owner}. Puedes cerrar esta pantalla: te avisaremos cuando te admita.",
  "joinSpace.waiting.cancel": "Cancelar solicitud",
  "joinSpace.waiting.emojis":
    "Cuando entres, tú y {owner} podrán comparar estos emojis en Personas\u00a0› Verificar, para comprobar que nadie se metió en medio:",
  "joinSpace.waiting.title": "Esperando a que te admitan en {space}",
  "joinSpace.waiting.until": "Si nadie responde antes del {date}, la solicitud caduca.",
} as const;
