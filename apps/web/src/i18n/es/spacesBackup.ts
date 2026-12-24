// Spanish copy of the backup destination picker;
// merged into `es` in ../dictionary.ts. Keep parity with ../en/spacesBackup.ts.
export const esSpacesBackup = {
  "spaceBackup.cancel": "Cancelar",
  "spaceBackup.choose": "Elige un espacio…",
  "spaceBackup.confirm": "Guardar en {space}",
  "spaceBackup.dialog.before": "Incluir lo que la carpeta ya tenía",
  "spaceBackup.dialog.beforeHint":
    "Añade también lo anterior que Bento todavía no ha guardado. Lo que ya guardó no cambia de sitio.",
  "spaceBackup.dialog.checking": "Comprobando qué falta por guardar…",
  "spaceBackup.dialog.endedAll": "También irá todo lo que hay en la carpeta y todavía no se ha guardado.",
  "spaceBackup.dialog.endedSince": "También irá lo que llegó a la carpeta desde el {date} y todavía no se ha guardado.",
  "spaceBackup.dialog.fixed":
    "Cada archivo se queda en el espacio que tenía la carpeta la primera vez que Bento lo vio, también si lo editas después.",
  "spaceBackup.dialog.newOneShot": "Lo que falta por importar de «{folder}» se guardará en {space}.",
  "spaceBackup.dialog.newOnly": "Las fotos y archivos nuevos de «{folder}» se guardarán en {space}.",
  "spaceBackup.dialog.onlyYou": "Solo los verás tú.",
  "spaceBackup.dialog.onward": "El cambio solo cuenta para los que lleguen a partir de ahora.",
  "spaceBackup.dialog.preparing": "Preparando… El cambio se está guardando.",
  "spaceBackup.dialog.title": "¿Guardar «{folder}» en {space}?",
  "spaceBackup.dialog.visible": "Los verán todas las personas de {space}.",
  "spaceBackup.dialog.waiting.one":
    "Además se enviará a {space} {count} archivo que se quedó sin copia cuando terminó su espacio.",
  "spaceBackup.dialog.waiting.other":
    "Además se enviarán a {space} {count} archivos que se quedaron sin copia cuando terminó su espacio.",
  "spaceBackup.done": "Listo: «{folder}» se guarda ahora en {space}",
  "spaceBackup.done.newOnly": "Listo: solo lo nuevo de «{folder}» se guardará en {space}",
  "spaceBackup.ended": "Ese espacio ya no está. Elige dónde guardar lo de esta carpeta.",
  "spaceBackup.ended.named": "{space} ya no está. Elige dónde guardar lo de esta carpeta.",
  "spaceBackup.error.checkFailed": "No se pudo comprobar qué falta por guardar. Reintenta antes de elegir.",
  "spaceBackup.error.generic": "No se pudo cambiar dónde se guarda. Inténtalo de nuevo en un momento.",
  "spaceBackup.error.notApplied":
    "El cambio no se aplicó: la carpeta cambió mientras tanto. Revisa lo que dice ahora y vuelve a intentarlo.",
  "spaceBackup.error.notReady": "{space} todavía no está listo: sus claves están en camino. Inténtalo en un momento.",
  "spaceBackup.error.spaceGone": "Ese espacio ya no está en este dispositivo. Elige otro.",
  "spaceBackup.label": "Guardar en",
  "spaceBackup.labelFor": "Guardar «{folder}» en",
  "spaceBackup.visible": "Lo ven todas las personas de {space}.",
  "spaceBackup.waiting.one":
    "{count} archivo se quedó sin copia cuando terminó su espacio. Elige dónde guardarlo. Lo nuevo va a {space}.",
  "spaceBackup.waiting.other":
    "{count} archivos se quedaron sin copia cuando terminó su espacio. Elige dónde guardarlos. Lo nuevo va a {space}.",
  "spaceBackup.waitingKeys": "Esperando las claves de {space}. Seguirá solo cuando lleguen.",
} as const;
