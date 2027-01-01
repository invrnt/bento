package dev.bento.data.di

import android.content.Context
import dagger.Module
import dagger.Provides
import dagger.hilt.InstallIn
import dagger.hilt.android.qualifiers.ApplicationContext
import dagger.hilt.components.SingletonComponent
import dev.bento.api.BinaryEndpoints
import dev.bento.api.EventsClient
import dev.bento.api.SpaceErrors
import dev.bento.api.generated.BentoEndpoints
import dev.bento.background.AndroidSpaceNewsPoster
import dev.bento.background.BentoNotifications
import dev.bento.background.PhoneMailbox
import dev.bento.background.SpaceNewsCheck
import dev.bento.data.ActivityRepository
import dev.bento.data.AlbumsRepository
import dev.bento.data.CurrentSpace
import dev.bento.data.DevicesRepository
import dev.bento.data.DocumentsRepository
import dev.bento.data.DriveRepository
import dev.bento.data.Invalidations
import dev.bento.data.PeopleRepository
import dev.bento.data.PhoneFoldersRepository
import dev.bento.data.PhoneMailboxApi
import dev.bento.data.PublicLinksRepository
import dev.bento.data.SearchRepository
import dev.bento.data.SessionRepository
import dev.bento.data.SettingsRepository
import dev.bento.data.SharedPostedNews
import dev.bento.data.SharedSpaceStore
import dev.bento.data.SpaceNewsNotifier
import dev.bento.data.SpaceNotices
import dev.bento.data.SpaceStore
import dev.bento.data.SpacesRepository
import dev.bento.data.TelegramMediaRepository
import dev.bento.data.TimelineRepository
import dev.bento.data.TrashRepository
import dev.bento.data.UiCache
import dev.bento.engine.di.ApplicationScope
import java.io.File
import javax.inject.Singleton
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.flow.launchIn
import kotlinx.coroutines.flow.onEach

@Module
@InstallIn(SingletonComponent::class)
object DataModule {
    /** Bumped whenever cached DTO shapes change incompatibly (the drift check regenerates DTOs). */
    private const val UI_CACHE_SCHEMA = "2"

    @Provides
    @Singleton
    fun invalidations(events: EventsClient, @ApplicationScope scope: CoroutineScope): Invalidations =
        Invalidations(scope).also { it.follow(events, scope) }

    @Provides
    @Singleton
    fun uiCache(
        @ApplicationContext context: Context
    ): UiCache = UiCache(File(context.filesDir, "bento/ui-cache"), UI_CACHE_SCHEMA)

    @Provides
    @Singleton
    fun spaceStore(@ApplicationContext context: Context): SpaceStore = SharedSpaceStore.create(context)

    @Provides
    @Singleton
    fun currentSpace(store: SpaceStore): CurrentSpace = CurrentSpace(store)

    @Provides
    @Singleton
    fun spaces(
        @ApplicationContext context: Context,
        api: BentoEndpoints,
        binary: BinaryEndpoints,
        current: CurrentSpace,
        invalidations: Invalidations,
        cache: UiCache,
        errors: SpaceErrors,
        @ApplicationScope scope: CoroutineScope
    ) = SpacesRepository(api, current, invalidations, cache, scope, errors, binary).also { spaces ->
        SpaceNotices.outdated(spaces.state).onEach { BentoNotifications.clearAttention(context, it) }.launchIn(scope)
    }

    @Provides
    @Singleton
    fun spaceNewsNotifier(
        @ApplicationContext context: Context,
        spaces: SpacesRepository,
        invalidations: Invalidations,
        @ApplicationScope scope: CoroutineScope
    ) = SpaceNewsNotifier(
        spaces,
        invalidations,
        scope,
        AndroidSpaceNewsPoster(context),
        SharedPostedNews.create(context)
    )

    @Provides
    fun spaceNewsCheck(notifier: SpaceNewsNotifier): SpaceNewsCheck = notifier

    @Provides
    fun phoneMailbox(api: BentoEndpoints): PhoneMailbox = PhoneMailboxApi(api)

    @Provides
    @Singleton
    fun timeline(
        api: BentoEndpoints,
        invalidations: Invalidations,
        cache: UiCache,
        @ApplicationScope scope: CoroutineScope,
        spaces: CurrentSpace
    ) =
        TimelineRepository(api, invalidations, cache, scope, spaces)

    @Provides
    @Singleton
    fun drive(
        api: BentoEndpoints,
        invalidations: Invalidations,
        cache: UiCache,
        @ApplicationScope scope: CoroutineScope,
        spaces: CurrentSpace
    ) =
        DriveRepository(api, invalidations, cache, scope, spaces)

    @Provides
    @Singleton
    fun search(
        api: BentoEndpoints,
        invalidations: Invalidations,
        @ApplicationScope scope: CoroutineScope,
        spaces: CurrentSpace
    ) = SearchRepository(api, invalidations, scope, spaces)

    @Provides
    @Singleton
    fun albums(
        api: BentoEndpoints,
        invalidations: Invalidations,
        @ApplicationScope scope: CoroutineScope,
        spaces: CurrentSpace
    ) = AlbumsRepository(api, invalidations, scope, spaces)

    @Provides
    @Singleton
    fun people(api: BentoEndpoints, invalidations: Invalidations) = PeopleRepository(api, invalidations)

    @Provides
    @Singleton
    fun trash(
        api: BentoEndpoints,
        invalidations: Invalidations,
        @ApplicationScope scope: CoroutineScope,
        spaces: CurrentSpace
    ) = TrashRepository(api, invalidations, scope, spaces)

    @Provides
    @Singleton
    fun activity(api: BentoEndpoints) = ActivityRepository(api)

    @Provides
    @Singleton
    fun devices(api: BentoEndpoints, invalidations: Invalidations) = DevicesRepository(api, invalidations)

    @Provides
    @Singleton
    fun settings(api: BentoEndpoints, invalidations: Invalidations) = SettingsRepository(api, invalidations)

    @Provides
    @Singleton
    fun session(
        api: BentoEndpoints,
        cache: UiCache,
        invalidations: Invalidations,
        spaces: CurrentSpace
    ) = SessionRepository(api, cache, invalidations, spaces)

    @Provides
    @Singleton
    fun telegramMedia(api: BentoEndpoints, invalidations: Invalidations, spaces: CurrentSpace) =
        TelegramMediaRepository(api, invalidations, spaces)

    @Provides
    @Singleton
    fun phoneFolders(api: BentoEndpoints) = PhoneFoldersRepository(api)

    @Provides
    @Singleton
    fun publicLinks(api: BentoEndpoints) = PublicLinksRepository(api)

    @Provides
    @Singleton
    fun documents(api: BentoEndpoints, spaces: CurrentSpace) = DocumentsRepository(api, spaces)
}
