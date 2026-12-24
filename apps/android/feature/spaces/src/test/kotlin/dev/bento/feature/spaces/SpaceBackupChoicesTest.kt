package dev.bento.feature.spaces

import dev.bento.data.SpaceRef
import dev.bento.designsystem.component.SpaceBackupAnswer
import dev.bento.designsystem.component.SpaceBackupFolder
import dev.bento.feature.spaces.SpaceLibraryFixtures.family
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

@OptIn(ExperimentalCoroutinesApi::class)
class SpaceBackupChoicesTest {
    private val camera = SpaceBackupFolder("s_cam", "Cámara", SpaceRef.PERSONAL_ID)
    private val sent = mutableListOf<String>()
    private val everything = mutableListOf<Boolean>()

    private fun saves(
        folder: (String) -> SpaceBackupFolder
    ): suspend (String, Boolean) -> SpaceBackupAnswer = { spaceId, all ->
        sent += spaceId
        everything += all
        SpaceBackupAnswer.Saved(folder(spaceId))
    }

    @Test
    fun `nothing is sent until it is confirmed, with what would go read again`() = runTest {
        val choices = SpaceBackupChoices(backgroundScope)
        val ended = camera.copy(spaceId = "space_old", error = "space_ended", endedFiles = 3)
        choices.ask(ended, family, saves { camera.copy(spaceId = it) }) { ended.copy(endedFiles = 12) }
        choices.confirm()
        assertTrue("still counting", choices.question.value!!.checking)
        runCurrent()
        assertEquals(12L, choices.question.value!!.folder.endedFiles)
        assertTrue(sent.isEmpty())
        choices.confirm()
        runCurrent()
        assertEquals(listOf(family.id), sent)
        assertNull(choices.question.value)
        assertEquals(BackupSaved("Cámara", family), choices.saved.value)
    }

    @Test
    fun `a change that changed nothing is not called a success`() = runTest {
        val choices = SpaceBackupChoices(backgroundScope)
        choices.ask(camera, family, saves { camera }) { camera }
        runCurrent()
        choices.confirm()
        runCurrent()
        assertEquals(BackupChoiceError.NotApplied, choices.question.value?.error)
        assertNull(choices.saved.value)
    }

    @Test
    fun `what the folder had before only goes to Mi espacio, and when it is asked for`() = runTest {
        val choices = SpaceBackupChoices(backgroundScope)
        val shared = camera.copy(spaceId = family.id, sinceMs = 1_733_227_200_000)
        fun answer(from: SpaceBackupFolder, target: SpaceRef, include: Boolean) {
            choices.ask(from, target, saves { from.copy(spaceId = it) }) { from }
            runCurrent()
            choices.includeBefore(include)
            choices.confirm()
            runCurrent()
        }
        answer(shared, SpaceRef.PERSONAL, include = false)
        answer(shared, SpaceRef.PERSONAL, include = true)
        assertEquals(BackupSaved("Cámara", SpaceRef.PERSONAL, everything = true), choices.saved.value)
        answer(shared.copy(spaceId = SpaceRef.PERSONAL_ID), family, include = true)
        answer(shared.copy(sinceMs = 0), SpaceRef.PERSONAL, include = true)
        assertEquals(listOf(false, true, false, false), everything)
    }

    @Test
    fun `while it is being saved it cannot be closed`() = runTest {
        val gate = CompletableDeferred<SpaceBackupAnswer>()
        val choices = SpaceBackupChoices(backgroundScope)
        choices.ask(camera, family, { _, _ -> gate.await() }) { camera }
        runCurrent()
        choices.confirm()
        runCurrent()
        choices.close()
        assertTrue(choices.question.value!!.saving)
        gate.complete(SpaceBackupAnswer.Refused("space_not_ready"))
        runCurrent()
        val question = choices.question.value!!
        assertFalse(question.saving)
        assertEquals(BackupChoiceError.NotReady, question.error)
        choices.close()
        assertNull(choices.question.value)
    }

    @Test
    fun `without the numbers there is nothing to confirm`() = runTest {
        val choices = SpaceBackupChoices(backgroundScope)
        var known: SpaceBackupFolder? = null
        choices.ask(camera, family, saves { camera.copy(spaceId = it) }) { known }
        runCurrent()
        assertEquals(BackupChoiceError.Check, choices.question.value?.error)
        choices.confirm()
        runCurrent()
        assertTrue(sent.isEmpty())
        known = camera
        choices.check()
        runCurrent()
        assertTrue(choices.question.value!!.canConfirm)
    }

    @Test
    fun `choosing the space it already has only asks when something waits`() = runTest {
        val choices = SpaceBackupChoices(backgroundScope)
        choices.ask(camera, SpaceRef.PERSONAL, saves { camera }) { camera }
        assertNull(choices.question.value)
        choices.ask(camera.copy(endedFiles = 2), SpaceRef.PERSONAL, saves { camera }) { camera }
        assertNotNull(choices.question.value)
    }
}
