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
            val box = readTopLevelBox(raf, offset, length, header) ?: break
            boxes += box
            offset += box.size
        }
        boxes
    }

    /** The box whose header starts at [offset], or null when the header is malformed or the box overruns the file. */
    private fun readTopLevelBox(raf: RandomAccessFile, offset: Long, length: Long, header: ByteArray): Mp4Box? {
        raf.seek(offset)
        raf.readFully(header, 0, HEADER)
        val declared = ByteBuffer.wrap(header).order(ByteOrder.BIG_ENDIAN).getInt(0).toLong() and U32_MAX
        val type = String(header, 4, 4, Charsets.ISO_8859_1)
        val size = when (declared) {
            1L -> readLargeSize(raf, offset, length, header)
            0L -> length - offset
            else -> declared.takeIf { it >= HEADER }
        }
        return size?.takeIf { offset + it <= length }?.let { Mp4Box(type, offset, it) }
    }

    /** The 64-bit size that follows a size-1 header, or null when it is missing or too small. */
    private fun readLargeSize(raf: RandomAccessFile, offset: Long, length: Long, header: ByteArray): Long? {
        if (offset + LARGE_HEADER > length) return null
        raf.readFully(header, HEADER, HEADER)
        return ByteBuffer.wrap(header).order(ByteOrder.BIG_ENDIAN).getLong(HEADER).takeIf { it >= LARGE_HEADER }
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
        val layout = relocatableLayout(boxes, input.length()) ?: return false
        val moov = readBytes(input, layout.moov)
        // Everything between the first mdat and the moov moves forward by the moov's size.
        if (!shiftChunkOffsets(moov, layout.mdat.offset, layout.moov.offset, layout.moov.size)) return false
        writeRelocated(input, output, boxes.filter { it !== layout.moov }, layout.mdat, moov)
        return true
    }

    /** The single `moov` and the first `mdat` before it. */
    private class MoovLayout(val moov: Mp4Box, val mdat: Mp4Box)

    /** The layout [relocateMoov] can handle, or null when `moov` is already first or the layout is not simple. */
    private fun relocatableLayout(boxes: List<Mp4Box>, fileLength: Long): MoovLayout? {
        val moovIndex = boxes.indexOfFirst { it.type == "moov" }
        val mdatIndex = boxes.indexOfFirst { it.type == "mdat" }
        val simple = boxes.sumOf { it.size } == fileLength && boxes.count { it.type == "moov" } == 1
        if (!simple) return null
        if (moovIndex < 0 || mdatIndex < 0 || moovIndex < mdatIndex) return null
        val moov = boxes[moovIndex]
        return MoovLayout(moov, boxes[mdatIndex]).takeIf { moov.size <= Int.MAX_VALUE }
    }

    private fun readBytes(file: File, box: Mp4Box): ByteArray {
        val bytes = ByteArray(box.size.toInt())
        RandomAccessFile(file, "r").use { raf ->
            raf.seek(box.offset)
            raf.readFully(bytes)
        }
        return bytes
    }

    /** Writes [order] from [input] to [output], with [moov] inserted right before [mdat]. */
    private fun writeRelocated(input: File, output: File, order: List<Mp4Box>, mdat: Mp4Box, moov: ByteArray) {
        output.delete()
        FileChannel.open(input.toPath()).use { source ->
            FileOutputStream(output).channel.use { sink ->
                copyBoxes(source, sink, order, mdat, moov)
                sink.force(false)
            }
        }
    }

    private fun copyBoxes(source: FileChannel, sink: FileChannel, order: List<Mp4Box>, mdat: Mp4Box, moov: ByteArray) {
        for (box in order) {
            if (box === mdat) sink.write(ByteBuffer.wrap(moov))
            copyBox(source, sink, box)
        }
    }

    private fun copyBox(source: FileChannel, sink: FileChannel, box: Mp4Box) {
        var copied = 0L
        while (copied < box.size) {
            val n = source.transferTo(box.offset + copied, box.size - copied, sink)
            if (n <= 0) throw IOException("short copy")
            copied += n
        }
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
            val box = innerBox(buf, offset, end) ?: return false
            if (!visit(buf, box, from, until, delta)) return false
            offset = box.end
        }
        return true
    }

    /** A box inside `moov`: [type] (fourcc), where its body starts and where it ends (exclusive). */
    private class InnerBox(val type: String, val bodyStart: Int, val end: Int)

    /** The box whose header starts at [offset], or null when it is malformed or overruns [end]. */
    private fun innerBox(buf: ByteBuffer, offset: Int, end: Int): InnerBox? {
        val declared = buf.getInt(offset).toLong() and U32_MAX
        val large = declared == 1L
        if (large && offset + LARGE_HEADER > end) return null
        val header = if (large) LARGE_HEADER else HEADER
        val size = when (declared) {
            1L -> buf.getLong(offset + HEADER)
            0L -> (end - offset).toLong()
            else -> declared
        }
        if (size < header || offset + size > end) return null
        return InnerBox(fourcc(buf, offset + 4), offset + header, (offset + size).toInt())
    }

    /** Recurses into containers and patches `stco`/`co64`; other boxes are left as they are. */
    private fun visit(buf: ByteBuffer, box: InnerBox, from: Long, until: Long, delta: Long): Boolean =
        when (box.type) {
            in CONTAINERS -> walk(buf, box.bodyStart, box.end, from, until, delta)
            "stco" -> patch(buf, box.bodyStart, box.end, wide = false, from, until, delta)
            "co64" -> patch(buf, box.bodyStart, box.end, wide = true, from, until, delta)
            else -> true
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
