package io.gapacities.mobile

import android.app.Application
import android.graphics.Bitmap
import android.os.SystemClock
import android.util.LruCache
import androidx.lifecycle.DefaultLifecycleObserver
import androidx.lifecycle.LifecycleOwner
import androidx.lifecycle.ProcessLifecycleOwner
import io.gapacities.mobile.bridge.GapacitiesNative
import io.gapacities.mobile.security.IsolatedCdrClient
import io.gapacities.mobile.security.SensitiveClipboardHelper
import io.gapacities.mobile.security.StrongBoxKeyManager
import io.gapacities.mobile.sync.VaultSyncWorker
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock

/**
 * Hardened Application container (`GapacitiesApp`).
 *
 * Enforces automatic Defense-in-Depth transitions across app lifecycle boundaries:
 * 1. Immediately upon backgrounding (`onStop`):
 *    - Drops `ConfidentialSession` DEK in Rust memory (`lockConfidentialSession`).
 *    - Purges all decoded CDR `Bitmap` frames from RAM (`cdrBitmapCache.evictAll()`).
 *    - Kills the `android:isolatedProcess="true"` CDR worker (`isolatedCdrClient.killSandbox()`).
 *    - Enqueues a constrained Normal-domain R2 sync if pending outbox operations exist.
 * 2. Upon returning to foreground (`onStart`):
 *    - Checks elapsed background duration against `autoLockMinutes` and locks full `VaultRuntime`
 *      if the timeout elapsed while backgrounded.
 */
class GapacitiesApp : Application(), DefaultLifecycleObserver {

    val appScope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    val runtimeMutex = Mutex()

    lateinit var strongBoxKeyManager: StrongBoxKeyManager
        private set

    lateinit var isolatedCdrClient: IsolatedCdrClient
        private set

    /**
     * Strictly RAM-only LRU cache (24 MiB ceiling) for CDR-sanitized `Bitmap`s.
     * Never touches disk; evicted immediately on backgrounding, space switch, or Vault Lock!
     */
    val cdrBitmapCache = object : LruCache<String, Bitmap>(24 * 1024 * 1024) {
        override fun sizeOf(key: String, value: Bitmap): Int = value.allocationByteCount
    }

    private val _securityLockEvents = MutableSharedFlow<Unit>(extraBufferCapacity = 4)
    val securityLockEvents = _securityLockEvents.asSharedFlow()

    @Volatile
    private var backgroundedAtElapsedMs: Long = 0L

    override fun onCreate() {
        super<Application>.onCreate()
        // Load `libgapacities_android.so` & activate `PR_SET_DUMPABLE = 0` immediately
        GapacitiesNative.ensureLoaded()

        strongBoxKeyManager = StrongBoxKeyManager(this)
        isolatedCdrClient = IsolatedCdrClient(this)

        ProcessLifecycleOwner.get().lifecycle.addObserver(this)
    }

    override fun onStop(owner: LifecycleOwner) {
        backgroundedAtElapsedMs = SystemClock.elapsedRealtime()
        cdrBitmapCache.evictAll()

        appScope.launch(Dispatchers.IO) {
            isolatedCdrClient.killSandbox()
            var shouldScheduleSync = false
            runtimeMutex.withLock {
                runCatching {
                    GapacitiesNative.rpcObject("lockConfidentialSession")
                    val sync = GapacitiesNative.rpcObject("getSyncStatus")
                    if (sync.optBoolean("initialized", false) &&
                        sync.optLong("pendingOutboxOps", 0L) > 0L
                    ) {
                        shouldScheduleSync = true
                    }
                }
            }
            if (shouldScheduleSync) {
                VaultSyncWorker.enqueueConnectedSync(this@GapacitiesApp)
            }
            _securityLockEvents.tryEmit(Unit)
        }
    }

    override fun onStart(owner: LifecycleOwner) {
        val bgAt = backgroundedAtElapsedMs
        if (bgAt <= 0L) return
        val elapsedMs = SystemClock.elapsedRealtime() - bgAt
        backgroundedAtElapsedMs = 0L

        appScope.launch(Dispatchers.IO) {
            var lockedChanged = false
            runtimeMutex.withLock {
                runCatching {
                    val sec = GapacitiesNative.rpcObject("getSecurityStatus")
                    val autoMins = sec.optInt("autoLockMinutes", 15).coerceAtLeast(1)
                    if (!sec.optBoolean("isLocked", true) && elapsedMs >= autoMins * 60_000L) {
                        GapacitiesNative.rpcObject("lockVault")
                        SensitiveClipboardHelper.clearImmediatelyIfOwned(this@GapacitiesApp)
                        lockedChanged = true
                    }
                }
            }
            if (lockedChanged) {
                _securityLockEvents.tryEmit(Unit)
            }
        }
    }

    suspend fun purgeTransientVisualMemoryAndSandbox() {
        cdrBitmapCache.evictAll()
        isolatedCdrClient.killSandbox()
    }
}
