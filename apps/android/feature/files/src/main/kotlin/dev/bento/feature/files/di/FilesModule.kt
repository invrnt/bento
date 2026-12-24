package dev.bento.feature.files.di

import android.content.Context
import dagger.Module
import dagger.Provides
import dagger.hilt.InstallIn
import dagger.hilt.android.qualifiers.ApplicationContext
import dagger.hilt.components.SingletonComponent
import dev.bento.api.BentoHttp
import dev.bento.api.di.LoopbackClient
import dev.bento.api.generated.BentoEndpoints
import dev.bento.data.CurrentSpace
import dev.bento.data.DriveRepository
import dev.bento.data.Invalidations
import dev.bento.data.OfflinePins
import dev.bento.data.UiCache
import dev.bento.engine.BentoEngine
import dev.bento.engine.bridge.AndroidDeviceConditions
import dev.bento.feature.files.AndroidPdfSource
import dev.bento.feature.files.AudioControls
import dev.bento.feature.files.AudioPlayer
import dev.bento.feature.files.Connectivity
import dev.bento.feature.files.ContentFiles
import dev.bento.feature.files.DocumentTreeReader
import dev.bento.feature.files.FilesOfflinePins
import dev.bento.feature.files.FilesPreferences
import dev.bento.feature.files.FilesRepository
import dev.bento.feature.files.PdfOpener
import dev.bento.feature.files.SharedFilesPreferences
import dev.bento.feature.files.TreeReader
import dev.bento.feature.files.revokeSharedFile
import java.io.File
import javax.inject.Singleton
import okhttp3.OkHttpClient

@Module
@InstallIn(SingletonComponent::class)
object FilesModule {
    @Provides
    @Singleton
    fun preferences(@ApplicationContext context: Context): FilesPreferences = SharedFilesPreferences.create(context)

    @Provides
    @Singleton
    fun repository(
        api: BentoEndpoints,
        http: BentoHttp,
        drive: DriveRepository,
        invalidations: Invalidations,
        uiCache: UiCache,
        spaces: CurrentSpace
    ): FilesRepository =
        FilesRepository(api, http, drive, invalidations, uiCache, spaces)

    @Provides
    @Singleton
    fun connectivity(conditions: AndroidDeviceConditions): Connectivity = Connectivity { conditions.current().online }

    @Provides
    @Singleton
    fun contentFiles(@ApplicationContext context: Context, http: BentoHttp): ContentFiles =
        ContentFiles(http, File(context.cacheDir, "share"), onExpired = { file -> revokeSharedFile(context, file) })
            .also { it.prune(everything = true) }

    /** Ajustes › Espacio lists and releases offline pins through this port. */
    @Provides
    fun offlinePins(
        files: FilesRepository,
        preferences: FilesPreferences
    ): OfflinePins = FilesOfflinePins(files, preferences)

    @Provides
    fun pdfOpener(): PdfOpener = PdfOpener { file, onClose -> AndroidPdfSource(file, onClose) }

    @Provides
    fun treeReader(@ApplicationContext context: Context): TreeReader = DocumentTreeReader(context.contentResolver)

    @Provides
    @Singleton
    fun audio(
        @ApplicationContext context: Context,
        @LoopbackClient client: OkHttpClient,
        engine: BentoEngine
    ): AudioControls =
        AudioPlayer(context, client, engine)
}
