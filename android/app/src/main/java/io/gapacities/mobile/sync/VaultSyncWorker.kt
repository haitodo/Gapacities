package io.gapacities.mobile.sync

import android.content.Context
import androidx.work.BackoffPolicy
import androidx.work.Constraints
import androidx.work.CoroutineWorker
import androidx.work.ExistingWorkPolicy
import androidx.work.NetworkType
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.WorkInfo
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import io.gapacities.mobile.GapacitiesApp
import io.gapacities.mobile.bridge.GapacitiesNative
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import java.util.concurrent.TimeUnit

internal fun connectedSyncWorkPolicy(states: List<WorkInfo.State>): ExistingWorkPolicy? = when {
    states.any { it == WorkInfo.State.ENQUEUED || it == WorkInfo.State.BLOCKED } -> null
    WorkInfo.State.RUNNING in states -> ExistingWorkPolicy.APPEND_OR_REPLACE
    else -> ExistingWorkPolicy.KEEP
}

/**
 * Constrained Background R2 Sync Worker (`VaultSyncWorker`).
 *
 * Security Invariants:
 * - Never unlocks `ConfidentialSession` in the background: incoming Confidential packs are verified
 *   against the signed commit chain and safely queued in `sync_inbox` until explicit foreground
 *   biometric step-up!
 * - Shares the same sync coordinator as foreground sync.
 */
class VaultSyncWorker(
    appContext: Context,
    params: WorkerParameters,
) : CoroutineWorker(appContext, params) {

    override suspend fun doWork(): Result {
        val app = applicationContext as? GapacitiesApp ?: return Result.failure()
        return try {
            app.syncCoordinator.run(automatic = true)
            Result.success()
        } catch (error: CancellationException) {
            throw error
        } catch (error: GapacitiesNative.NativeException) {
            if (error.code == "VAULT_LOCKED") Result.success() else Result.retry()
        } catch (_: Exception) {
            Result.retry()
        }
    }

    companion object {
        private const val UNIQUE_WORK_NAME = "gapacities_r2_background_sync"
        private val enqueueMutex = Mutex()

        suspend fun enqueueConnectedSync(context: Context): Unit = withContext(Dispatchers.IO) {
            enqueueMutex.withLock {
                val manager = WorkManager.getInstance(context)
                val states = manager.getWorkInfosForUniqueWork(UNIQUE_WORK_NAME).get().map { it.state }
                // Keep at most one queued successor for edits made while a worker is running.
                val policy = connectedSyncWorkPolicy(states) ?: return@withLock
                val constraints = Constraints.Builder()
                    .setRequiredNetworkType(NetworkType.CONNECTED)
                    .setRequiresBatteryNotLow(true)
                    .build()
                val request = OneTimeWorkRequestBuilder<VaultSyncWorker>()
                    .setConstraints(constraints)
                    .setBackoffCriteria(BackoffPolicy.EXPONENTIAL, 30, TimeUnit.SECONDS)
                    .build()
                manager.enqueueUniqueWork(UNIQUE_WORK_NAME, policy, request).result.get()
            }
        }
    }
}
