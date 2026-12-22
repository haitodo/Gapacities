package io.gapacities.mobile.sync

import io.gapacities.mobile.bridge.GapacitiesNative
import io.gapacities.mobile.data.SyncCycleReportUi
import io.gapacities.mobile.data.SyncStatusUi
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext

internal data class VaultSyncUpdate(
    val status: SyncStatusUi? = null,
    val report: SyncCycleReportUi? = null,
    val contentRevision: Long = 0,
    val missingAttachmentError: String? = null,
)

internal class VaultSyncCoordinator(
    private val runtimeMutex: Mutex,
    private val readStatus: () -> SyncStatusUi?,
    private val syncNow: () -> SyncCycleReportUi,
) {
    private val flightMutex = Mutex()
    private val _updates = MutableStateFlow(VaultSyncUpdate())
    val updates = _updates.asStateFlow()

    suspend fun run(
        automatic: Boolean = false,
        shouldStart: () -> Boolean = { true },
    ): SyncCycleReportUi? = withContext(Dispatchers.IO) {
        flightMutex.withLock flight@{
            val before = runtimeMutex.withLock {
                if (!shouldStart()) return@flight null
                readStatus()
            }
            if (automatic && (before?.initialized != true || before.quarantinedReason != null)) {
                if (before != null) _updates.value = _updates.value.copy(status = before)
                return@flight null
            }
            currentCoroutineContext().ensureActive()

            var report: SyncCycleReportUi? = null
            var missingAttachment: String? = null
            try {
                // The native cycle releases the vault lock around network traffic.
                syncNow().also { report = it }
            } catch (error: GapacitiesNative.NativeException) {
                // Manual sync reports the exception directly. Preserve automatic failures for
                // the next foreground collector, including cycles started by WorkManager.
                if (automatic && error.code == "MISSING_SYNC_ATTACHMENT") {
                    missingAttachment = error.message
                }
                throw error
            } finally {
                // JNI may commit changes before coroutine cancellation or a later push failure.
                // Keep the update available to the next UI collector when that happens.
                withContext(NonCancellable) {
                    val after = runtimeMutex.withLock { runCatching(readStatus).getOrNull() }
                    val contentChanged = report?.let {
                        it.pulledCommits > 0 || it.appliedNormalOps > 0 || it.appliedConfidentialOps > 0
                    } ?: (before?.initialized == true && (after == null ||
                        before.lastVerifiedHeadSeq != after.lastVerifiedHeadSeq ||
                        before.pendingConfidentialInboxPacks != after.pendingConfidentialInboxPacks))
                    val previous = _updates.value
                    _updates.value = previous.copy(
                        status = after ?: before ?: previous.status,
                        report = report ?: previous.report,
                        missingAttachmentError = missingAttachment,
                        contentRevision = if (contentChanged) previous.contentRevision + 1 else previous.contentRevision,
                    )
                }
                currentCoroutineContext().ensureActive()
            }
        }
    }
}
