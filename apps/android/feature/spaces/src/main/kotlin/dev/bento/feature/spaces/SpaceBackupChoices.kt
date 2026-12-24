package dev.bento.feature.spaces

import android.content.res.Resources
import androidx.compose.foundation.background
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.res.stringResource
import dev.bento.data.SpaceRef
import dev.bento.data.SpaceValues
import dev.bento.data.SpacesState
import dev.bento.data.ref
import dev.bento.designsystem.component.BentoAnnounce
import dev.bento.designsystem.component.BentoButton
import dev.bento.designsystem.component.BentoButtonVariant
import dev.bento.designsystem.component.Callout
import dev.bento.designsystem.component.CalloutTone
import dev.bento.designsystem.component.SpaceBackupAnswer
import dev.bento.designsystem.component.SpaceBackupFolder
import dev.bento.designsystem.component.SwitchRow
import dev.bento.designsystem.format.pluralCountResource
import dev.bento.designsystem.generated.BentoIcons
import dev.bento.designsystem.theme.BentoShapes
import dev.bento.designsystem.theme.BentoTheme
import dev.bento.strings.R as StringsR
import java.time.Instant
import java.time.ZoneId
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

enum class BackupChoiceError { Check, NotApplied, NotReady, Gone, Generic }

/** "¿Guardar «Cámara» en Familia?": [folder] as the engine has it now, not as the screen had it. */
data class BackupQuestion(
    val folder: SpaceBackupFolder,
    val target: SpaceRef,
    val checking: Boolean = true,
    val saving: Boolean = false,
    val error: BackupChoiceError? = null,
    val includeBefore: Boolean = false
) {
    val canConfirm: Boolean get() = !checking && !saving && error != BackupChoiceError.Check

    /** What the folder had before its start point is only offered to Mi espacio: nobody else will see it. */
    val offersBefore: Boolean get() = target.isPersonal && (folder.sinceMs ?: 0L) > 0L

    /** Everything in the folder goes, whatever its start point. */
    val everything: Boolean get() = includeBefore && offersBefore
}

/** The destination that was just saved, to say so once; [everything] when it is not only for what is new. */
data class BackupSaved(val folder: String, val target: SpaceRef, val everything: Boolean = false)

private val SpaceBackupFolder.lostItsSpace: Boolean get() = error == SPACE_ENDED

/** Whether choosing the space the folder already has still answers something. */
private val SpaceBackupFolder.waits: Boolean get() = lostItsSpace || endedFiles > 0

private const val SPACE_ENDED = "space_ended"
private const val SPACE_NOT_READY = "space_not_ready"

/**
 * Changing where a folder is backed up. Nothing is sent without a confirmation that names who will see it, and it is
 * only said to be done when the engine's answer says so. Lives with the activity, so turning the phone never loses a
 * change that is on its way.
 */
class SpaceBackupChoices(private val scope: CoroutineScope) {
    private val _question = MutableStateFlow<BackupQuestion?>(null)
    val question: StateFlow<BackupQuestion?> = _question.asStateFlow()
    private val _saved = MutableStateFlow<BackupSaved?>(null)
    val saved: StateFlow<BackupSaved?> = _saved.asStateFlow()

    private var onSelect: suspend (String, Boolean) -> SpaceBackupAnswer = { _, _ -> SpaceBackupAnswer.Refused("") }
    private var reload: suspend () -> SpaceBackupFolder? = { null }
    private var checking: Job? = null

    fun ask(
        folder: SpaceBackupFolder,
        target: SpaceRef,
        onSelect: suspend (String, Boolean) -> SpaceBackupAnswer,
        reload: suspend () -> SpaceBackupFolder?
    ) {
        if (_question.value?.saving == true || (folder.spaceId == target.id && !folder.waits)) return
        this.onSelect = onSelect
        this.reload = reload
        _question.value = BackupQuestion(folder, target)
        check()
    }

    /** What would go is read again just before asking: the count and the date on screen may be old. */
    fun check() {
        checking?.cancel()
        _question.update { it?.copy(checking = true, error = null) }
        checking = scope.launch {
            val fresh = reload()
            _question.update { question ->
                question?.copy(
                    folder = fresh ?: question.folder,
                    checking = false,
                    error = if (fresh == null) BackupChoiceError.Check else null
                )
            }
        }
    }

    /** "Incluir lo que la carpeta ya tenía". */
    fun includeBefore(include: Boolean) = _question.update { question ->
        if (question?.saving == true) question else question?.copy(includeBefore = include)
    }

    fun confirm() {
        val asked = _question.value?.takeIf { it.canConfirm } ?: return
        _question.value = asked.copy(saving = true, error = null)
        scope.launch {
            when (val answer = onSelect(asked.target.id, asked.everything)) {
                is SpaceBackupAnswer.Refused ->
                    _question.value = asked.copy(error = errorOf(answer.code))

                is SpaceBackupAnswer.Saved -> if (answer.folder.spaceId == asked.target.id && !answer.folder.waits) {
                    _question.value = null
                    _saved.value = BackupSaved(asked.folder.label, asked.target, asked.everything)
                } else {
                    _question.value = asked.copy(folder = answer.folder, error = BackupChoiceError.NotApplied)
                }
            }
        }
    }

    /** Once it is being saved it stays: closing it would look like cancelling. */
    fun close() {
        if (_question.value?.saving == true) return
        checking?.cancel()
        _question.value = null
    }

    fun savedShown() {
        _saved.value = null
    }

    private fun errorOf(code: String): BackupChoiceError = when (code) {
        SPACE_NOT_READY -> BackupChoiceError.NotReady
        "space_not_found", SPACE_ENDED, "spaces_disabled" -> BackupChoiceError.Gone
        else -> BackupChoiceError.Generic
    }
}

@Composable
internal fun BackupQuestionDialog(question: BackupQuestion, choices: SpaceBackupChoices) = SpaceDialog(
    title = question.title(),
    busy = question.saving,
    onDismiss = choices::close,
    actions = { BackupQuestionButtons(question, choices::confirm, choices::check, choices::close) },
    status = question.status(),
    content = { BackupQuestionBody(question, choices::includeBefore) }
)

@Composable
internal fun BackupQuestion.title(): String =
    stringResource(StringsR.string.spaces_backup_title, folder.label, target.inSentence())

@Composable
internal fun BackupQuestionButtons(
    question: BackupQuestion,
    onConfirm: () -> Unit,
    onCheck: () -> Unit,
    onClose: () -> Unit
) {
    BentoButton(
        stringResource(StringsR.string.common_action_cancel),
        onClose,
        variant = BentoButtonVariant.Ghost,
        enabled = !question.saving
    )
    if (question.error == BackupChoiceError.Check) {
        BentoButton(stringResource(StringsR.string.common_action_retry), onCheck, variant = BentoButtonVariant.Primary)
    } else {
        BentoButton(
            stringResource(StringsR.string.spaces_backup_confirm, question.target.inSentence()),
            onConfirm,
            variant = BentoButtonVariant.Primary,
            enabled = question.canConfirm || question.saving,
            loading = question.saving
        )
    }
}

@Composable
internal fun BackupQuestionBody(question: BackupQuestion, onIncludeBefore: (Boolean) -> Unit = {}) {
    val target = question.target.inSentence()
    Callout(
        tone = CalloutTone.Info,
        body = if (question.target.isPersonal) {
            stringResource(StringsR.string.spaces_backup_only_you)
        } else {
            stringResource(StringsR.string.spaces_backup_visible_new, target)
        },
        icon = if (question.target.isPersonal) BentoIcons.Lock else BentoIcons.Eye
    )
    if (question.checking || question.error == BackupChoiceError.Check) return
    WhatGoes(question.folder, target, question.everything)
    if (question.offersBefore) {
        SwitchRow(
            stringResource(StringsR.string.spaces_backup_before),
            checked = question.includeBefore,
            onCheckedChange = onIncludeBefore,
            modifier = Modifier.clip(BentoShapes.md).background(BentoTheme.colors.sunken),
            summary = stringResource(StringsR.string.spaces_backup_before_hint),
            enabled = !question.saving
        )
    }
}

/** What is going on or went wrong, always in sight; null while the answer is the person's. */
internal fun BackupQuestion.status(): (@Composable () -> Unit)? {
    if (!checking && !saving && error == null) return null
    return { BackupQuestionStatus(this) }
}

@Composable
private fun BackupQuestionStatus(question: BackupQuestion) {
    val waiting = when {
        question.checking -> StringsR.string.spaces_backup_checking
        question.saving -> StringsR.string.spaces_backup_preparing
        else -> null
    }
    if (waiting != null) Callout(body = stringResource(waiting), announce = BentoAnnounce.Polite)
    question.error?.let {
        Callout(
            tone = CalloutTone.Danger,
            body = it.text(question.target.inSentence()),
            announce = BentoAnnounce.Assertive
        )
    }
}

/**
 * Everything the change takes along, named: what waits, what was never looked at, and what stays. With [everything] the
 * start point no longer counts, and the switch below says what goes.
 */
@Composable
private fun WhatGoes(folder: SpaceBackupFolder, target: String, everything: Boolean) {
    val resources = LocalResources.current
    DialogText(stringResource(StringsR.string.spaces_backup_new_only, folder.label, target))
    if (folder.endedFiles > 0) {
        DialogText(
            pluralCountResource(StringsR.plurals.spaces_backup_waiting_goes, folder.endedFiles.toInt(), target)
        )
    }
    // The engine keeps the start point of a space that ended: what came since then goes too, seen or not.
    val from = if (folder.lostItsSpace && !everything) sinceText(folder.sinceMs, resources) else null
    DialogText(
        listOfNotNull(
            from,
            stringResource(StringsR.string.spaces_backup_fixed),
            if (from == null && !everything) stringResource(StringsR.string.spaces_backup_onward) else null
        ).joinToString(" ")
    )
}

private fun sinceText(sinceMs: Long?, resources: Resources): String {
    if (sinceMs == null || sinceMs <= 0) return resources.getString(StringsR.string.spaces_backup_all)
    val day = Instant.ofEpochMilli(sinceMs).atZone(ZoneId.systemDefault()).toLocalDate()
    return resources.getString(
        StringsR.string.spaces_backup_since,
        shortDate(day, resources.configuration.locales[0])
    )
}

@Composable
private fun BackupChoiceError.text(target: String): String = when (this) {
    BackupChoiceError.Check -> stringResource(StringsR.string.spaces_backup_error_check)
    BackupChoiceError.NotApplied -> stringResource(StringsR.string.spaces_backup_error_not_applied)
    BackupChoiceError.NotReady -> stringResource(StringsR.string.spaces_backup_error_not_ready, target)
    BackupChoiceError.Gone -> stringResource(StringsR.string.spaces_backup_error_gone)
    BackupChoiceError.Generic -> stringResource(StringsR.string.spaces_backup_error_generic)
}

/** Mi espacio first, then the shared spaces that can take something new. */
internal fun SpacesState.destinations(): List<SpaceRef> = listOf(SpaceRef.PERSONAL) +
    (this as? SpacesState.Ready)?.shared.orEmpty()
        .filter { it.state == SpaceValues.ACTIVE }
        .map { it.ref }

/** "Guardar en: Familia ▾" under a folder of the phone. */
@Composable
internal fun BackupDestinationRow(state: SpacesState, folder: SpaceBackupFolder, onPick: (SpaceRef) -> Unit) {
    val spaces = state.destinations()
    // An ended space is no destination: the folder has none until the person chooses.
    val current = spaces.firstOrNull { it.id == folder.spaceId && !folder.lostItsSpace }
    val name = current?.let { spaceTitle(it) } ?: stringResource(StringsR.string.spaces_backup_choose)
    SpacePicker(
        label = stringResource(StringsR.string.spaces_backup_label),
        description = stringResource(StringsR.string.spaces_backup_change, folder.label, name),
        value = name,
        current = current,
        spaces = spaces,
        note = folder.note(current),
        warning = folder.waits,
        onPick = onPick
    )
}

@Composable
private fun SpaceBackupFolder.note(current: SpaceRef?): String? = when {
    endedFiles > 0 -> pluralCountResource(StringsR.plurals.spaces_backup_waiting, endedFiles.toInt())
    lostItsSpace -> stringResource(StringsR.string.spaces_backup_ended)
    error == SPACE_NOT_READY -> stringResource(StringsR.string.spaces_backup_waiting_keys)
    current == null || current.isPersonal -> null
    else -> stringResource(StringsR.string.spaces_backup_visible, spaceName(current.name))
}
