package dev.bento.feature.recovery

import dev.bento.designsystem.component.CrockfordCode

/** Recovery codes: 36 Crockford Base32 characters shown as 9 groups of 4 (architecture/telegram-first.md). */
object RecoveryCodes {
    const val LENGTH: Int = CrockfordCode.RECOVERY_LENGTH
    const val GROUP: Int = CrockfordCode.GROUP_SIZE
    const val SCHEME: String = "bento-recovery:"

    fun groups(code: String): List<String> = CrockfordCode.normalize(code).chunked(GROUP)

    fun format(code: String): String = groups(code).joinToString("-")

    /** Whether [typed] is the whole of [code], ignoring case, separators and the I/L/O aliases. */
    fun matches(code: String, typed: String): Boolean {
        val expected = CrockfordCode.normalize(code)
        return expected.isNotEmpty() && CrockfordCode.normalize(typed) == expected
    }

    /** 1-based number of the first group of [typed] that differs from [code], or null when every group matches. */
    fun firstMismatchedGroup(code: String, typed: String): Int? {
        val expected = groups(code)
        val actual = groups(typed)
        val index = expected.indices.firstOrNull { actual.getOrNull(it) != expected[it] } ?: return null
        return index + 1
    }

    /** The kit's QR payload `bento-recovery:<code>`; anything else (a pairing link, a URL) is not a recovery code. */
    fun fromScan(raw: String): String? {
        val value = raw.trim()
        if (!value.startsWith(SCHEME, ignoreCase = true)) return null
        val code = CrockfordCode.normalize(value.substring(SCHEME.length))
        return code.takeIf { it.length == LENGTH }
    }

    /** Typos caught by the checksum vs. a valid code of another vault (web `recoveryErrorKey`). */
    fun isChecksumProblem(
        code: String
    ): Boolean = Regex("checksum|format|malformed|validation_failed").containsMatchIn(code)
}
