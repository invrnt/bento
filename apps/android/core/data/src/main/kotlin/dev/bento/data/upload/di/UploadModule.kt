package dev.bento.data.upload.di

import android.content.Context
import dagger.Module
import dagger.Provides
import dagger.hilt.InstallIn
import dagger.hilt.android.qualifiers.ApplicationContext
import dagger.hilt.components.SingletonComponent
import dev.bento.api.generated.BentoEndpoints
import dev.bento.background.TransferScheduler
import dev.bento.data.CurrentSpace
import dev.bento.data.Invalidations
import dev.bento.data.upload.ContentHandles
import dev.bento.data.upload.ImportFailureLog
import dev.bento.data.upload.PickedContent
import dev.bento.data.upload.TransferControl
import dev.bento.data.upload.UploadCoordinator
import dev.bento.data.upload.UploadFailures
import dev.bento.engine.bridge.ContentDescription
import dev.bento.engine.bridge.ContentImportRegistry
import dev.bento.engine.di.ApplicationScope
import java.io.File
import javax.inject.Singleton
import kotlinx.coroutines.CoroutineScope
import kotlinx.serialization.json.Json

/** The shared upload pipeline (Fotos, Archivos, share sheet); failures go to the persisted [ImportFailureLog]. */
@Module
@InstallIn(SingletonComponent::class)
object UploadModule {
    private val json = Json { ignoreUnknownKeys = true }

    @Provides
    @Singleton
    fun handles(registry: ContentImportRegistry): ContentHandles = object : ContentHandles {
        override fun register(uri: String): ContentHandles.Registered = registered(registry.register(uri))

        // The share sheet already described its items: on the tap path only the descriptor is opened.
        override fun register(item: PickedContent): ContentHandles.Registered {
            val name = item.displayName
            val mime = item.mimeType
            val size = item.sizeBytes
            if (name == null || mime == null || size == null) return register(item.uri)
            return registered(registry.register(item.uri, ContentDescription(name, mime, size)))
        }

        private fun registered(handle: Long): ContentHandles.Registered {
            val description = json.decodeFromString(ContentDescription.serializer(), registry.describe(handle))
            return ContentHandles.Registered(
                handle,
                description.displayName,
                description.mimeType,
                description.sizeBytes
            )
        }
    }

    @Provides
    @Singleton
    fun transfers(@ApplicationContext context: Context): TransferControl = object : TransferControl {
        override fun start(estimatedBytes: Long) {
            runCatching { TransferScheduler.start(context, estimatedBytes.coerceAtLeast(0)) }
        }

        override fun stop() = TransferScheduler.stop(context)
    }

    @Provides
    @Singleton
    fun failures(
        @ApplicationContext context: Context
    ): ImportFailureLog = ImportFailureLog(File(context.filesDir, "bento/imports"))

    @Provides
    @Singleton
    fun uploadFailures(log: ImportFailureLog): UploadFailures = log

    @Provides
    @Singleton
    fun uploads(
        api: BentoEndpoints,
        handles: ContentHandles,
        transfers: TransferControl,
        failures: UploadFailures,
        invalidations: Invalidations,
        @ApplicationScope scope: CoroutineScope,
        spaces: CurrentSpace
    ): UploadCoordinator =
        UploadCoordinator(api, handles, transfers, failures, invalidations, scope, spaces = spaces)
}
