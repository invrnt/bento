package dev.bento.feature.files

import android.content.ClipData
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.provider.MediaStore
import androidx.core.content.FileProvider
import com.google.mlkit.vision.documentscanner.GmsDocumentScannerOptions
import com.google.mlkit.vision.documentscanner.GmsDocumentScanning
import dev.bento.api.generated.DriveItemResponse
import java.io.File

internal fun scanner() = GmsDocumentScanning.getClient(
    GmsDocumentScannerOptions.Builder()
        .setGalleryImportAllowed(true)
        .setResultFormats(GmsDocumentScannerOptions.RESULT_FORMAT_PDF)
        .setScannerMode(GmsDocumentScannerOptions.SCANNER_MODE_FULL)
        .build()
)

/** FileProvider URI (authority `<applicationId>.files`, `cacheDir/share/` only) with a per-URI read grant. */
fun providerUri(
    context: Context,
    file: File
): Uri = FileProvider.getUriForFile(context, "${context.packageName}.files", file)

/** Revokes every app's read grant on [file]'s content URI (before the copy is deleted, SEC-04). */
fun revokeSharedFile(context: Context, file: File) {
    context.revokeUriPermission(providerUri(context, file), Intent.FLAG_GRANT_READ_URI_PERMISSION)
}

fun viewIntent(context: Context, file: File, mimeType: String): Intent {
    val uri = providerUri(context, file)
    val view = Intent(Intent.ACTION_VIEW).setDataAndType(uri, mimeType).addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
    return Intent.createChooser(view, null).addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
}

fun shareIntent(context: Context, files: List<Pair<File, String>>): Intent {
    val uris = files.map { providerUri(context, it.first) }
    val send = if (uris.size == 1) {
        Intent(Intent.ACTION_SEND).setType(files.first().second).putExtra(Intent.EXTRA_STREAM, uris.first())
    } else {
        Intent(Intent.ACTION_SEND_MULTIPLE).setType(commonMime(files.map { it.second }))
            .putParcelableArrayListExtra(Intent.EXTRA_STREAM, ArrayList(uris))
    }
    send.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
    send.clipData = ClipData.newRawUri(null, uris.first()).apply { uris.drop(1).forEach { addItem(ClipData.Item(it)) } }
    return Intent.createChooser(send, null)
}

fun commonMime(types: List<String>): String {
    val distinct = types.distinct()
    if (distinct.size == 1) return distinct.first()
    val families = distinct.map { it.substringBefore('/') }.distinct()
    return if (families.size == 1) "${families.first()}/*" else "*/*"
}

internal fun startExternal(context: Context, intent: Intent): Boolean = try {
    context.startActivity(intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
    true
} catch (error: android.content.ActivityNotFoundException) {
    false
}

/** `Downloads/Bento/<name>` through MediaStore (no storage permission on Android 10+). */
internal fun downloadsTarget(context: Context, item: DriveItemResponse): Uri? {
    val values = ContentValues().apply {
        put(MediaStore.MediaColumns.DISPLAY_NAME, DisplayNames.file(item.name))
        put(MediaStore.MediaColumns.MIME_TYPE, item.asset?.mimeType ?: "application/octet-stream")
        put(MediaStore.MediaColumns.RELATIVE_PATH, "Download/Bento")
    }
    return runCatching { context.contentResolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values) }.getOrNull()
}
