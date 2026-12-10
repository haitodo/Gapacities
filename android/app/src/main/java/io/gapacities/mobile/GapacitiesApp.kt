package io.gapacities.mobile

import android.app.Application
import android.graphics.Bitmap
import android.os.SystemClock
import android.util.LruCache
import androidx.lifecycle.DefaultLifecycleObserver
import androidx.lifecycle.LifecycleOwner
import androidx.lifecycle.ProcessLifecycleOwner
import io.gapacities.mobile.bridge.GapacitiesNative
import io.gapacities.mobile.data.GapacitiesParsers
import io.gapacities.mobile.security.IsolatedCdrClient
import io.gapacities.mobile.security.SensitiveClipboardHelper
import io.gapacities.mobile.security.StrongBoxKeyManager
import io.gapacities.mobile.sync.VaultSyncCoordinator
import io.gapacities.mobile.sync.VaultSyncWorker
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext

private const val VOICE_TYPING_ENABLED = "voice_typing_enabled"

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

    private val keyboardPreferences by lazy { getSharedPreferences("keyboard", MODE_PRIVATE) }
    private val _keyboardVoiceTypingEnabled by lazy {
        MutableStateFlow(keyboardPreferences.getBoolean(VOICE_TYPING_ENABLED, false))
    }
    internal val keyboardVoiceTypingEnabled by lazy { _keyboardVoiceTypingEnabled.asStateFlow() }

    internal fun setKeyboardVoiceTypingEnabled(enabled: Boolean) {
        keyboardPreferences.edit().putBoolean(VOICE_TYPING_ENABLED, enabled).apply()
        _keyboardVoiceTypingEnabled.value = enabled
    }

    val appScope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    val runtimeMutex = Mutex()
    internal val syncCoordinator = VaultSyncCoordinator(
        runtimeMutex = runtimeMutex,
        readStatus = {
            try {
                val security = GapacitiesNative.rpcObject("getSecurityStatus")
                if (security.optBoolean("isLocked", true) || security.optBoolean("recoveryMode", false)) {
                    null
                } else {
                    GapacitiesParsers.parseSyncStatus(GapacitiesNative.rpcObject("getSyncStatus"))
                }
            } catch (error: GapacitiesNative.NativeException) {
                // WorkManager can start the process before any activity has opened the vault.
                if (error.code == "VAULT_LOCKED") null else throw error
            }
        },
        syncNow = { GapacitiesParsers.parseSyncCycleReport(GapacitiesNative.rpcObject("syncNow")) },
    )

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

    private val _isForeground = MutableStateFlow(false)
    val isForeground = _isForeground.asStateFlow()
    private var foregroundRefreshJob: Job? = null
    private var backgroundTransitions = 0L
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
        _isForeground.value = false
        backgroundTransitions += 1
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
                        sync.isNull("quarantinedReason") &&
                        sync.optLong("pendingOutboxOps", 0L) > 0L
                    ) {
                        shouldScheduleSync = true
                    }
                }
            }
            _securityLockEvents.tryEmit(Unit)
            if (shouldScheduleSync) {
                try {
                    VaultSyncWorker.enqueueConnectedSync(this@GapacitiesApp)
                } catch (error: CancellationException) {
                    throw error
                } catch (_: Exception) {
                    // The next foreground session can still send pending edits.
                }
            }
        }
    }

    override fun onStart(owner: LifecycleOwner) {
        val bgAt = backgroundedAtElapsedMs
        if (bgAt <= 0L) {
            _isForeground.value = true
            return
        }
        val elapsedMs = SystemClock.elapsedRealtime() - bgAt
        backgroundedAtElapsedMs = 0L

        val transition = backgroundTransitions
        val previousRefresh = foregroundRefreshJob
        foregroundRefreshJob = appScope.launch {
            previousRefresh?.join()
            val lockedChanged = withContext(Dispatchers.IO) {
                runtimeMutex.withLock {
                    runCatching {
                        val sec = GapacitiesNative.rpcObject("getSecurityStatus")
                        val autoMins = sec.optInt("autoLockMinutes", 15).coerceAtLeast(1)
                        if (!sec.optBoolean("isLocked", true) && elapsedMs >= autoMins * 60_000L) {
                            GapacitiesNative.rpcObject("lockVault")
                            SensitiveClipboardHelper.clearImmediatelyIfOwned(this@GapacitiesApp)
                            true
                        } else false
                    }.getOrDefault(false)
                }
            }
            if (lockedChanged) {
                _securityLockEvents.tryEmit(Unit)
            }
            if (transition == backgroundTransitions) _isForeground.value = true
        }
    }

    suspend fun purgeTransientVisualMemoryAndSandbox() {
        cdrBitmapCache.evictAll()
        isolatedCdrClient.killSandbox()
    }
}
