package io.gapacities.mobile.sync

import android.content.Context
import androidx.work.BackoffPolicy
import androidx.work.Constraints
import androidx.work.CoroutineWorker
import androidx.work.ExistingWorkPolicy
import androidx.work.NetworkType
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import io.gapacities.mobile.GapacitiesApp
import io.gapacities.mobile.bridge.GapacitiesNative
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import java.util.concurrent.TimeUnit

/**
 * Constrained Background R2 Sync Worker (`VaultSyncWorker`).
 *
 * Security Invariants:
 * - Never unlocks `ConfidentialSession` in the background: incoming Confidential packs are verified
 *   against the signed commit chain and safely queued in `sync_inbox` until explicit foreground
 *   biometric step-up!
 * - Serializes with foreground JNI calls via `GapacitiesApp.runtimeMutex`.
 */
class VaultSyncWorker(
    appContext: Context,
    params: WorkerParameters,
) : CoroutineWorker(appContext, params) {

    override suspend fun doWork(): Result = withContext(Dispatchers.IO) {
        val app = applicationContext as? GapacitiesApp ?: return@withContext Result.failure()
        try {
            val canRun = app.runtimeMutex.withLock {
                val sec = GapacitiesNative.rpcObject("getSecurityStatus")
                if (sec.optBoolean("isLocked", true) || sec.optBoolean("recoveryMode", false)) {
                    // Vault is locked; wait until next foreground session rather than touching keys in background
                    return@withContext Result.success()
                }
                val syncStatus = GapacitiesNative.rpcObject("getSyncStatus")
                if (!syncStatus.optBoolean("initialized", false)) {
                    return@withContext Result.success()
                }
                if (!syncStatus.isNull("quarantinedReason") &&
                    syncStatus.optString("quarantinedReason").isNotBlank()
                ) {
                    return@withContext Result.failure()
                }
                true
            }
            if (canRun) {
                // Non-blocking: `syncNow` uses `sync_now_shared` in Rust, acquiring `ANDROID_RUNTIME`
                // only during millisecond SQLite steps and NEVER holding locks across HTTP I/O!
                GapacitiesNative.rpcObject("syncNow")
            }
            Result.success()
        } catch (e: GapacitiesNative.NativeException) {
            if (e.code == "VAULT_LOCKED") {
                Result.success()
            } else {
                Result.retry()
            }
        } catch (_: Throwable) {
            Result.retry()
        }
    }

    companion object {
        private const val UNIQUE_WORK_NAME = "gapacities_r2_background_sync"

        fun enqueueConnectedSync(context: Context) {
            val constraints = Constraints.Builder()
                .setRequiredNetworkType(NetworkType.CONNECTED)
                .setRequiresBatteryNotLow(true)
                .build()

            val request = OneTimeWorkRequestBuilder<VaultSyncWorker>()
                .setConstraints(constraints)
                .setBackoffCriteria(BackoffPolicy.EXPONENTIAL, 30, TimeUnit.SECONDS)
                .build()

            WorkManager.getInstance(context).enqueueUniqueWork(
                UNIQUE_WORK_NAME,
                ExistingWorkPolicy.KEEP,
                request,
            )
        }
    }
}
