package dev.bento.feature.activity

import dev.bento.data.upload.ImportFailure
import dev.bento.data.upload.ImportFailureLog
import dev.bento.engine.EngineState
import dev.bento.engine.WorkerMode
import dev.bento.feature.settings.BackupPolicy
import dev.bento.feature.settings.BackupStatus
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.jsonObject

object ActivityFixtures {
    val ready: EngineState = EngineState.Ready(port = 1, token = "t", serverKey = "k", mode = WorkerMode.FULL)

    fun activity(json: String): ActivityDto = ActivityDto.parse(Json.parseToJsonElement(json).jsonObject)

    const val UPLOADING = """{"summary":"uploading",
        "uploads":{"active":2,"queued":10,"bytes_total":40000000,"bytes_done":12000000,"eta_seconds":170},
        "downloads":{"active":0,"queued":0,"bytes_total":0,"bytes_done":0,"eta_seconds":null},"attention":[]}"""

    const val ATTENTION = """{"summary":"attention","uploads":{"active":0,"queued":0,"bytes_total":0,"bytes_done":0},
        "downloads":{"active":0,"queued":0,"bytes_total":0,"bytes_done":0},"attention":[
        {"id":"upload_failed:j1","kind":"upload_failed","title_key":"activity.attention.upload_failed",
            "params":{"job_id":"j1","asset_id":"a1"},"action":"retry"},
        {"id":"sync_error","kind":"sync_error","title_key":"activity.attention.sync_error",
            "params":{"code":"telegram_session_revoked"},"action":"retry"},
        {"id":"recovery_kit","kind":"recovery_kit","title_key":"activity.attention.recovery_kit",
            "params":{},"action":"save_recovery_kit"},
        {"id":"new_device:d9","kind":"new_device","title_key":"activity.attention.new_device",
            "params":{"device_id":"d9","name":"Pixel 9"},"action":"open_devices"},
        {"id":"clock_skew","kind":"clock_skew","title_key":"activity.attention.clock_skew",
            "params":{"direction":"ahead","skew_seconds":600,"skew_minutes":10},"action":"none"}]}"""

    private fun spaceNotice(kind: String, action: String, params: String = "") =
        """{"id":"$kind:1","kind":"$kind","title_key":"activity.attention.$kind",""" +
            """"params":{"space_id":"space_family"$params},"action":"$action"}"""

    private const val LUIS = ""","user_id":8,"name":"Luis""""
    private const val PEOPLE = "open_space_people"

    private fun notices(summary: String, vararg notices: String) =
        """{"summary":"$summary","attention":[${notices.joinToString(",")}]}"""

    /** Every notice about a shared space, and one that this version does not know. */
    val SPACES = notices(
        "attention",
        spaceNotice("space_join_request", PEOPLE, ""","invite_id":"inv_1","user_id":9,"name":"Carlos""""),
        spaceNotice("space_joined", "open_space", ""","name":"Familia""""),
        spaceNotice("space_member_joined", PEOPLE, LUIS),
        spaceNotice("space_removed", "dismiss_space", ""","name":"Viaje","by":"Ana""""),
        spaceNotice("space_closed", "dismiss_space"),
        spaceNotice("space_key_changed", PEOPLE, LUIS),
        spaceNotice("space_keys_unreadable", PEOPLE),
        spaceNotice("space_bulk_trash", "open_space_trash", """$LUIS,"count":1240"""),
        spaceNotice("space_something_new", "open_something")
    )

    /** Only news: nothing needs the person. */
    val SPACE_NEWS = notices("up_to_date", spaceNotice("space_joined", "open_space", ""","name":"Familia""""))

    const val FLOOD = """{"summary":"syncing","attention":[{"id":"flood_wait","kind":"flood_wait",
        "params":{"retry_after_seconds":240,"retry_after_minutes":4},"action":"none"}]}"""

    const val IDLE = """{"summary":"up_to_date"}"""

    private fun failedUpload(job: String) =
        """{"id":"upload_failed:$job","kind":"upload_failed","title_key":"activity.attention.upload_failed",""" +
            """"params":{"job_id":"$job","asset_id":"a_$job"},"action":"retry"}"""

    private fun failedInbox(message: Int) =
        """{"id":"inbox_failed:$message","kind":"inbox_failed","title_key":"activity.attention.inbox_failed",""" +
            """"params":{"message_id":$message},"action":"none"}"""

    /** What a long backup leaves behind: a failure per file and per Inbox message, between other notices. */
    val FAILURES = notices(
        "attention",
        failedUpload("j1"),
        """{"id":"recovery_kit","kind":"recovery_kit","params":{},"action":"save_recovery_kit"}""",
        failedUpload("j2"),
        failedInbox(11),
        """{"id":"backup_failed:camera","kind":"upload_failed","title_key":"activity.attention.upload_failed",""" +
            """"params":{"job_id":"scan1","source_id":"camera","label":"Cámara","count":3},"action":"retry"}""",
        failedUpload("j3"),
        failedInbox(12)
    )

    val failure = ImportFailure("Factura.pdf", ImportFailureLog.REASON_UNREADABLE, 1)
    val laterFailure = ImportFailure("Paseo.mp4", ImportFailureLog.REASON_INTERRUPTED, 2)

    fun overview(
        json: String = IDLE,
        backup: BackupStatus? = BackupStatus(),
        policy: BackupPolicy? = BackupPolicy(),
        engine: EngineState = ready,
        imports: List<ImportFailure> = emptyList(),
        backupOn: Boolean = true,
        stalled: Boolean = false,
        spaceNames: Map<String, String> = mapOf("space_family" to "Familia")
    ) = ActivityOverview(
        loaded = true,
        accountName = "Ana García",
        usageBytes = 1_320_000_000_000,
        devices = 3,
        activity = activity(json),
        backup = backup,
        policy = policy,
        backupOn = backupOn,
        engine = engine,
        importFailures = imports,
        stalled = stalled,
        spaceNames = spaceNames
    )
}
