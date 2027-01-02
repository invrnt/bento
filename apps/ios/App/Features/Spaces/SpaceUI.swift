import BentoAPI
import BentoData
import BentoDesign
import SwiftUI

// MARK: - Tile and colors

/// The four colors a shared space can have (`SpaceValues.colors`), with Laca's tokens.
enum SpaceColor: String, CaseIterable, Identifiable {
    case indigo, shu, green, amber

    var id: String { rawValue }

    init(wire: String?) {
        self = SpaceColor(rawValue: wire ?? "") ?? .indigo
    }

    var fill: Color {
        switch self {
        case .indigo: BentoColor.spaceIndigo
        case .shu: BentoColor.spaceShu
        case .green: BentoColor.spaceGreen
        case .amber: BentoColor.spaceAmber
        }
    }

    var content: Color {
        switch self {
        case .indigo: BentoColor.onSpaceIndigo
        case .shu: BentoColor.onSpaceShu
        case .green: BentoColor.onSpaceGreen
        case .amber: BentoColor.onSpaceAmber
        }
    }

    var name: LocalizedStringKey {
        switch self {
        case .indigo: "Azul"
        case .shu: "Rojo"
        case .green: "Verde"
        case .amber: "Ámbar"
        }
    }
}

/// The first letter people see of a name (an emoji counts as one).
func spaceInitial(_ name: String?) -> String {
    guard let first = name?.trimmingCharacters(in: .whitespacesAndNewlines).first else { return "?" }
    return String(first).uppercased()
}

/// A space's name, or "Espacio compartido" when it has none.
func spaceName(_ name: String?) -> String {
    let trimmed = name?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
    return trimmed.isEmpty ? String(localized: "Espacio compartido") : trimmed
}

/// The tile of a space: its initial in its color; Mi espacio (`ref == nil`) is a person on the sunken well. Color is
/// never the only cue, the initial always shows.
struct SpaceTile: View {
    let name: String?
    let color: String?
    let personal: Bool
    var size: CGFloat = 40

    init(_ ref: SpaceRef?, size: CGFloat = 40) {
        personal = ref?.isPersonal ?? true
        name = ref?.name
        color = ref?.color
        self.size = size
    }

    init(name: String?, color: String?, size: CGFloat = 40) {
        personal = false
        self.name = name
        self.color = color
        self.size = size
    }

    var body: some View {
        let palette = SpaceColor(wire: color)
        let shape = BentoShape.rounded(size < 32 ? BentoRadius.sm : BentoRadius.md)
        ZStack {
            if personal {
                Image(systemName: "person.fill").font(.system(size: size * 0.42, weight: .medium))
                    .foregroundStyle(BentoColor.inkMuted)
            } else {
                Text(verbatim: spaceInitial(name))
                    .bentoFont(size < 32 ? .metadata : .labelStrong)
                    .foregroundStyle(palette.content)
                    .lineLimit(1)
            }
        }
        .frame(width: size, height: size)
        .background(personal ? BentoColor.sunken : palette.fill, in: shape)
        .accessibilityHidden(true)
    }
}

// MARK: - Texts

extension SpaceResponse {
    var displayName: String {
        isPersonal ? String(localized: "Mi espacio") : spaceName(name)
    }

    var roleText: String {
        isOwner ? String(localized: "Organizador/a") : String(localized: "Miembro")
    }

    /// "Organizador/a · 3 personas", with "Necesita tu atención" when it does.
    var supportingText: String {
        if isPersonal { return String(localized: "Solo tuyo") }
        let line = CollectionsFormat.pair(roleText, String(localized: "\(membersCount) personas"))
        return needsAttention ? CollectionsFormat.pair(line, String(localized: "Necesita tu atención")) : line
    }

    /// "Ana te quitó de Familia", "Eliminaste Familia" or "Ya no tienes acceso a Familia".
    var endedText: String {
        let space = displayName
        let organizer = owner?.name.trimmingCharacters(in: .whitespaces)
        if state == SpaceValues.left { return String(localized: "Saliste de \(space)") }
        if endedByMe { return String(localized: "Eliminaste \(space)") }
        if let organizer, !organizer.isEmpty {
            if state == SpaceValues.removed { return String(localized: "\(organizer) te quitó de \(space)") }
            if state == SpaceValues.closed { return String(localized: "\(organizer) eliminó \(space)") }
        }
        return String(localized: "Ya no tienes acceso a \(space)")
    }

    /// "Descargando Familia… 1.240 de 3.000".
    var bootstrapText: String {
        guard let progress = bootstrap, progress.total > 0 else {
            return String(localized: "Descargando \(displayName)…")
        }
        let done = CollectionsFormat.count(progress.done)
        let total = CollectionsFormat.count(progress.total)
        return String(localized: "Descargando \(displayName)… \(done) de \(total)")
    }
}

extension SpaceJoinResponse {
    var stateText: String {
        switch state {
        case "joining": String(localized: "Ya te admitieron. Preparando tu acceso…")
        case "bootstrapping": String(localized: "Descargando…")
        default: String(localized: "Esperando a que te admitan")
        }
    }
}

/// 1 to 40 characters, counted as people see them.
func isSpaceName(_ name: String) -> Bool {
    (1...40).contains(name.trimmingCharacters(in: .whitespacesAndNewlines).count)
}

// MARK: - Problems

/// A refused `/spaces` action with the details the screens need (Android's `SpaceProblem`).
struct SpaceProblem: Equatable, Error {
    static let syncPending = "space_sync_pending"
    static let notReady = "space_not_ready"
    static let uploadsPending = "space_uploads_pending"
    static let requestChanged = "space_request_changed"
    static let keysMissing = "space_keys_missing"
    static let alreadyMember = "space_already_member"
    static let limit = "space_limit_reached"
    static let vault = "vault_not_ready"
    static let invalid = "validation_failed"
    static let notFound = "space_not_found"
    static let requestGone = "space_request_not_found"
    static let flood = "telegram_flood_wait"
    static let inviteInvalid = "space_invite_invalid"

    var code: String
    var reason: String?
    var uploads = 0
    var changes = 0
    var retryAfterSeconds: Int?

    init(code: String, reason: String? = nil, uploads: Int = 0, changes: Int = 0, retryAfterSeconds: Int? = nil) {
        self.code = code
        self.reason = reason
        self.uploads = uploads
        self.changes = changes
        self.retryAfterSeconds = retryAfterSeconds
    }

    init(_ error: any Error) {
        let problem = APIProblem(error)
        let details = APIError.from(error)?.problem?.details
        self.init(
            code: problem.code,
            reason: details?["reason"]?.stringValue,
            uploads: details?["uploads"]?.intValue ?? 0,
            changes: details?["changes"]?.intValue ?? 0,
            retryAfterSeconds: problem.retryAfterSeconds
        )
    }

    var needsRepair: Bool { code == Self.keysMissing || (code == Self.syncPending && reason == "keys_missing") }
    /// The same call works in a moment.
    var soon: Bool { code == Self.notReady || (code == Self.syncPending && !needsRepair) }

    /// What it means and what to do next; `space` is the space's name.
    func text(space: String) -> String {
        if code == Self.flood {
            let minutes = max(1, ((retryAfterSeconds ?? 60) + 59) / 60)
            return String(localized: "Telegram pidió esperar \(minutes) minutos. Inténtalo después.")
        }
        if needsRepair {
            return String(localized: "Falta renovar el acceso a \(space). Usa «Reparar acceso» en Personas y vuelve a intentarlo.")
        }
        if code == Self.syncPending, reason == "cleanup" {
            return String(localized: "Bento todavía está borrando lo que había de \(space) en este teléfono. Inténtalo de nuevo en un momento.")
        }
        switch code {
        case Self.syncPending:
            return String(localized: "\(space) todavía está enviando cambios a Telegram. Inténtalo de nuevo en un momento.")
        case Self.notReady:
            return String(localized: "\(space) todavía no está listo en este teléfono. Inténtalo de nuevo en un momento.")
        case Self.notFound, SpaceError.disabled, "space_access_lost":
            return String(localized: "Ya no tienes \(space) en este teléfono.")
        case Self.alreadyMember: return String(localized: "Esta persona ya está en \(space).")
        case "space_former_member":
            return String(localized: "Esta cuenta de Telegram ya estuvo en \(space) y no puede volver. Invita a otra cuenta suya o crea un espacio nuevo.")
        case "space_keys_unreadable":
            return String(localized: "Este teléfono está recuperando el acceso a \(space). Abre Bento en otro de tus dispositivos o espera un momento.")
        case "space_member_not_found": return String(localized: "Esta persona ya no está en \(space).")
        case "space_members_limit":
            return String(localized: "\(space) ya tiene el máximo de personas. Para admitir a alguien, antes tiene que salir otra.")
        case "space_owner_cannot_be_removed": return String(localized: "No se puede quitar a quien organiza \(space).")
        case "space_owner_cannot_leave":
            return String(localized: "Organizas \(space), así que no puedes salir. Puedes eliminarlo para todos.")
        case "space_owner_required": return String(localized: "Eso solo lo puede hacer quien organiza \(space).")
        case APIProblem.network, APIProblem.engine:
            return String(localized: "Bento no responde. Espera un momento e inténtalo de nuevo.")
        case Self.invalid: return String(localized: "Ese dato no sirve. Revísalo e inténtalo de nuevo.")
        case Self.requestChanged: return String(localized: "La solicitud cambió mientras la veías. Revísala otra vez.")
        case Self.vault: return String(localized: "Tu Bento todavía se está preparando. Inténtalo de nuevo en un momento.")
        case "space_confirm_mismatch": return String(localized: "El nombre no coincide. Escríbelo tal como aparece.")
        case "space_invite_expired": return String(localized: "Esta invitación caducó. Crea una nueva.")
        case "space_invite_revoked": return String(localized: "Esta invitación ya estaba cancelada. Crea una nueva.")
        case "space_invite_used": return String(localized: "Esta invitación ya se usó.")
        case "space_invites_limit":
            return String(localized: "Hay demasiadas invitaciones abiertas. Cancela alguna en Personas › Invitaciones y vuelve a intentarlo.")
        case "space_readmission_unconfirmed":
            return String(localized: "Antes de devolver el acceso, confirma que los emojis coinciden.")
        case Self.requestGone: return String(localized: "Esta solicitud ya no está pendiente.")
        case "channel_not_listed", "storage_unavailable", "telegram_network", "telegram_not_available",
             "telegram_unavailable":
            return String(localized: "No se pudo contactar con Telegram. Comprueba tu conexión e inténtalo de nuevo.")
        case "telegram_not_authorized", "telegram_not_configured":
            return String(localized: "Bento no está conectado a Telegram. Vuelve a conectarlo en Ajustes.")
        default: return String(localized: "No se pudo completar. Inténtalo de nuevo en un momento.")
        }
    }
}

/// Runs a `/spaces` operation keeping the details of its error. Cancellation goes through.
func trySpace<T: Sendable>(_ body: () async throws -> T) async -> Result<T, SpaceProblem> {
    do {
        return .success(try await body())
    } catch {
        return .failure(SpaceProblem(error))
    }
}

// MARK: - Safety emojis

/// The ten emojis two people compare, in two rows of five, read by VoiceOver as one group by name and in order. They
/// stay on one line per row at any text size: the order is part of what is compared.
struct SafetyEmojisView: View {
    let emojis: [String]

    var body: some View {
        let rows = stride(from: 0, to: emojis.count, by: 5).map { Array(emojis[$0..<min($0 + 5, emojis.count)]) }
        VStack(spacing: BentoSpacing.s2) {
            ForEach(rows.indices, id: \.self) { index in
                HStack(spacing: 0) {
                    ForEach(Array(rows[index].enumerated()), id: \.offset) { _, emoji in
                        Text(verbatim: emoji)
                            .font(.system(size: 30))
                            .dynamicTypeSize(.large)
                            .frame(maxWidth: .infinity)
                    }
                }
            }
        }
        .padding(.vertical, BentoSpacing.s3)
        .padding(.horizontal, BentoSpacing.s2)
        .background(BentoColor.subtle, in: BentoShape.card)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Text("Emojis de seguridad: \(emojis.map(safetyEmojiName).joined(separator: ", "))"))
    }
}

/// "Pulpo"; the emoji itself when a newer engine sends one this version does not know.
func safetyEmojiName(_ emoji: String) -> String {
    safetyEmojiNames[emoji.replacingOccurrences(of: "\u{FE0F}", with: "")] ?? emoji
}

/// The 64 emojis of `SAS_        "🐶": String(localized: "Perro"),
        "🐱": String(localized: "Gato"),
        "🦁": String(localized: "León"),
        "🐴": String(localized: "Caballo"),
        "🦄": String(localized: "Unicornio"),
        "🐷": String(localized: "Cerdo"),
        "🐘": String(localized: "Elefante"),
        "🐰": String(localized: "Conejo"),
        "🐼": String(localized: "Panda"),
        "🐓": String(localized: "Gallo"),
        "🐧": String(localized: "Pingüino"),
        "🐢": String(localized: "Tortuga"),
        "🐟": String(localized: "Pez"),
        "🐙": String(localized: "Pulpo"),
        "🦋": String(localized: "Mariposa"),
        "🌷": String(localized: "Tulipán"),
        "🌳": String(localized: "Árbol"),
        "🌵": String(localized: "Cactus"),
        "🍄": String(localized: "Seta"),
        "🌍": String(localized: "Planeta"),
        "🌙": String(localized: "Luna"),
        "🌈": String(localized: "Arcoíris"),
        "🔥": String(localized: "Fuego"),
        "🍌": String(localized: "Plátano"),
        "🍎": String(localized: "Manzana"),
        "🍓": String(localized: "Fresa"),
        "🌽": String(localized: "Maíz"),
        "🍕": String(localized: "Pizza"),
        "🎂": String(localized: "Tarta"),
        "🍩": String(localized: "Rosquilla"),
        "🐝": String(localized: "Abeja"),
        "🤖": String(localized: "Robot"),
        "🎩": String(localized: "Sombrero"),
        "👓": String(localized: "Gafas"),
        "🔧": String(localized: "Llave inglesa"),
        "🌻": String(localized: "Girasol"),
        "🐸": String(localized: "Rana"),
        "🌂": String(localized: "Paraguas"),
        "⌛": String(localized: "Reloj de arena"),
        "⏰": String(localized: "Despertador"),
        "🎁": String(localized: "Regalo"),
        "💡": String(localized: "Bombilla"),
        "📕": String(localized: "Libro"),
        "🍇": String(localized: "Uvas"),
        "📎": String(localized: "Clip"),
        "⭐": String(localized: "Estrella"),
        "🔒": String(localized: "Candado"),
        "🔑": String(localized: "Llave"),
        "🔨": String(localized: "Martillo"),
        "📞": String(localized: "Teléfono"),
        "⛵": String(localized: "Velero"),
        "🚂": String(localized: "Tren"),
        "🚲": String(localized: "Bicicleta"),
        "🚗": String(localized: "Coche"),
        "🚀": String(localized: "Cohete"),
        "🏆": String(localized: "Trofeo"),
        "⚽": String(localized: "Balón"),
        "🎸": String(localized: "Guitarra"),
        "🎺": String(localized: "Trompeta"),
        "🔔": String(localized: "Campana"),
        "⚓": String(localized: "Ancla"),
        "🎧": String(localized: "Auriculares"),
        "📁": String(localized: "Carpeta"),
        "📌": String(localized: "Chincheta"),` in the engine, with the name people say aloud.
private var safetyEmojiNames: [String: String] {
    [
        "🐶": String(localized: "Perro"),
        "🐱": String(localized: "Gato"),
        "🦁": String(localized: "León"),
        "🐴": String(localized: "Caballo"),
        "🦄": String(localized: "Unicornio"),
        "🐷": String(localized: "Cerdo"),
        "🐘": String(localized: "Elefante"),
        "🐰": String(localized: "Conejo"),
        "🐼": String(localized: "Panda"),
        "🐓": String(localized: "Gallo"),
        "🐧": String(localized: "Pingüino"),
        "🐢": String(localized: "Tortuga"),
        "🐟": String(localized: "Pez"),
        "🐙": String(localized: "Pulpo"),
        "🦋": String(localized: "Mariposa"),
        "🌷": String(localized: "Tulipán"),
        "🌳": String(localized: "Árbol"),
        "🌵": String(localized: "Cactus"),
        "🍄": String(localized: "Seta"),
        "🌍": String(localized: "Planeta"),
        "🌙": String(localized: "Luna"),
        "🌈": String(localized: "Arcoíris"),
        "🔥": String(localized: "Fuego"),
        "🍌": String(localized: "Plátano"),
        "🍎": String(localized: "Manzana"),
        "🍓": String(localized: "Fresa"),
        "🌽": String(localized: "Maíz"),
        "🍕": String(localized: "Pizza"),
        "🎂": String(localized: "Tarta"),
        "🍩": String(localized: "Rosquilla"),
        "🐝": String(localized: "Abeja"),
        "🤖": String(localized: "Robot"),
        "🎩": String(localized: "Sombrero"),
        "👓": String(localized: "Gafas"),
        "🔧": String(localized: "Llave inglesa"),
        "🌻": String(localized: "Girasol"),
        "🐸": String(localized: "Rana"),
        "🌂": String(localized: "Paraguas"),
        "⌛": String(localized: "Reloj de arena"),
        "⏰": String(localized: "Despertador"),
        "🎁": String(localized: "Regalo"),
        "💡": String(localized: "Bombilla"),
        "📕": String(localized: "Libro"),
        "🍇": String(localized: "Uvas"),
        "📎": String(localized: "Clip"),
        "⭐": String(localized: "Estrella"),
        "🔒": String(localized: "Candado"),
        "🔑": String(localized: "Llave"),
        "🔨": String(localized: "Martillo"),
        "📞": String(localized: "Teléfono"),
        "⛵": String(localized: "Velero"),
        "🚂": String(localized: "Tren"),
        "🚲": String(localized: "Bicicleta"),
        "🚗": String(localized: "Coche"),
        "🚀": String(localized: "Cohete"),
        "🏆": String(localized: "Trofeo"),
        "⚽": String(localized: "Balón"),
        "🎸": String(localized: "Guitarra"),
        "🎺": String(localized: "Trompeta"),
        "🔔": String(localized: "Campana"),
        "⚓": String(localized: "Ancla"),
        "🎧": String(localized: "Auriculares"),
        "📁": String(localized: "Carpeta"),
        "📌": String(localized: "Chincheta"),
    ]
}

// MARK: - Member photo

/// A member's Telegram photo, or their initials.
struct SpaceMemberAvatar: View {
    let spaceID: String
    let userID: Int
    let name: String
    var size: CGFloat = 40
    @Environment(\.collections) private var services
    @State private var image: UIImage?

    var body: some View {
        BentoAvatar(name: name, image: image.map { Image(uiImage: $0) }, size: size)
            .accessibilityHidden(true)
            .task(id: "\(spaceID):\(userID)") {
                guard image == nil, let services else { return }
                if let data = try? await services.binary.spaceMemberAvatar(spaceID: spaceID, userID: String(userID)) {
                    image = UIImage(data: data)
                }
            }
    }
}

#Preview("Space tiles") {
    HStack(spacing: 12) {
        SpaceTile(nil)
        SpaceTile(SpaceRef(id: "a", name: "Familia", color: "indigo"))
        SpaceTile(SpaceRef(id: "b", name: "Viaje", color: "shu"))
        SpaceTile(SpaceRef(id: "c", name: "Amigos", color: "green"), size: 28)
        SpaceTile(SpaceRef(id: "d", name: "Club", color: "amber"))
    }
    .padding()
    .background(BentoColor.surface)
}

#Preview("Safety emojis") {
    SafetyEmojisView(emojis: ["🐶", "🐱", "🦁", "🐴", "🦄", "🐷", "🐘", "🐰", "🐼", "🐓"]).padding()
}
