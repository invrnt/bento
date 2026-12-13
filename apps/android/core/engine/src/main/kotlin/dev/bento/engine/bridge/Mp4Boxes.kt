package dev.bento.engine.bridge

import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.io.RandomAccessFile
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.nio.channels.FileChannel

/** One top-level MP4 box: [type] (fourcc), file [offset], total [size] in bytes (header included). */
data class Mp4Box(val type: String, val offset: Long, val size: Long)

/**
 * Top-level MP4 box walking and the fast-start fallback for playback copies (JVM tested). Media3's in-app muxer
 * reserves about 400 KB at the head of the file for `moov`; a long video's `moov` outgrows it and lands after
 * `mdat`, and [relocateMoov] then moves it to the front, shifting every `stco`/`co64` chunk offset.
 */
object Mp4Boxes {
    private const val HEADER = 8
    private const val LARGE_HEADER = 16
    private const val U32_MAX = 0xFFFF_FFFFL
    private val CONTAINERS = setOf("moov", "trak", "mdia", "minf", "stbl", "edts", "udta", "mvex")

    /** The top-level boxes of [file] in order; stops at the first malformed header. */
    fun topLevel(file: File): List<Mp4Box> = RandomAccessFile(file, "r").use { raf ->
        val boxes = mutableListOf<Mp4Box>()
        val length = raf.length()
        var offset = 0L
        val header = ByteArray(LARGE_HEADER)
        while (offset + HEADER <= length) {
            raf.seek(offset)
            raf.readFully(header, 0, HEADER)
            val buf = ByteBuffer.wrap(header).order(ByteOrder.BIG_ENDIAN)
            var size = buf.getInt(0).toLong() and U32_MAX
            val type = String(header, 4, 4, Charsets.ISO_8859_1)
            when (size) {
                1L -> {
                    if (offset + LARGE_HEADER > length) break
                    raf.readFully(header, HEADER, HEADER)
                    size = buf.getLong(HEADER)
                    if (size < LARGE_HEADER) break
                }

                0L -> size = length - offset

                else -> if (size < HEADER) break
            }
            if (offset + size > length) break
            boxes += Mp4Box(type, offset, size)
            offset += size
        }
        boxes
    }

    /** True when the first `moov` comes before the first `mdat` (a streamable, "fast start" file). */
    fun moovBeforeMdat(boxes: List<Mp4Box>): Boolean {
        val moov = boxes.indexOfFirst { it.type == "moov" }
        val mdat = boxes.indexOfFirst { it.type == "mdat" }
        return moov >= 0 && (mdat < 0 || moov < mdat)
    }

    fun moovBeforeMdat(file: File): Boolean = moovBeforeMdat(topLevel(file))

    /**
     * Writes [output] as [input] with `moov` moved right before the first `mdat`. Returns false (and writes nothing)
     * when `moov` is already first, the layout is not the simple one a muxer writes, or a shifted chunk offset would
     * not fit a 32-bit `stco` entry.
     */
    fun relocateMoov(input: File, output: File): Boolean {
        val boxes = topLevel(input)
        if (boxes.sumOf { it.size } != input.length()) return false
        val moovIndex = boxes.indexOfFirst { it.type == "moov" }
        val mdatIndex = boxes.indexOfFirst { it.type == "mdat" }
        if (moovIndex < 0 || mdatIndex < 0 || moovIndex < mdatIndex) return false
        if (boxes.count { it.type == "moov" } != 1) return false
        val moovBox = boxes[moovIndex]
        if (moovBox.size > Int.MAX_VALUE) return false
        val mdatStart = boxes[mdatIndex].offset
        val moov = ByteArray(moovBox.size.toInt())
        RandomAccessFile(input, "r").use { raf ->
            raf.seek(moovBox.offset)
            raf.readFully(moov)
        }
        // Everything between the first mdat and the moov moves forward by the moov's size.
        if (!shiftChunkOffsets(moov, mdatStart, moovBox.offset, moovBox.size)) return false
        val order = boxes.filterIndexed { index, _ -> index != moovIndex }
        output.delete()
        FileChannel.open(input.toPath()).use { source ->
            FileOutputStream(output).channel.use { sink ->
                for (box in order) {
                    if (box === boxes[mdatIndex]) sink.write(ByteBuffer.wrap(moov))
                    var copied = 0L
                    while (copied < box.size) {
                        val n = source.transferTo(box.offset + copied, box.size - copied, sink)
                        if (n <= 0) throw IOException("short copy")
                        copied += n
                    }
                }
                sink.force(false)
            }
        }
        return true
    }

    /**
     * Adds [delta] to every `stco`/`co64` entry of [moov] that points into `[from, until)`, in place. False when the
     * box tree is malformed or a 32-bit entry would overflow.
     */
    fun shiftChunkOffsets(moov: ByteArray, from: Long, until: Long, delta: Long): Boolean {
        val buf = ByteBuffer.wrap(moov).order(ByteOrder.BIG_ENDIAN)
        return walk(buf, 0, moov.size, from, until, delta)
    }

    private fun walk(buf: ByteBuffer, start: Int, end: Int, from: Long, until: Long, delta: Long): Boolean {
        var offset = start
        while (offset + HEADER <= end) {
            var size = buf.getInt(offset).toLong() and U32_MAX
            val type = fourcc(buf, offset + 4)
            var header = HEADER
            when (size) {
                1L -> {
                    if (offset + LARGE_HEADER > end) return false
                    size = buf.getLong(offset + HEADER)
                    header = LARGE_HEADER
                }

                0L -> size = (end - offset).toLong()
            }
            if (size < header || offset + size > end) return false
            val bodyStart = offset + header
            val boxEnd = (offset + size).toInt()
            when (type) {
                in CONTAINERS -> if (!walk(buf, bodyStart, boxEnd, from, until, delta)) return false
                "stco" -> if (!patch(buf, bodyStart, boxEnd, wide = false, from, until, delta)) return false
                "co64" -> if (!patch(buf, bodyStart, boxEnd, wide = true, from, until, delta)) return false
            }
            offset = boxEnd
        }
        return true
    }

    private fun fourcc(buf: ByteBuffer, at: Int): String =
        String(ByteArray(4) { i -> buf.get(at + i) }, Charsets.ISO_8859_1)

    private fun patch(
        buf: ByteBuffer,
        bodyStart: Int,
        boxEnd: Int,
        wide: Boolean,
        from: Long,
        until: Long,
        delta: Long
    ): Boolean {
        // FullBox: version + flags (4), entry_count (4), then the entries.
        if (bodyStart + 8 > boxEnd) return false
        val count = buf.getInt(bodyStart + 4).toLong() and U32_MAX
        val width = if (wide) 8 else 4
        val first = bodyStart + 8
        if (first + count * width > boxEnd) return false
        for (i in 0 until count.toInt()) {
            val at = first + i * width
            val value = if (wide) buf.getLong(at) else buf.getInt(at).toLong() and U32_MAX
            if (value < from || value >= until) continue
            val shifted = value + delta
            if (wide) {
                buf.putLong(at, shifted)
            } else {
                if (shifted > U32_MAX) return false
                buf.putInt(at, shifted.toInt())
            }
        }
        return true
    }
}
