package dev.bento.data.upload

/**
 * Where [UploadCoordinator] reports items that did not make it into Bento and journals batches in flight (so a process
 * death is reported on the next start). Implemented by Archivos' persisted `ImportFailureLog`, read by Activity.
 */
interface UploadFailures {
    fun record(name: String, reason: String)

    /** Records a batch in flight; returns its journal id. */
    fun journalStart(names: List<String>): String

    fun journalFinish(id: String)

    /** At start: batches left in the journal were cut by a process death; reports them. */
    fun recoverInterrupted()

    companion object {
        const val REASON_UNREADABLE = "content_unreadable"
        const val REASON_INTERRUPTED = "interrupted"
        const val REASON_FAILED = "import_failed"
    }
}
