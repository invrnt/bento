package dev.bento.feature.spaces.di

import android.content.Context
import dagger.Module
import dagger.Provides
import dagger.hilt.InstallIn
import dagger.hilt.android.qualifiers.ApplicationContext
import dagger.hilt.components.SingletonComponent
import dev.bento.data.Invalidations
import dev.bento.data.SpacesRepository
import dev.bento.data.TimelineRepository
import dev.bento.engine.di.ApplicationScope
import dev.bento.feature.spaces.SharedTransferMemory
import dev.bento.feature.spaces.SpaceTransfers
import javax.inject.Singleton
import kotlinx.coroutines.CoroutineScope

@Module
@InstallIn(SingletonComponent::class)
object SpacesModule {
    /** One for the whole process: a copy goes on whatever happens to the screen that started it. */
    @Provides
    @Singleton
    fun transfers(
        @ApplicationContext context: Context,
        spaces: SpacesRepository,
        timeline: TimelineRepository,
        invalidations: Invalidations,
        @ApplicationScope scope: CoroutineScope
    ): SpaceTransfers = SpaceTransfers(
        spaces,
        timeline,
        invalidations,
        scope,
        SharedTransferMemory(context.getSharedPreferences("bento_space_transfers", Context.MODE_PRIVATE))
    )
}
