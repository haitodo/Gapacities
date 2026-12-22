package io.gapacities.mobile.sync

import androidx.work.ExistingWorkPolicy
import androidx.work.WorkInfo.State
import io.gapacities.mobile.bridge.GapacitiesNative
import io.gapacities.mobile.data.SyncCycleReportUi
import io.gapacities.mobile.data.SyncStatusUi
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.async
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicReference

class VaultSyncCoordinatorTest {
    @Test
    fun missingAttachmentIsReportedToTheForegroundUntilSyncSucceeds() = runBlocking {
        val failure = GapacitiesNative.NativeException("MISSING_SYNC_ATTACHMENT", "Restore test.gblob")
        var missing = true
        val coordinator = VaultSyncCoordinator(Mutex(), { status(head = 1) }) {
            if (missing) throw failure
            report(head = 2)
        }

        assertSame(failure, runCatching { coordinator.run() }.exceptionOrNull())
        assertNull(coordinator.updates.value.missingAttachmentError)
        assertSame(failure, runCatching { coordinator.run(automatic = true) }.exceptionOrNull())
        assertEquals(failure.message, coordinator.updates.value.missingAttachmentError)
        missing = false
        coordinator.run(automatic = true)
        assertNull(coordinator.updates.value.missingAttachmentError)
    }

    @Test
    fun cancelledWorkerRetainsAppliedChangesThroughAQueuedForegroundCycle() = runBlocking {
        val workerStarted = CompletableDeferred<Unit>()
        val finishWorker = CountDownLatch(1)
        val calls = AtomicInteger()
        val currentStatus = AtomicReference(status(head = 1))
        val foregroundReport = report(head = 2)
        val runtimeMutex = Mutex()
        val coordinator = VaultSyncCoordinator(runtimeMutex, currentStatus::get) {
            if (calls.incrementAndGet() == 1) {
                workerStarted.complete(Unit)
                check(finishWorker.await(5, TimeUnit.SECONDS))
                currentStatus.set(status(head = 2))
                report(head = 2, pulled = 1)
            } else {
                check(finishWorker.count == 0L)
                foregroundReport
            }
        }

        val worker = launch { coordinator.run(automatic = true) }
        try {
            withTimeout(5_000L) {
                workerStarted.await()
                runtimeMutex.withLock { assertEquals(1L, currentStatus.get().lastVerifiedHeadSeq) }
            }
            val foreground = async(start = CoroutineStart.UNDISPATCHED) { coordinator.run(automatic = true) }
            worker.cancel()
            finishWorker.countDown()

            worker.join()
            assertTrue(worker.isCancelled)
            assertSame(foregroundReport, foreground.await())
            assertEquals(2, calls.get())
            // A late collector still sees a content revision despite a later no-op cycle.
            val update = coordinator.updates.value
            assertEquals(1L, update.contentRevision)
            assertEquals(2L, update.status?.lastVerifiedHeadSeq)
            assertSame(foregroundReport, update.report)
        } finally {
            finishWorker.countDown()
        }
    }

    @Test
    fun appliedRemoteChangesRemainVisibleAfterPushFailure() = runBlocking {
        val failure = IllegalStateException("upload failed")
        var currentStatus = status(head = 1)
        val coordinator = VaultSyncCoordinator(Mutex(), { currentStatus }) {
            currentStatus = status(head = 2)
            throw failure
        }

        val propagation = runCatching { coordinator.run() }.exceptionOrNull()
        assertTrue(propagation is IllegalStateException)
        assertEquals(failure.message, propagation?.message)
        val update = coordinator.updates.value
        assertEquals(1L, update.contentRevision)
        assertEquals(2L, update.status?.lastVerifiedHeadSeq)
        assertNull(update.report)
    }

    @Test
    fun automaticSyncSkipsUnavailableUnpairedQuarantinedAndStoppedSessions() = runBlocking {
        var currentStatus: SyncStatusUi? = null
        var calls = 0
        val coordinator = VaultSyncCoordinator(Mutex(), { currentStatus }) {
            calls += 1
            report(head = 1)
        }
        assertNull(coordinator.run(automatic = true))
        currentStatus = status(head = 0).copy(initialized = false)
        assertNull(coordinator.run(automatic = true))
        currentStatus = status(head = 1).copy(quarantinedReason = "quarantined")
        assertNull(coordinator.run(automatic = true))
        assertEquals("quarantined", coordinator.updates.value.status?.quarantinedReason)
        currentStatus = status(head = 1)
        assertNull(coordinator.run(automatic = true, shouldStart = { false }))
        assertEquals(0, calls)
    }

    @Test
    fun backgroundRequestsKeepAtMostOnePendingSuccessor() {
        assertEquals(ExistingWorkPolicy.KEEP, connectedSyncWorkPolicy(emptyList()))
        assertEquals(ExistingWorkPolicy.KEEP, connectedSyncWorkPolicy(listOf(State.SUCCEEDED)))
        assertNull(connectedSyncWorkPolicy(listOf(State.ENQUEUED)))
        assertEquals(ExistingWorkPolicy.APPEND_OR_REPLACE, connectedSyncWorkPolicy(listOf(State.RUNNING)))
        assertNull(connectedSyncWorkPolicy(listOf(State.RUNNING, State.BLOCKED)))
    }

    private fun status(head: Long) = SyncStatusUi(
        initialized = true,
        syncVaultIdHex = "test-vault",
        localDeviceId = "test-device",
        currentKeyEpoch = 1,
        recoveryEpoch = 0,
        lastVerifiedHeadSeq = head,
        pendingOutboxOps = 0,
        pendingConfidentialInboxPacks = 0,
        remoteOnlyBlobCount = 0,
        quarantinedReason = null,
        workerEndpoint = "",
        members = emptyList(),
    )

    private fun report(head: Long, pulled: Int = 0) = SyncCycleReportUi(
        pulledCommits = pulled,
        appliedNormalOps = pulled,
        appliedConfidentialOps = 0,
        deferredConfidentialPacks = 0,
        pushedCommitSeq = null,
        rescuedObjects = 0,
        conflictBackupsCreated = 0,
        headSeq = head,
    )
}
