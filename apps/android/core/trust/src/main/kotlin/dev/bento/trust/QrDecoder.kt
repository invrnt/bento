package dev.bento.trust

import com.google.zxing.BinaryBitmap
import com.google.zxing.PlanarYUVLuminanceSource
import com.google.zxing.ReaderException
import com.google.zxing.common.HybridBinarizer
import com.google.zxing.qrcode.QRCodeReader
import java.nio.ByteBuffer

/** Reads a QR code from a camera frame's luminance plane with ZXing: bundled, on-device, no Play services. */
class QrDecoder {
    private val reader = QRCodeReader()

    /** The text of the QR code in the frame, or null. [luminance] holds rows of [rowStride] bytes (padded). */
    fun decode(luminance: ByteBuffer, rowStride: Int, width: Int, height: Int): String? {
        // The last row may come without its padding.
        val bytes = ByteArray(rowStride * height)
        luminance.rewind()
        luminance.get(bytes, 0, minOf(bytes.size, luminance.remaining()))
        val source = PlanarYUVLuminanceSource(bytes, rowStride, height, 0, 0, width, height, false)
        return try {
            reader.decode(BinaryBitmap(HybridBinarizer(source))).text
        } catch (_: ReaderException) {
            null
        } catch (_: IllegalArgumentException) {
            // ZXing lets a few of these escape on noisy frames; the next frame gets its own try.
            null
        } catch (_: IndexOutOfBoundsException) {
            null
        }
    }
}
