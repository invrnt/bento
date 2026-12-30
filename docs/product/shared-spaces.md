# Product: Shared Spaces

Audience: a family or a small group where each person already has (or is about to have) their own Bento on their own Telegram account, and wants one place that everybody sees and adds to. Nobody here should need to know what a channel, a key or an admin is. Contracts: [`architecture/shared-spaces.md`](../architecture/shared-spaces.md), [`api/shared-spaces-contract.md`](../api/shared-spaces-contract.md). Plan: [`design/shared-spaces.md`](../design/shared-spaces.md).

## The idea in one screen

- Everyone keeps **Mi espacio**: private, exactly as today.
- A **shared space** ("Familia", "Viaje a Cartagena") is a second library next to it. Everyone in it sees the same photos, folders, albums and trash, and can add to it from any of their devices.
- One switch at the top of the app chooses which space you are looking at. Whatever you upload goes to the space you are in.
- Spanish is the source of truth for copy; English goes through the dictionaries in the same change.

## Principles

- **A space feels like the app you already know.** Fotos, Álbumes, Drive, Papelera and search work the same inside a shared space; only the content changes. No new navigation model.
- **Always show where you are and who can see it.** The switcher names the space and shows its people; every upload surface says "Se guardará en Familia".
- **Nothing private moves by accident.** Bento never puts anything into a shared space unless the person chose it: by being in that space, by "Copiar a…", or by pointing a backup folder at it.
- **People, not devices.** A shared space lists people with their Telegram name and photo. Each person's devices are their own business, managed in Ajustes › Dispositivos as today.
- **One kit per person.** A shared space comes back with the personal recovery kit and appears by itself on every device the person adds. It has no code of its own.
- **Honest about limits**: joining shows everything already in the space; removing someone does not erase what they already downloaded; the organizer is the only one who can invite, remove and delete the space.

## Vocabulary

| Concept | Spanish | English |
|---|---|---|
| personal space | Mi espacio | My space |
| shared space | Espacio compartido | Shared space |
| owner | Organizador / Organizadora | Organizer |
| member | Miembro | Member |
| people of a space | Personas | People |
| invite | Invitar | Invite |
| admit a request | Admitir | Let in |

The first shared space is suggested as "Familia". The word "bóveda", "canal" or "clave" never appears outside Avanzado.

## Switching spaces

- **Desktop/web**: a switcher at the top of the sidebar, under the logo: a tile with the space's initial in its color, its name, and a chevron. The menu lists `Mi espacio`, each shared space (stacked faces of up to three members, a dot when something needs attention), and `Crear un espacio compartido…`. Keyboard: `Ctrl/⌘ + 1…5`.
- **Android**: the top app bar title becomes a chip with the space name; tapping opens a bottom sheet with the same list.
- The choice persists per device. URLs of a shared space are `/spaces/<id>/…` with the same sub-paths as today; personal URLs are unchanged.
- **Search** looks in the current space; a chip `Todos mis espacios` widens it, and results then carry a small space label.
- A space that is still downloading shows the existing bootstrap banner inside it ("Descargando Familia… 1.240 de 3.000").

## Creating a space

Switcher › `Crear un espacio compartido…` → one dialog:

- Title "Un espacio para compartir". Body: "Todos los que invites verán y podrán añadir fotos y archivos aquí. Tu espacio personal sigue siendo solo tuyo. Los espacios compartidos están en beta: guarda también en otro lugar lo que no quieras perder." The invitation says the beta sentence too, while shared spaces are in beta.
- Field `Nombre` (prefilled "Familia"), four color dots, primary `Crear espacio`.
- Progress "Creando Familia…" (≤ 10 s), then the app switches to the new space and opens **Invitar** directly.
- Limit reached: "Puedes tener hasta 4 espacios compartidos." Requests to join under way count too; with any: "Entre tus espacios y tus solicitudes ya llegas a 4, el máximo. Cancela una solicitud en Ajustes › Espacios."
- No answer: the dialog says that it is not known whether Familia is ready, keeps the name and the color as they were sent, and offers `Reintentar`, "no se creará dos veces". Every retry of the same form is the same creation (`creation_id`), so it never makes a second space.

## Inviting someone

Personas › `Invitar` (organizer only) opens a dialog:

- Title "Invita a alguien a Familia". A large QR, `Copiar enlace`, `Compartir…` (system share sheet on Android, desktop copies), and "Válida hasta el 14 de diciembre · sirve para una persona".
- Three plain steps: "1. Envíale el enlace o muéstrale el código. 2. Te avisaremos cuando pida entrar. 3. Tú decides si lo admites."
- A quiet line: "Verá todo lo que ya hay en Familia."
- While the dialog is open and a request arrives, it turns into the admit card below without the person doing anything.

**Admitting.** A request shows as a card in Personas, as an Activity item and as a notification ("Carlos Ruiz quiere entrar en Familia"):

- Telegram photo, name, `@usuario`, and one of: "Está en tus contactos de Telegram" (success tone) or "No está en tus contactos de Telegram. Admítelo solo si sabes quién es." (warning tone). When it is not known, the card says nothing about contacts: unknown is not a stranger.
- Buttons `Admitir` (primary) and `No conozco a esta persona`.
- After admitting: "Dando acceso a Carlos…" then "Carlos ya está en Familia". While they have not arrived: "Entrará en cuanto abra Bento. Tiene hasta el 14 de diciembre; si no llega a tiempo, normalmente podrás enviarle otra invitación."
- Open invitations are listed under Personas › Invitaciones with `Copiar enlace` and `Cancelar`.
- **Cancelling after admitting** has its own question, because it may be final. What decides is whether their Bento answered after they were let in, not whether they opened it to ask. If it never did they can be invited again; if it did they cannot enter with that Telegram account any more.
  - Their Bento answered already: "Ya admitiste a Carlos y su Bento ya respondió. Si cancelas ahora, esa cuenta de Telegram no podrá entrar en Familia, tampoco con otra invitación."
  - Otherwise it can still answer meanwhile, so both cases are said: "Si su Bento todavía no ha respondido, podrás enviarle otra; si ya respondió, esa cuenta de Telegram no podrá entrar en Familia."
  - Someone who was already in the space and only gets their access back stays in it, and the text says that instead.
- **How it ended** comes from the invitation (`outcome`), never from the list of people. "Carlos ya está en Familia" (or "Carlos recuperó el acceso a Familia") is the only success; the rest say what happened and what can be done:
  - Out of time: "Carlos no llegó a entrar. Se acabó el plazo de la invitación. Normalmente podrás enviarle otra." When the invitation was for somebody else by then, both cases as above.
  - Cancelled: "Se canceló el acceso de Carlos", with both cases as above.
  - Someone else got in with the same link: "Carlos no llegó a entrar. Con esa invitación entró Marta, y cada una sirve para una sola persona."
  - The organizer's devices changed, or another of them ended it: the reason, and both cases as above.
  - Someone who was already in: "La invitación de Carlos terminó. … Sigue en Familia."

## Accepting an invitation

Opening the link (or scanning the QR with the phone camera or Bento's scanner) shows one screen:

- The space tile, "Ana te invita a **Familia**", "Un espacio compartido de Bento. Verás lo que hay y podrás añadir fotos y archivos."
- Primary `Pedir entrar`. Secondary `Ahora no`.
- Then "Esperando a que Ana te admita" with "Puedes cerrar esta pantalla. Te avisaremos." The space appears in the switcher as "Familia · pendiente". The person's emojis are shown for later: the organizer has no keys to compare until they are in, so the text says that both can compare them once inside, in Personas › `Verificar…`.
- **Somebody who is in the space already** and asks again, because their Bento lost the access, is not told that they were let in: "Esperando a que Ana te devuelva el acceso", with the emojis Ana has to compare with them in person or on a call.
- When admitted: notification "Ya estás en Familia", the space opens and fills in progressively.
- **New to Bento**: the link opens the site page (`/invite`), which offers the downloads; after install the link opens first run with a header "Ana te invita a Familia". First run is the normal one (Telegram, personal space, recovery kit), then lands on the invitation screen. The kit step says: "Este kit también recupera tu acceso a los espacios compartidos."
- What is inside is only promised by an invitation that still leads in. The person's own one is titled "Tu invitación a Familia" and says that it is theirs.
- Problems, in human words: "Esta invitación caducó. Pídele a Ana una nueva." · "Esta invitación ya se usó." · "Ya estás en este espacio." · "Para unirte necesitas conectar tu Telegram." (local-only mode) · "Ana cambió sus dispositivos después de crear esta invitación. Pídele una nueva."
- Turned down or closed, which look the same from here: "Ana no te admitió o cerró esta invitación. Si crees que es un error, pídele otra. Si tampoco funciona, puede invitar a otra cuenta de Telegram tuya."
- The invitation knows its space by its id, not by its name: `Abrir Familia` opens exactly that one, and a newer link of the same space is offered instead of a request that still waits with an old one, or that was accepted but whose invitation ran out of time.

## Living in a shared space

- **Adding**: drag and drop, `Subir`, the Android share sheet and "Enviar a Bento" all go to the current space and say so ("Se guardará en Familia"). The share sheet and Send-to offer a destination line `Guardar en: Mi espacio ▾` that remembers the last choice.
- **Copy or move between spaces** (context menus, selection bars):
  - In Mi espacio: `Copiar a Familia`, `Mover a Familia` (a submenu when there are several spaces). A short dialog confirms it: who will see it, and a folder if the person wants one.
  - In a shared space: `Guardar en mi espacio`, `Mover a mi espacio`.
  - A card (a toast on Android) says "Copiando 24 elementos a Familia…" with its progress, also in Actividad, then "24 elementos copiados a Familia · Ver" and what could not be sent, with the reason. A move says "Copiado a Familia; terminando de subir" while it waits for the upload, and ends with "· Deshacer" (restores the originals from the trash). Hiding the card or leaving the page stops nothing. On the web a move can also be undone while it is still running, next to `Cancelar`, and `Deshacer movimientos…` keeps the undo at hand for 7 days.
  - Before a transfer into a shared space: "Los verán todas las personas de Familia." ("Lo verán…" for one item) (on the web always, in the dialog; elsewhere at least the first time).
- **Nothing in it yet**: Fotos and Archivos say "Lo que añadas aquí lo verán todas las personas de Familia."
- **Who added it**: the info panel of a file or photo shows "Añadido por Carlos · 3 dic", which takes the place of the device it came from. Folder and album headers show a small face. Lists stay clean: no per-row names.
- **Favoritos** in a shared space are the group's: the page is titled "Favoritos de Familia" and the heart tooltip says "Lo verán todos".
- **Novedades**: a slim, dismissible strip at the top of Fotos in a shared space, "Carlos añadió 24 fotos · hoy", opening those items. It says "fotos" / "photos" only when all of them are photos or videos; "archivos" / "files" when none is; "elementos" / "items" when there is some of each ("Carlos añadió 24 elementos · hoy", "Carlos added 24 items · today"). Its samples show the thumbnail of a photo or a video, and the icon and the name of anything else; opening one that is not a photo or a video goes to its folder in Drive with it selected. The notification uses the same word. One notification per person per day at most ("Carlos añadió 24 fotos a Familia"), switchable per space in Personas › `Avisarme de novedades`.
- **Papelera** of a shared space: shared. Rows show "Eliminado por Carlos · hace 2 días". Anyone can restore. `Eliminar para siempre` is offered on what the person added (the organizer on everything); otherwise the row says "Solo quien lo añadió o Ana puede eliminarlo para siempre". `Vaciar papelera` says how many items it will leave for others.
- **Many deletions**: when someone sends more than 200 items to the trash in a day, the others get an attention item "Carlos movió 240 elementos a la papelera de Familia" → `Ver papelera`.
- **Photo backup to a space**: Ajustes › Respaldo, each folder row gets `Guardar en: Mi espacio ▾`. Choosing a shared space asks once: "Las fotos nuevas de «Cámara» las verán todas las personas de Familia." Existing photos are not moved. The confirmation also says that each file stays in the space the folder had when Bento first saw it, and how many files left behind by an ended space would go along. If the folder's own space ended, it names the date since which the files not saved yet go too.
- **Telegram**: `Enviar por Telegram…` and `Importar de Telegram` work in any space. The Bandeja belongs to Mi espacio.
- **Me gusta y comentarios** ([design](../design/space-reactions-comments.md)): the viewer of a shared space shows `Me gusta` (a thumbs up, because the heart is already Favoritos) with its count, and the comments button with theirs. Comments open beside the photo on wide screens and as a sheet on the phone: who likes it ("Tú, Ana y Beto"), each comment with its time, "editado" and "Enviando…" until it is posted, `Editar` for its author and `Eliminar` for its author or the organizer. A comment its author deleted disappears; one the organizer deleted leaves "Eliminado por Ana". Members whose Bento is too old to show them are named: "Lucía aún no ve me gusta ni comentarios: necesita actualizar Bento." Past the daily limit (300 comments, 2,000 likes per space): "Llegaste al límite de hoy en este espacio. Inténtalo mañana."

## Personas (the space's page)

Reached from the switcher menu (`Personas y ajustes`) and from Ajustes › Espacios. Route `/spaces/<id>/people`.

- Header: space tile, name (editable by the organizer), "3 personas · 1,2 TB".
- **Personas**: rows with photo, name, `Organizadora`/`Miembro`, "Tú" on the own row, and a check mark when verified. Row menu: `Verificar…`, and for the organizer `Quitar de Familia…`.
- **Solicitudes** and **Invitaciones** (organizer): as above.
- `Avisarme de novedades` switch.
- `Reparar acceso` (organizer): "Bento renovará el acceso de las personas que están ahora en Familia. Nadie sale y no se pierde nada." When a key of the space is missing, that is not true: the question, in danger tone, first suggests opening Bento on the organizer's other devices, and then says what the engine foresees: "Si reparas ahora, Bento quitará a Beto de Familia, porque esa clave se envió desde su Bento. Su cuenta de Telegram no podrá volver." or "Por lo que Bento sabe ahora, nadie saldrá de Familia.", and "Lo que se añadió con la clave que falta se perderá si nadie la recupera." Without a forecast it says that somebody may be removed.
- Danger zone: `Salir de Familia…` (members) or `Eliminar Familia…` (organizer).

**Verificar.** A dialog with ten emojis in two rows: "Comprueba con Carlos, en persona o por llamada, que ve los mismos emojis en su Bento. Así sabes que nadie se metió en medio." Buttons `Coinciden` / `No coinciden` (the latter explains, to the organizer: "Quita a Carlos de Familia. Esa cuenta de Telegram no podrá volver a este espacio: para seguir compartiendo, crea un espacio nuevo o invita a otra cuenta suya."; to anyone else: "Avisa a Ana, que organiza Familia."). In this version a removed account cannot rejoin the same space, so never suggest inviting it again. If a verified person's emojis change: attention item "La seguridad de Carlos cambió. Vuelve a verificar."

**Quitar a alguien.** "¿Quitar a Carlos de Familia? Dejará de ver el espacio en todos sus dispositivos. Lo que ya descargó se queda en sus equipos. Lo que añadió se queda en Familia. No podrá volver a este espacio con esa cuenta de Telegram." → `Quitar`. No new recovery kit is involved. Result toast "Carlos ya no está en Familia".

**Salir.** "¿Salir de Familia? Dejarás de verla en todos tus dispositivos. Lo que añadiste se queda para los demás. Si quieres conservar algo, guárdalo antes en tu espacio." → `Salir`.

**Eliminar.** "Eliminar Familia para todos. Las 3 personas perderán el acceso y los archivos se borrarán de Telegram. No se puede deshacer." The person types the space name → `Eliminar para todos`.

**When it happens to you**: an attention item and a one-time notice in the switcher: "Ana te quitó de Familia" / "Ana eliminó Familia" / "Ya no tienes acceso a Familia" → `Entendido` removes it from the list. What the person did themselves is said as theirs ("Eliminaste Familia", "Saliste de Familia") and is neither announced nor marked as needing attention.

## Devices, recovery, trust

- Adding a device (pairing or recovery kit) brings every shared space with it. After the personal library appears, each space shows its own progress.
- Removing one of your devices also protects your shared spaces automatically; nothing to do. The result dialog adds one line: "También renovamos tu acceso a Familia."
- Ajustes › Cuenta y nube › Kit de recuperación adds: "También recupera tus espacios compartidos."
- Privacy copy (in-app and site): "En un espacio compartido, todo sigue cifrado: solo las personas del espacio pueden verlo. Telegram sabe qué cuentas participan y el tamaño de los archivos, no su contenido ni sus nombres."

## Settings

- New section **Espacios** in Ajustes: the list of spaces (tile, name, role, people count), each opening Personas; `Crear un espacio compartido`; pending invitations the person sent a request for, with `Cancelar`.
- Avanzado shows, per space, sync state and the last sync time (Android; the web does not yet).

## CLI

`bento spaces …` and `--space` ([contract § 11](../api/shared-spaces-contract.md#11-cli)). `bento spaces invite Familia` prints the link and a terminal QR; `bento spaces join LINK --wait` follows the request until the space is ready; approving shows the requester's Telegram name, username and contact status before asking for confirmation. Someone who lost access and comes back is let in only after comparing emojis: a question on a terminal, `--emojis` elsewhere, never `--yes` alone. `create` repeats a creation without an answer as the same one, `invites --finished` says how each invitation ended, `revoke` asks first when it takes the access away from somebody who was let in and is not in yet, and `repair` when it would remove somebody or lose content.

## Accessibility

- The switcher is a labelled menu button ("Espacio actual: Familia. Cambiar de espacio"); spaces are menu items with their role and people count in the accessible name.
- Color is never the only cue: the tile always shows the initial, and states use text.
- Emoji verification reads each emoji by name; both rows are one group with a label.
- Request cards, dialogs and the danger zone are reachable and operable by keyboard with visible focus; destructive confirmations do not default to the destructive button.

## Not in this version

Letting an account that was removed or left back into the same space, transferring the organizer role, co-organizers, read-only members, permissions per folder, a shared Bandeja, public links, reactions other than `Me gusta`, sharing a single album without a space, and automatic sharing rules ("comparte las fotos donde aparece…").
