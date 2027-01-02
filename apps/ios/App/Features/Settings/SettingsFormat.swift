import Foundation

/// Formatting shared by Ajustes, Dispositivos and Actividad (sizes, engine timestamps, "hace 3 min").
enum SettingsFormat {
    /// "1,2 GB" in the person's locale.
    static func bytes(_ count: Int) -> String {
        ByteCountFormatter.string(fromByteCount: Int64(max(count, 0)), countStyle: .file)
    }

    /// "13 GB de 28 GB".
    static func progress(_ done: Int, of total: Int) -> String {
        String(localized: "\(bytes(done)) de \(bytes(total))")
    }

    /// Parses the engine's RFC 3339 timestamps ("2026-12-30T10:00:00.123456+00:00", "…Z"). Fractional seconds are
    /// dropped first: some systems reject more than three digits.
    static func date(_ text: String?) -> Date? {
        guard var value = text?.trimmingCharacters(in: .whitespaces), !value.isEmpty else { return nil }
        if let dot = value.firstIndex(of: ".") {
            let rest = value[value.index(after: dot)...]
            let end = rest.firstIndex(where: { !$0.isNumber }) ?? value.endIndex
            value.removeSubrange(dot..<end)
        }
        let hasZone = value.hasSuffix("Z") || value.range(of: #"[+-]\d{2}:?\d{2}$"#, options: .regularExpression) != nil
        if !hasZone { value += "Z" }
        let formatter = ISO8601DateFormatter()
        formatter.formatOptions = [.withInternetDateTime]
        return formatter.date(from: value)
    }

    /// "hace un instante" within a minute, else "hace 3 min" / "dentro de 5 min" (the system relative format).
    static func relative(_ date: Date, now: Date = .now) -> String {
        if abs(now.timeIntervalSince(date)) < 60 { return String(localized: "hace un instante") }
        let formatter = RelativeDateTimeFormatter()
        formatter.unitsStyle = .short
        return formatter.localizedString(for: date, relativeTo: now)
    }

    /// "30 de diciembre de 2026".
    static func longDate(_ date: Date) -> String {
        date.formatted(date: .long, time: .omitted)
    }
}
