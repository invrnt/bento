package dev.bento.feature.pairing

import dev.bento.designsystem.component.CrockfordCode

/** Pairing codes `NNNN-SSSS-SSSS` and their links (architecture/telegram-first.md § Code format). */
object PairingCodes {
    const val LENGTH: Int = CrockfordCode.PAIRING_LENGTH
    private val formatted = Regex("^[0-9A-Za-z]{4}-[0-9A-Za-z]{4}-[0-9A-Za-z]{4}$")
    private val joinLink = Regex("^(?:bento://join|https://[^/]+/join)", RegexOption.IGNORE_CASE)
    private val addLink = Regex("^bento://add(?:[/?#]|$)", RegexOption.IGNORE_CASE)

    /**
     * Where a code came from. [Join] links are shown by a host (`/pairing/host`) and opened by a new device;
     * [Add] links (`bento://add?…`) are shown by a new device (`/pairing/show-code`) and only scanned by a host
     * inside Ajustes › Dispositivos (telegram-first.md § Reverse relay flow). [Bare] is a typed `XXXX-XXXX-XXXX`.
     */
    enum class Kind { Join, Add, Bare }

    data class Scanned(val code: String, val kind: Kind)

    /** Any pairing code (link of either kind or `XXXX-XXXX-XXXX`), normalized, with its [Kind]; else null. */
    fun parse(raw: String): Scanned? {
        val value = raw.trim()
        val kind = when {
            joinLink.containsMatchIn(value) -> Kind.Join
            addLink.containsMatchIn(value) -> Kind.Add
            formatted.matches(value) -> Kind.Bare
            else -> return null
        }
        val code = CrockfordCode.normalize(CrockfordCode.extract(value))
        return Scanned(code, kind).takeIf { code.length == LENGTH }
    }

    /** Guest side (join screen): a join link or a bare code. A `bento://add` link is not a join code. */
    fun fromScanOrPaste(raw: String): String? = parse(raw)?.takeIf { it.kind != Kind.Add }?.code

    /**
     * Host side ("Escanear código del otro equipo"): an add link or a bare code. A join link is another host's code.
     */
    fun forAddDevice(raw: String): String? = parse(raw)?.takeIf { it.kind != Kind.Join }?.code

    /** True when [raw] is a valid join link: scanned on the host side it means the wrong screen was scanned. */
    fun isJoinLink(raw: String): Boolean = parse(raw)?.kind == Kind.Join

    fun format(code: String): String = CrockfordCode.format(CrockfordCode.normalize(code))
}
