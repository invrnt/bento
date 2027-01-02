import Foundation

/// A country of the phone picker: ISO 3166 code, calling code, localized name and flag.
struct Country: Hashable, Identifiable, Sendable {
    let iso: String
    let dialCode: String

    var id: String { iso }

    func name(locale: Locale = .current) -> String {
        locale.localizedString(forRegionCode: iso) ?? iso
    }

    /// Regional-indicator flag emoji (decorative).
    var flag: String {
        iso.uppercased().unicodeScalars.compactMap { scalar in
            Unicode.Scalar(0x1F1E6 + scalar.value - 65).map(String.init)
        }.joined()
    }
}

/// Phone entry for Telegram sign-in (product/android.md §4.1 step 2, Android `PhoneNumbers`): a country picker
/// preselected from the region, the national number formatted while typing, and E.164 for
/// `POST /account/login/phone`. Formatting is deliberately simple (groups of 3); Telegram validates the number.
enum PhoneNumbers {
    static let maxE164 = 15
    static let minNational = 6

    private static let codes: [String: String] = Dictionary(
        uniqueKeysWithValues: dialCodes.split(separator: " ").map { entry in
            let parts = entry.split(separator: ":")
            return (String(parts[0]), String(parts[1]))
        }
    )

    static var countries: [Country] { codes.map { Country(iso: $0.key, dialCode: $0.value) } }

    static func country(_ iso: String?) -> Country? {
        guard let key = iso?.uppercased(), let code = codes[key] else { return nil }
        return Country(iso: key, dialCode: code)
    }

    /// The phone's region, then Colombia when nothing is known (the product's first market). iOS gives apps no SIM
    /// country, so the region setting stands in for it.
    static func preselect(locale: Locale = .current) -> Country {
        country(locale.region?.identifier) ?? Country(iso: "CO", dialCode: "57")
    }

    static func sorted(locale: Locale = .current) -> [Country] {
        countries.sorted {
            $0.name(locale: locale).localizedStandardCompare($1.name(locale: locale)) == .orderedAscending
        }
    }

    static func search(_ query: String, locale: Locale = .current) -> [Country] {
        var q = query.trimmingCharacters(in: .whitespaces).lowercased()
        if q.hasPrefix("+") { q.removeFirst() }
        let all = sorted(locale: locale)
        guard !q.isEmpty else { return all }
        return all.filter { country in
            country.name(locale: locale).folding(options: [.caseInsensitive, .diacriticInsensitive], locale: locale)
                .contains(q.folding(options: [.caseInsensitive, .diacriticInsensitive], locale: locale))
                || country.dialCode.hasPrefix(q) || country.iso.lowercased() == q
        }
    }

    /// Only digits, without a trunk `0` some people type out of habit, at most 15 minus the country code.
    static func nationalDigits(_ input: String, country: Country) -> String {
        var digits = input.filter(\.isASCII).filter(\.isNumber)
        if input.trimmingCharacters(in: .whitespaces).hasPrefix("+"), digits.hasPrefix(country.dialCode) {
            digits.removeFirst(country.dialCode.count)
        }
        while digits.hasPrefix("0") { digits.removeFirst() }
        return String(digits.prefix(maxE164 - country.dialCode.count))
    }

    /// "300 123 4567": groups of 3 then the remainder, readable while typing.
    static func formatNational(_ digits: String) -> String {
        let chars = Array(digits)
        switch chars.count {
        case 0...3: return digits
        case 4...6: return String(chars[0..<3]) + " " + String(chars[3...])
        default: return String(chars[0..<3]) + " " + String(chars[3..<6]) + " " + String(chars[6...])
        }
    }

    static func e164(_ country: Country, national: String) -> String {
        "+\(country.dialCode)\(national.filter(\.isNumber))"
    }

    static func isPlausible(_ country: Country, national: String) -> Bool {
        (minNational...(maxE164 - country.dialCode.count)).contains(national.filter(\.isNumber).count)
    }

    // ISO 3166-1 alpha-2 : ITU calling code (NANP members share +1; Kazakhstan shares +7 with Russia).
    private static let dialCodes =
    "AF:93 AL:355 DZ:213 AD:376 AO:244 AG:1 AR:54 AM:374 AW:297 AU:61 AT:43 AZ:994 BS:1 BH:973 BD:880 BB:1 " +
    "BY:375 BE:32 BZ:501 BJ:229 BT:975 BO:591 BA:387 BW:267 BR:55 BN:673 BG:359 BF:226 BI:257 KH:855 CM:237 " +
    "CA:1 CV:238 CF:236 TD:235 CL:56 CN:86 CO:57 KM:269 CG:242 CD:243 CR:506 CI:225 HR:385 CU:53 CW:599 CY:357 " +
    "CZ:420 DK:45 DJ:253 DM:1 DO:1 EC:593 EG:20 SV:503 GQ:240 ER:291 EE:372 SZ:268 ET:251 FJ:679 FI:358 FR:33 " +
    "GF:594 PF:689 GA:241 GM:220 GE:995 DE:49 GH:233 GR:30 GL:299 GD:1 GP:590 GU:1 GT:502 GN:224 GW:245 GY:592 " +
    "HT:509 HN:504 HK:852 HU:36 IS:354 IN:91 ID:62 IR:98 IQ:964 IE:353 IL:972 IT:39 JM:1 JP:81 JO:962 KZ:7 " +
    "KE:254 KI:686 XK:383 KW:965 KG:996 LA:856 LV:371 LB:961 LS:266 LR:231 LY:218 LI:423 LT:370 LU:352 MO:853 " +
    "MG:261 MW:265 MY:60 MV:960 ML:223 MT:356 MH:692 MQ:596 MR:222 MU:230 YT:262 MX:52 FM:691 MD:373 MC:377 " +
    "MN:976 ME:382 MA:212 MZ:258 MM:95 NA:264 NR:674 NP:977 NL:31 NC:687 NZ:64 NI:505 NE:227 NG:234 KP:850 " +
    "MK:389 NO:47 OM:968 PK:92 PW:680 PS:970 PA:507 PG:675 PY:595 PE:51 PH:63 PL:48 PT:351 PR:1 QA:974 RE:262 " +
    "RO:40 RU:7 RW:250 KN:1 LC:1 VC:1 WS:685 SM:378 ST:239 SA:966 SN:221 RS:381 SC:248 SL:232 SG:65 SX:1 SK:421 " +
    "SI:386 SB:677 SO:252 ZA:27 KR:82 SS:211 ES:34 LK:94 SD:249 SR:597 SE:46 CH:41 SY:963 TW:886 TJ:992 TZ:255 " +
    "TH:66 TL:670 TG:228 TO:676 TT:1 TN:216 TR:90 TM:993 UG:256 UA:380 AE:971 GB:44 US:1 UY:598 UZ:998 VU:678 " +
    "VA:39 VE:58 VN:84 YE:967 ZM:260 ZW:263"
}
