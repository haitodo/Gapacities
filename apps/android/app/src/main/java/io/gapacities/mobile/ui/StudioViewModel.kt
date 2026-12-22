package io.gapacities.mobile.ui

import android.app.Application
import android.graphics.Bitmap
import android.net.Uri
import android.provider.OpenableColumns
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import io.gapacities.mobile.GapacitiesApp
import io.gapacities.mobile.bridge.GapacitiesNative
import io.gapacities.mobile.data.*
import io.gapacities.mobile.security.SensitiveClipboardHelper
import io.gapacities.mobile.sync.VaultSyncUpdate
import io.gapacities.mobile.ui.theme.StudioThemeMode
import io.gapacities.mobile.ui.theme.accentColorForStorage
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.flow.updateAndGet
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.time.LocalDate
import java.time.YearMonth
import java.util.UUID

enum class MobileTab {
    Objects,
    Home,
    Calendar,
    Tasks,
    SecuritySync,
    Trash,
}

enum class CalendarPanel { Note, Timeline, Created }

data class StudioUiState(
    val isBooting: Boolean = true,
    val isStrongBoxBacked: Boolean = false,
    val security: SecurityStatusUi? = null,
    val themeMode: StudioThemeMode = StudioThemeMode.DarkDimmed,
    val currentTab: MobileTab = MobileTab.Home,
    val showSpaceOverview: Boolean = false,

    val spaces: List<SpaceUi> = emptyList(),
    val activeSpace: SpaceUi? = null,
    val objectTypes: List<ObjectTypeUi> = emptyList(),
    val tags: List<TagUi> = emptyList(),
    val collections: List<CollectionUi> = emptyList(),
    val pinnedObjects: List<ObjectSummaryUi> = emptyList(),
    val recentObjects: List<ObjectSummaryUi> = emptyList(),
    val homeActivityRevision: Long = 0,
    val objectListFilter: ObjectListFilter? = null,
    val objectListRead: ObjectListRead? = null,

    val activeObject: ObjectDetailUi? = null,
    val objectBackstack: List<String> = emptyList(),
    val startQuickNote: Boolean = false,
    val quickNoteDraft: String = "",
    val activeObjectRevisions: List<ObjectRevisionUi> = emptyList(),
    val hydratingAssetIds: Set<String> = emptySet(),
    val renderedBitmapsVersion: Int = 0,

    val calendarYearMonth: String = YearMonth.now().toString(),
    val selectedDate: String = LocalDate.now().toString(),
    val calendarPanel: CalendarPanel = CalendarPanel.Note,
    val calendarRead: CalendarRead? = null,

    val taskFilter: TaskFilter = TaskFilter.Open,
    val tasks: List<TaskItemUi>? = null,
    val taskLoadFailed: Boolean = false,
    val openTaskCount: Int = 0,
    val trash: TrashState? = null,

    val showSpaceSwitcherSheet: Boolean = false,
    val showQuickCreateSheet: Boolean = false,
    val showSearchSheet: Boolean = false,
    val searchQuery: String = "",
    val searchHits: List<SearchHitUi> = emptyList(),
    val isSearching: Boolean = false,

    val syncStatus: SyncStatusUi? = null,
    val lastSyncReport: SyncCycleReportUi? = null,
    val generatedShamirShares: List<String> = emptyList(),
    val latestInviteCompactCode: String? = null,
    val latestPairingInviteJson: String? = null,
    val polledJoinCandidate: PolledJoinCandidateUi? = null,
    val latestJoinRequestJson: String? = null,
    val pendingJoinSasCode: String? = null,
    val pendingJoinRelaySubmitted: Boolean? = null,
    val pendingJoinRelayError: String? = null,
    val pendingJoinPskB64: String? = null,
    val pendingJoinEndpoint: String? = null,
    val vaultHealth: VaultHealthUi? = null,
    val cfMonitorConfig: CloudflareMonitorConfigUi? = null,
    val cfUsageReport: CloudflareUsageReportUi? = null,
    val isRefreshingCfUsage: Boolean = false,
    val scrollToCloudflareNonce: Int = 0,
    val isBusy: Boolean = false,
    val bannerMessage: String? = null,
)

private fun StudioUiState.recordObjectHistory(nextId: String): List<String> {
    val previousId = activeObject?.objectSummary?.id
    return if (previousId.isNullOrBlank() || previousId == nextId) objectBackstack
    else (objectBackstack + previousId).takeLast(24)
}

internal fun StudioUiState.editorSaveFailed(): Boolean =
    activeObject?.dailyNoteDraft?.saveFailed == true || activeObject?.bodySaveDraft?.saveFailed == true

class StudioViewModel(application: Application) : AndroidViewModel(application) {

    private val app: GapacitiesApp = application as GapacitiesApp
    private val _uiState = MutableStateFlow(StudioUiState())
    val uiState: StateFlow<StudioUiState> = _uiState.asStateFlow()

    private var runtimeOpenedOnce = false
    private var saveDebounceJob: Job? = null
    private var dailyNoteSaveJob: Job? = null
    private var dailyNoteOpenJob: Job? = null
    private var searchDebounceJob: Job? = null
    private var autoSyncDebounceJob: Job? = null
    private val quietSyncRequests = Channel<Unit>(Channel.CONFLATED)
    private var displayedSyncUpdate: VaultSyncUpdate? = null
    private var displayedSyncContentRevision = 0L
    private var displayedEditorSyncContentRevision = 0L
    private var pairingPollJob: Job? = null

    init {
        viewModelScope.launch {
            app.securityLockEvents.collect {
                refreshSecurityAndWorkspaceAfterLifecycle()
            }
        }
        viewModelScope.launch {
            for (request in quietSyncRequests) runQuietAutoSync()
        }
        viewModelScope.launch {
            app.isForeground.collectLatest { isForeground ->
                if (!isForeground) return@collectLatest
                scheduleForegroundAutoSync(500L)
                while (true) {
                    delay(30_000L)
                    quietSyncRequests.trySend(Unit)
                }
            }
        }
        viewModelScope.launch {
            val editorReady = _uiState.map {
                it.security?.isLocked == false &&
                    it.activeObject?.dailyNoteDraft == null && it.activeObject?.bodySaveDraft == null
            }.distinctUntilChanged()
            app.syncCoordinator.updates
                .combine(app.isForeground) { update, isForeground -> update.takeIf { isForeground } }
                .combine(editorReady) { update, _ -> update }
                .filterNotNull()
                .collect { applySyncUpdate(it) }
        }
        bootOrUnlockHardwareVault()
    }

    private fun vaultDirectoryPath(): String {
        val dir = File(app.noBackupFilesDir, "vault-v2")
        if (!dir.exists()) dir.mkdirs()
        return dir.absolutePath
    }

    fun clearBanner() {
        _uiState.update { it.copy(bannerMessage = null) }
    }

    fun setThemeMode(mode: StudioThemeMode) {
        _uiState.update { it.copy(themeMode = mode) }
    }

    fun toggleTheme() {
        _uiState.update {
            val mode = when (it.themeMode) {
                StudioThemeMode.Light -> StudioThemeMode.Dark
                StudioThemeMode.LightDimmed -> StudioThemeMode.DarkDimmed
                StudioThemeMode.DarkDimmed -> StudioThemeMode.LightDimmed
                StudioThemeMode.Dark -> StudioThemeMode.Light
            }
            it.copy(themeMode = mode)
        }
    }

    fun selectTab(tab: MobileTab) {
        dailyNoteOpenJob?.cancel()
        if (dailyNoteSaveJob?.isActive == true || saveDebounceJob?.isActive == true) {
            viewModelScope.launch {
                dailyNoteSaveJob?.join()
                saveDebounceJob?.join()
                if (!_uiState.value.editorSaveFailed()) selectTab(tab)
            }
            return
        }
        if (_uiState.value.editorSaveFailed()) return
        _uiState.update {
            it.copy(
                currentTab = tab, showSpaceOverview = false, activeObject = null,
                activeObjectRevisions = emptyList(), objectBackstack = emptyList(),
                startQuickNote = false, quickNoteDraft = "",
                objectListFilter = null, objectListRead = null,
                tasks = it.tasks.takeIf { tab == MobileTab.Tasks },
                taskLoadFailed = false,
            )
        }
        when (tab) {
            MobileTab.Calendar -> loadCalendarForSelectedDate(_uiState.value.selectedDate)
            MobileTab.Tasks -> reloadTasks()
            MobileTab.SecuritySync -> {
                refreshSyncAndHealth()
                ensurePairingRendezvousPolling()
            }
            MobileTab.Objects, MobileTab.Home -> refreshHomeQuietly()
            MobileTab.Trash -> loadTrashPage(more = false)
        }
    }

    fun openObjectList() {
        val state = _uiState.value
        when {
            state.showSpaceOverview -> returnFromSpaceOverview()
            state.activeObject != null -> {
                _uiState.update {
                    it.copy(showSpaceOverview = true, objectListFilter = null, objectListRead = null)
                }
                refreshHomeQuietly()
            }
            state.currentTab != MobileTab.Objects -> selectTab(MobileTab.Objects)
            state.objectListFilter != null -> setObjectListFilter(null)
        }
    }

    fun returnFromSpaceOverview() {
        _uiState.update { it.copy(showSpaceOverview = false, objectListFilter = null, objectListRead = null) }
    }

    fun setSpaceSwitcherVisible(visible: Boolean) {
        _uiState.update { it.copy(showSpaceSwitcherSheet = visible) }
    }

    fun setQuickCreateVisible(visible: Boolean) {
        _uiState.update { it.copy(showQuickCreateSheet = visible) }
    }

    fun setSearchVisible(visible: Boolean) {
        if (!visible) searchDebounceJob?.cancel()
        _uiState.update {
            it.copy(
                showSearchSheet = visible,
                searchQuery = if (visible) it.searchQuery else "",
                searchHits = if (visible) it.searchHits else emptyList(),
                isSearching = visible && it.isSearching,
            )
        }
    }

    fun getCachedCdrBitmap(assetId: String): Bitmap? = app.cdrBitmapCache.get(assetId)

    // =========================================================================
    // 1. Hardware Vault Boot, Lock, StrongBox 2FA & Biometric Step-Up
    // =========================================================================

    fun bootOrUnlockHardwareVault() {
        viewModelScope.launch {
            _uiState.update { it.copy(isBooting = true) }
            try {
                withContext(Dispatchers.IO) {
                    app.runtimeMutex.withLock {
                        val unsealed = app.strongBoxKeyManager.getOrMintVaultHardwareSecret()
                        try {
                            _uiState.update { s ->
                                s.copy(isStrongBoxBacked = unsealed.isStrongBoxBacked)
                            }
                            if (!runtimeOpenedOnce) {
                                val raw = GapacitiesNative.nativeOpenOrCreateHardwareVault(
                                    vaultDir = vaultDirectoryPath(),
                                    hardwareSecret = unsealed.secret32,
                                    wrappedHwBlobB64 = unsealed.wrappedBlobB64,
                                    unlockConfidentialInitially = false,
                                )
                                val sec = GapacitiesParsers.parseSecurityStatus(
                                    GapacitiesNative.parseEnvelopeObject(raw)
                                )
                                runtimeOpenedOnce = true
                                _uiState.update { it.copy(security = sec) }
                            } else {
                                val sec = GapacitiesParsers.parseSecurityStatus(
                                    GapacitiesNative.rpcObject("getSecurityStatus")
                                )
                                if (sec.isLocked && sec.protectionMode == "hardware") {
                                    val raw = GapacitiesNative.nativeUnlockWithHardwareSecret(
                                        hardwareSecret = unsealed.secret32,
                                        unlockConfidential = false,
                                    )
                                    val unlocked = GapacitiesParsers.parseSecurityStatus(
                                        GapacitiesNative.parseEnvelopeObject(raw)
                                    )
                                    _uiState.update { it.copy(security = unlocked) }
                                } else {
                                    _uiState.update { it.copy(security = sec) }
                                }
                            }
                        } finally {
                            unsealed.zeroize()
                        }
                        loadBootstrapLocked(spaceId = _uiState.value.activeSpace?.id)
                    }
                }
                scheduleForegroundAutoSync(600L)
                if (_uiState.value.syncStatus?.hasPendingJoin == true) {
                    ensurePairingRendezvousPolling()
                }
            } catch (t: Throwable) {
                _uiState.update {
                    it.copy(bannerMessage = "Vault起動エラー: ${t.message ?: "不明なエラー"}")
                }
            } finally {
                _uiState.update { it.copy(isBooting = false) }
            }
        }
    }

    fun unlockHardwareTwoFactor(passphrase: String) {
        if (passphrase.isBlank()) return
        viewModelScope.launch {
            _uiState.update { it.copy(isBusy = true) }
            try {
                withContext(Dispatchers.IO) {
                    app.runtimeMutex.withLock {
                        val unsealed = app.strongBoxKeyManager.getOrMintVaultHardwareSecret()
                        try {
                            val raw = GapacitiesNative.nativeUnlockHardwareTwoFactor(
                                passphrase = passphrase,
                                hardwareSecret = unsealed.secret32,
                            )
                            val sec = GapacitiesParsers.parseSecurityStatus(
                                GapacitiesNative.parseEnvelopeObject(raw)
                            )
                            _uiState.update { it.copy(security = sec, bannerMessage = null) }
                        } finally {
                            unsealed.zeroize()
                        }
                        loadBootstrapLocked(spaceId = _uiState.value.activeSpace?.id)
                    }
                }
                scheduleForegroundAutoSync(600L)
                if (_uiState.value.syncStatus?.hasPendingJoin == true) {
                    ensurePairingRendezvousPolling()
                }
            } catch (t: Throwable) {
                _uiState.update { it.copy(bannerMessage = "2要素解錠に失敗しました: ${t.message}") }
            } finally {
                _uiState.update { it.copy(isBusy = false) }
            }
        }
    }

    fun enableHardwareTwoFactor(passphrase: String, autoLockMinutes: Int) {
        viewModelScope.launch {
            _uiState.update { it.copy(isBusy = true) }
            try {
                withContext(Dispatchers.IO) {
                    app.runtimeMutex.withLock {
                        val unsealed = app.strongBoxKeyManager.getOrMintVaultHardwareSecret()
                        try {
                            val raw = GapacitiesNative.nativeEnableHardwareTwoFactor(
                                passphrase = passphrase,
                                hardwareSecret = unsealed.secret32,
                                wrappedHwBlobB64 = unsealed.wrappedBlobB64,
                                autoLockMinutes = autoLockMinutes,
                            )
                            val sec = GapacitiesParsers.parseSecurityStatus(
                                GapacitiesNative.parseEnvelopeObject(raw)
                            )
                            _uiState.update {
                                it.copy(
                                    security = sec,
                                    bannerMessage = "ハードウェア2要素保護（StrongBox × Argon2id）を有効化しました。",
                                )
                            }
                        } finally {
                            unsealed.zeroize()
                        }
                    }
                }
            } catch (t: Throwable) {
                _uiState.update { it.copy(bannerMessage = "2要素保護の設定に失敗: ${t.message}") }
            } finally {
                _uiState.update { it.copy(isBusy = false) }
            }
        }
    }

    /**
     * Invoked ONLY after `BiometricPrompt.CryptoObject` cryptographic authentication succeeds in KeyMint!
     */
    fun onBiometricStepUpAuthenticated() {
        viewModelScope.launch {
            try {
                withContext(Dispatchers.IO) {
                    app.runtimeMutex.withLock {
                        val sec = GapacitiesParsers.parseSecurityStatus(
                            GapacitiesNative.rpcObject("unlockConfidentialSession")
                        )
                        _uiState.update {
                            it.copy(security = sec, tasks = null, taskLoadFailed = false).dropObjectListReadOutsideScope()
                        }

                        loadBootstrapLocked(spaceId = _uiState.value.activeSpace?.id)
                        val active = _uiState.value.activeObject
                        active?.takeIf { it.bodySaveDraft == null }?.objectSummary?.id?.takeIf(String::isNotBlank)?.let { oid ->
                            val detail = GapacitiesParsers.parseObjectDetail(
                                GapacitiesNative.rpcObject(
                                    "getObjectDetail",
                                    JSONObject().put("objectId", oid)
                                )
                            )
                            _uiState.update { if (it.activeObject === active) it.copy(activeObject = detail) else it }
                        }
                    }
                }
                scheduleForegroundAutoSync(0L)
                _uiState.update { it.copy(bannerMessage = "機密セッションを生体認証で解錠しました。") }
            } catch (t: Throwable) {
                _uiState.update { it.copy(bannerMessage = "機密セッション解錠エラー: ${t.message}") }
            }
        }
    }

    fun lockConfidentialSessionNow() {
        viewModelScope.launch {
            app.purgeTransientVisualMemoryAndSandbox()
            withContext(Dispatchers.IO) {
                app.runtimeMutex.withLock {
                    val sec = GapacitiesParsers.parseSecurityStatus(
                        GapacitiesNative.rpcObject("lockConfidentialSession")
                    )
                    val dropActive = _uiState.value.activeObject?.objectSummary?.isConfidential == true
                    _uiState.update {
                        it.copy(
                            security = sec,
                            activeObject = if (dropActive) null else it.activeObject,
                            pinnedObjects = it.pinnedObjects.filterNot { pinned -> pinned.isConfidential },
                            tasks = null,
                            taskLoadFailed = false,
                            renderedBitmapsVersion = it.renderedBitmapsVersion + 1,
                        ).dropCalendarReadOutsideScope().dropObjectListReadOutsideScope().dropTrashOutsideScope()
                    }
                    loadBootstrapLocked(spaceId = _uiState.value.activeSpace?.id)
                }
            }
        }
    }

    fun lockFullVaultNow() {
        dailyNoteOpenJob?.cancel()
        dailyNoteSaveJob?.cancel()
        viewModelScope.launch {
            saveDebounceJob?.cancel()
            app.purgeTransientVisualMemoryAndSandbox()
            SensitiveClipboardHelper.clearImmediatelyIfOwned(app)
            withContext(Dispatchers.IO) {
                app.runtimeMutex.withLock {
                    val sec = GapacitiesParsers.parseSecurityStatus(
                        GapacitiesNative.rpcObject("lockVault")
                    )
                    _uiState.update {
                        it.copy(
                            security = sec,
                            activeObject = null,
                            activeObjectRevisions = emptyList(),
                            objectBackstack = emptyList(),
                            showSpaceOverview = false,
                            startQuickNote = false,
                            quickNoteDraft = "",
                            pinnedObjects = emptyList(),
                            recentObjects = emptyList(),
                            objectListFilter = null,
                            objectListRead = null,
                            tasks = null,
                            taskLoadFailed = false,
                            searchHits = emptyList(),
                            calendarRead = null,
                            trash = null,
                            renderedBitmapsVersion = it.renderedBitmapsVersion + 1,
                        )
                    }
                }
            }
        }
    }

    private fun refreshSecurityAndWorkspaceAfterLifecycle() {
        viewModelScope.launch {
            withContext(Dispatchers.IO) {
                app.runtimeMutex.withLock {
                    runCatching {
                        val sec = GapacitiesParsers.parseSecurityStatus(
                            GapacitiesNative.rpcObject("getSecurityStatus")
                        )
                        val dropConf = sec.confidentialLocked &&
                            _uiState.value.activeObject?.objectSummary?.isConfidential == true
                        _uiState.update {
                            val next = if (sec.isLocked || dropConf) {
                                it.copy(
                                    security = sec, activeObject = null, activeObjectRevisions = emptyList(),
                                    objectBackstack = emptyList(), startQuickNote = false, quickNoteDraft = "",
                                )
                            } else {
                                it.copy(security = sec)
                            }
                            val tasksInScope = !sec.isLocked && it.security?.confidentialLocked == sec.confidentialLocked
                            next.copy(
                                pinnedObjects = if (sec.confidentialLocked) {
                                    next.pinnedObjects.filterNot { pinned -> pinned.isConfidential }
                                } else next.pinnedObjects,
                                tasks = it.tasks.takeIf { tasksInScope },
                                taskLoadFailed = tasksInScope && it.taskLoadFailed,
                            ).dropCalendarReadOutsideScope().dropObjectListReadOutsideScope().dropTrashOutsideScope()
                        }
                        if (!sec.isLocked) {
                            loadBootstrapLocked(spaceId = _uiState.value.activeSpace?.id)
                        }
                    }
                }
            }
            if (_uiState.value.security?.isLocked == false) {
                scheduleForegroundAutoSync(500L)
                if (_uiState.value.syncStatus?.hasPendingJoin == true) {
                    ensurePairingRendezvousPolling()
                }
            }
        }
    }

    private fun loadBootstrapLocked(spaceId: String?) {
        val params = JSONObject().apply {
            if (!spaceId.isNullOrBlank()) put("spaceId", spaceId)
        }
        val payload = try {
            try {
                GapacitiesNative.rpcObject("bootWorkspace", params)
            } catch (error: GapacitiesNative.NativeException) {
                if (error.code != "NOT_FOUND" || !params.has("spaceId")) throw error
                GapacitiesNative.rpcObject("bootWorkspace")
            }
        } catch (error: GapacitiesNative.NativeException) {
            if (error.code != "NOT_FOUND") throw error
            val sync = GapacitiesParsers.parseSyncStatus(GapacitiesNative.rpcObject("getSyncStatus"))
            if (sync.initialized || !sync.hasPendingJoin) throw error
            // An interrupted initial sync can have cleared the starter space before receiving its replacement.
            _uiState.update {
                it.copy(syncStatus = sync, pendingJoinSasCode = sync.pendingJoinSas ?: it.pendingJoinSasCode)
            }
            return
        }
        val sec = GapacitiesParsers.parseSecurityStatus(payload.getJSONObject("security"))
        val bootJson = payload.optJSONObject("bootstrap")
        if (sec.isLocked || bootJson == null) {
            _uiState.update {
                it.copy(
                    security = sec, calendarRead = null, objectListFilter = null, objectListRead = null, trash = null,
                    tasks = null, taskLoadFailed = false,
                )
            }
            return
        }
        val boot = GapacitiesParsers.parseSpaceBootstrap(bootJson)
        val onlyOpen = _uiState.value.currentTab != MobileTab.Tasks
        val tasks = readTasksLocked(boot.activeSpace.id, onlyOpen)
        val openTaskCount = tasks.count { !it.completed }
        val sync = runCatching {
            GapacitiesParsers.parseSyncStatus(GapacitiesNative.rpcObject("getSyncStatus"))
        }.getOrNull()
        val cfCfg = runCatching {
            GapacitiesParsers.parseCloudflareMonitorConfig(
                GapacitiesNative.rpcObject("getCloudflareMonitorConfig")
            )
        }.getOrNull()
        val cfRep = runCatching {
            GapacitiesParsers.parseCloudflareUsageReport(
                GapacitiesNative.rpcObject("getCachedCloudflareUsageReport")
            )
        }.getOrNull()

        val refreshed = _uiState.updateAndGet {
            val listFilter = it.objectListFilter?.takeIf { filter ->
                it.activeSpace?.id == boot.activeSpace.id && filter.isAvailable(boot.objectTypes, boot.collections)
            }
            val next = it.copy(
                security = sec,
                spaces = boot.spaces,
                activeSpace = boot.activeSpace,
                objectTypes = boot.objectTypes,
                tags = boot.tags,
                collections = boot.collections,
                pinnedObjects = boot.pinnedObjects,
                recentObjects = boot.recentObjects,
                homeActivityRevision = it.homeActivityRevision + 1,
                objectListFilter = listFilter,
                openTaskCount = openTaskCount,
                tasks = if (!onlyOpen && it.currentTab == MobileTab.Tasks) tasks else null,
                taskLoadFailed = false,
                syncStatus = sync ?: it.syncStatus,
                cfMonitorConfig = cfCfg ?: it.cfMonitorConfig,
                cfUsageReport = cfRep ?: it.cfUsageReport,
                pendingJoinSasCode = when {
                    sync?.initialized == true -> null
                    !sync?.pendingJoinSas.isNullOrBlank() -> sync?.pendingJoinSas
                    else -> it.pendingJoinSasCode
                },
            ).dropCalendarReadOutsideScope().dropObjectListReadOutsideScope().dropTrashOutsideScope()
            next.startObjectListRead(next.currentObjectListRead?.requestedIndex ?: 0)
        }
        refreshed.currentObjectListRead?.let(::loadObjectPageLocked)
    }

    // =========================================================================
    // 2. Spaces, Object Lists, Quick Create & Triple-FTS5 Search
    // =========================================================================

    private fun refreshHomeQuietly() {
        viewModelScope.launch(Dispatchers.IO) {
            app.runtimeMutex.withLock {
                runCatching { loadBootstrapLocked(_uiState.value.activeSpace?.id) }
            }
        }
    }

    internal suspend fun loadHomeDashboard(spaceId: String, today: LocalDate): HomeDashboard =
        withContext(Dispatchers.IO) {
            app.runtimeMutex.withLock {
                HomeDashboard.parse(GapacitiesNative.rpcObject(
                    "getHomeActivity",
                    JSONObject().put("spaceId", spaceId).put("today", today.toString()),
                ))
            }
        }

    fun openActivityDay(date: LocalDate, showCreated: Boolean) {
        _uiState.update {
            it.copy(
                selectedDate = date.toString(),
                calendarYearMonth = YearMonth.from(date).toString(),
                calendarPanel = if (showCreated) CalendarPanel.Created else CalendarPanel.Note,
            )
        }
        selectTab(MobileTab.Calendar)
    }

    fun selectCalendarPanel(panel: CalendarPanel) {
        _uiState.update { it.copy(calendarPanel = panel) }
    }

    fun switchSpace(spaceId: String) {
        if (_uiState.value.activeSpace?.id == spaceId) {
            setSpaceSwitcherVisible(false)
            return
        }
        dailyNoteOpenJob?.cancel()
        viewModelScope.launch {
            dailyNoteSaveJob?.join()
            saveDebounceJob?.join()
            if (_uiState.value.editorSaveFailed()) return@launch
            app.purgeTransientVisualMemoryAndSandbox()
            _uiState.update {
                it.copy(
                    showSpaceSwitcherSheet = false,
                    currentTab = MobileTab.Home,
                    showSpaceOverview = false,
                    activeObject = null,
                    activeObjectRevisions = emptyList(),
                    objectBackstack = emptyList(),
                    startQuickNote = false,
                    quickNoteDraft = "",
                    objectListFilter = null,
                    objectListRead = null,
                    tasks = null,
                    taskLoadFailed = false,
                )
            }
            withContext(Dispatchers.IO) {
                app.runtimeMutex.withLock {
                    runCatching { loadBootstrapLocked(spaceId) }
                }
            }
        }
    }

    fun createNewSpace(name: String, icon: String, color: String) {
        if (name.isBlank()) return
        dailyNoteOpenJob?.cancel()
        viewModelScope.launch {
            dailyNoteSaveJob?.join()
            saveDebounceJob?.join()
            if (_uiState.value.editorSaveFailed()) return@launch
            withContext(Dispatchers.IO) {
                app.runtimeMutex.withLock {
                    runCatching {
                        val sp = GapacitiesParsers.parseSpace(
                            GapacitiesNative.rpcObject(
                                "createSpace",
                                JSONObject()
                                    .put("name", name.trim())
                                    .put("icon", icon.ifBlank { "🌌" })
                                    .put("color", accentColorForStorage(color))
                                    .put("description", "")
                            )
                        )
                        selectTab(MobileTab.Home)
                        loadBootstrapLocked(sp.id)
                    }.onFailure { e ->
                        _uiState.update { it.copy(bannerMessage = "スペース作成失敗: ${e.message}") }
                    }
                }
            }
            _uiState.update { it.copy(showSpaceSwitcherSheet = false) }
            scheduleForegroundAutoSync()
        }
    }

    fun setObjectListFilter(filter: ObjectListFilter?) {
        if (filter == null) {
            _uiState.update { it.copy(objectListFilter = null, objectListRead = null) }
            return
        }
        requestObjectListRead { state ->
            if (state.activeSpace == null || state.security?.isLocked != false ||
                !filter.isAvailable(state.objectTypes, state.collections)
            ) {
                state
            } else {
                state.copy(objectListFilter = filter, objectListRead = null).startObjectListRead(0)
            }
        }
    }

    fun moveObjectPage(direction: Int) {
        requestObjectListRead { it.moveObjectListPage(direction) }
    }

    fun retryObjectPage() {
        requestObjectListRead { state ->
            val read = state.currentObjectListRead
            if (read?.status == ObjectListLoadStatus.Failed) state.startObjectListRead(read.requestedIndex) else state
        }
    }

    private fun requestObjectListRead(update: (StudioUiState) -> StudioUiState) {
        val previous = _uiState.value.currentObjectListRead
        val started = _uiState.updateAndGet(update).currentObjectListRead ?: return
        if (started === previous || started.status != ObjectListLoadStatus.Loading) return
        viewModelScope.launch(Dispatchers.IO) {
            app.runtimeMutex.withLock { loadObjectPageLocked(started) }
        }
    }

    private fun loadObjectPageLocked(started: ObjectListRead) {
        if (_uiState.value.currentObjectListRead !== started) return
        try {
            val params = JSONObject()
                .put("spaceId", started.spaceId)
                .put("includeDeleted", false)
                .put("sortBy", "updated_at")
                .put("sortDir", "desc")
                .put("limit", OBJECT_PAGE_SIZE + 1)
            when (val filter = started.filter) {
                ObjectListFilter.All -> Unit
                ObjectListFilter.Pinned -> params.put("pinnedOnly", true)
                is ObjectListFilter.Type -> params.put("typeId", filter.id)
                is ObjectListFilter.Collection -> params.put("collectionId", filter.id)
            }
            val page = loadObjectListPage(started.requestedIndex) { index ->
                val rows = GapacitiesNative.rpcArray("listObjects", params.put("offset", index.toLong() * OBJECT_PAGE_SIZE))
                GapacitiesParsers.parseObjectSummaryList(rows)
            }
            _uiState.update { it.finishObjectListRead(started, page) }
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            _uiState.update { it.failObjectListRead(started) }
        }
    }

    fun quickCreateObject(typeId: String? = null, initialTitle: String = "") {
        val st = _uiState.value
        val sid = st.activeSpace?.id ?: return
        val chosenType = st.objectTypes.firstOrNull { it.id == typeId }
            ?: st.objectTypes.firstOrNull { it.slug == "page" }
            ?: st.objectTypes.firstOrNull()
            ?: return

        dailyNoteOpenJob?.cancel()
        viewModelScope.launch {
            _uiState.update { it.copy(showQuickCreateSheet = false) }
            if (chosenType.slug == "daily_note") {
                openTodayDailyNote()
                return@launch
            }
            dailyNoteSaveJob?.join()
            saveDebounceJob?.join()
            if (_uiState.value.editorSaveFailed()) return@launch
            withContext(Dispatchers.IO) {
                app.runtimeMutex.withLock {
                    runCatching {
                        val created = GapacitiesParsers.parseObjectDetail(
                            GapacitiesNative.rpcObject(
                                "createObject",
                                JSONObject()
                                    .put("spaceId", sid)
                                    .put("typeId", chosenType.id)
                                    .put("title", initialTitle)
                                    .put(
                                        "initialBlocks",
                                        JSONArray().put(
                                            JSONObject()
                                                .put("blockType", "paragraph")
                                                .put("content", "")
                                                .put("props", JSONObject())
                                        )
                                    )
                            )
                        )
                        loadBootstrapLocked(sid)
                        _uiState.update {
                            if (it.activeObject?.bodySaveDraft != null) return@update it
                            it.copy(
                                activeObject = created, activeObjectRevisions = emptyList(),
                                objectBackstack = it.recordObjectHistory(created.objectSummary.id),
                                showSpaceOverview = false, startQuickNote = false, quickNoteDraft = "",
                            )
                        }
                    }.onFailure { e ->
                        _uiState.update { it.copy(bannerMessage = "オブジェクト作成エラー: ${e.message}") }
                    }
                }
            }
            scheduleForegroundAutoSync()
        }
    }

    fun updateSearchQuery(query: String) {
        val sid = _uiState.value.activeSpace?.id ?: return
        searchDebounceJob?.cancel()
        _uiState.update {
            it.copy(searchQuery = query, searchHits = emptyList(), isSearching = query.isNotBlank())
        }
        if (query.isBlank()) return
        searchDebounceJob = viewModelScope.launch {
            delay(140L)
            withContext(Dispatchers.IO) {
                app.runtimeMutex.withLock {
                    val result = runCatching {
                        GapacitiesParsers.parseSearchHits(
                            GapacitiesNative.rpcArray(
                                "searchObjects",
                                JSONObject()
                                    .put("spaceId", sid)
                                    .put("query", query.trim())
                                    .put("limit", 40)
                            )
                        )
                    }
                    _uiState.update {
                        if (it.showSearchSheet && it.activeSpace?.id == sid && it.searchQuery == query) {
                            it.copy(
                                searchHits = result.getOrDefault(emptyList()),
                                isSearching = false,
                                bannerMessage = if (result.isFailure) "検索できませんでした" else it.bannerMessage,
                            )
                        } else it
                    }
                }
            }
        }
    }

    // =========================================================================
    // 3. Object Studio Editor, Blocks, Tags, Revisions & Conflict Recovery
    // =========================================================================

    fun openObject(objectId: String) {
        openObject(objectId, fromHistory = false)
    }

    private fun openObject(objectId: String, fromHistory: Boolean) {
        dailyNoteOpenJob?.cancel()
        setSearchVisible(false)
        viewModelScope.launch {
            dailyNoteSaveJob?.join()
            saveDebounceJob?.join()
            if (_uiState.value.editorSaveFailed()) return@launch
            withContext(Dispatchers.IO) {
                app.runtimeMutex.withLock {
                    runCatching {
                        val detail = GapacitiesParsers.parseObjectDetail(
                            GapacitiesNative.rpcObject(
                                "getObjectDetail",
                                JSONObject().put("objectId", objectId)
                            )
                        )
                        val revs = if (detail.hasConflictBackups) {
                            GapacitiesParsers.parseRevisions(
                                GapacitiesNative.rpcArray(
                                    "listObjectRevisions",
                                    JSONObject().put("objectId", objectId)
                                )
                            )
                        } else {
                            emptyList()
                        }
                        _uiState.update {
                            if (it.activeObject?.bodySaveDraft != null) return@update it
                            it.copy(
                                activeObject = detail,
                                activeObjectRevisions = revs,
                                objectBackstack = if (fromHistory) {
                                    if (it.objectBackstack.lastOrNull() == objectId) it.objectBackstack.dropLast(1)
                                    else it.objectBackstack
                                } else {
                                    it.recordObjectHistory(objectId)
                                },
                                showSpaceOverview = false,
                                startQuickNote = false,
                                quickNoteDraft = "",
                            )
                        }
                    }.onFailure { e ->
                        _uiState.update {
                            val backstack = if (fromHistory && it.objectBackstack.lastOrNull() == objectId) {
                                it.objectBackstack.dropLast(1)
                            } else it.objectBackstack
                            it.copy(
                                objectBackstack = backstack,
                                bannerMessage = "オブジェクトを開けません（機密ロック中の可能性）: ${e.message}",
                            )
                        }
                    }
                }
            }
        }
    }

    fun closeActiveObject() {
        dailyNoteOpenJob?.cancel()
        if (dailyNoteSaveJob?.isActive == true || saveDebounceJob?.isActive == true) {
            viewModelScope.launch {
                dailyNoteSaveJob?.join()
                saveDebounceJob?.join()
                if (!_uiState.value.editorSaveFailed()) closeActiveObject()
            }
            return
        }
        if (_uiState.value.editorSaveFailed()) return
        val previousId = _uiState.value.objectBackstack.lastOrNull()
        if (previousId != null) {
            openObject(previousId, fromHistory = true)
            return
        }
        _uiState.update {
            it.copy(activeObject = null, activeObjectRevisions = emptyList(), startQuickNote = false, quickNoteDraft = "")
        }
        viewModelScope.launch {
            refreshHomeQuietly()
            val state = _uiState.value
            if (state.currentTab == MobileTab.Calendar) {
                loadCalendarForSelectedDate(state.selectedDate)
            }
        }
    }

    fun updateActiveObjectMetaDraft(
        title: String? = null,
        subtitle: String? = null,
        pinned: Boolean? = null,
        coverColor: String? = null,
        tagIds: List<String>? = null,
        propertyPatch: Pair<String, Any?>? = null,
    ) {
        val current = _uiState.value.activeObject ?: return
        val sum = current.objectSummary
        val propsJson = runCatching { JSONObject(sum.rawPropertiesJson) }.getOrElse { JSONObject() }
        val fieldValue = propertyPatch?.second
        val clearProperty = fieldValue == null || fieldValue.toString().isEmpty() ||
            (current.dailyNoteDraft != null && fieldValue.toString().isBlank())
        if (propertyPatch != null) {
            val key = propertyPatch.first
            if (clearProperty) {
                propsJson.remove(key)
            } else {
                propsJson.put(key, fieldValue)
            }
        }

        val nextSummary = sum.copy(
            title = title ?: sum.title,
            subtitle = subtitle ?: sum.subtitle,
            pinned = pinned ?: sum.pinned,
            coverColor = coverColor ?: sum.coverColor,
            tagIds = tagIds ?: sum.tagIds,
            rawPropertiesJson = propsJson.toString(),
            propertiesMap = sum.propertiesMap.toMutableMap().apply {
                if (propertyPatch != null) {
                    val key = propertyPatch.first
                    if (clearProperty) remove(key) else put(key, fieldValue.toString())
                }
            },
        )
        _uiState.update { it.copy(activeObject = current.copy(objectSummary = nextSummary)) }
        if (current.dailyNoteDraft != null) {
            scheduleDailyNoteDraftSave(immediate = title == null && subtitle == null)
            return
        }

        viewModelScope.launch(Dispatchers.IO) {
            app.runtimeMutex.withLock {
                runCatching {
                    val req = JSONObject().put("id", sum.id)
                    title?.let { req.put("title", it) }
                    subtitle?.let { req.put("subtitle", it) }
                    pinned?.let { req.put("pinned", it) }
                    coverColor?.let { req.put("coverColor", it) }
                    if (tagIds != null) {
                        val arr = JSONArray()
                        tagIds.forEach(arr::put)
                        req.put("tagIds", arr)
                    }
                    if (propertyPatch != null) {
                        req.put("properties", propsJson)
                    }
                    val updated = GapacitiesParsers.parseObjectDetail(
                        GapacitiesNative.rpcObject("updateObjectMeta", req)
                    )
                    _uiState.update { st ->
                        val active = st.activeObject
                        if (active != null && active.objectSummary.id == updated.objectSummary.id) {
                            st.copy(
                                activeObject = active.copy(
                                    objectSummary = active.objectSummary.copy(
                                        revision = updated.objectSummary.revision,
                                        pinned = updated.objectSummary.pinned,
                                        tagIds = updated.objectSummary.tagIds,
                                    )
                                )
                            )
                        } else st
                    }
                }
            }
            scheduleForegroundAutoSync()
        }
    }

    fun updateActiveBlocks(edit: (List<BlockUi>) -> List<BlockUi>, immediate: Boolean = false): Boolean {
        var submitted: ObjectDetailUi? = null
        _uiState.update { state ->
            submitted = null
            val active = state.activeObject ?: return@update state
            val next = edit(active.blocks)
            if (next == active.blocks) return@update state
            val updated = active.copy(blocks = next.map { block ->
                if (block.id.isBlank()) block.copy(id = UUID.randomUUID().toString()) else block
            }, bodySaveDraft = if (active.dailyNoteDraft == null) {
                active.bodySaveDraft ?: BodySaveDraftUi(active.blocks)
            } else null)
            submitted = updated
            state.copy(activeObject = updated)
        }
        val changed = submitted ?: return false
        if (changed.dailyNoteDraft != null) {
            scheduleDailyNoteDraftSave(immediate)
            return true
        }
        scheduleBodySave(changed, immediate)
        return true
    }

    private fun scheduleBodySave(changed: ObjectDetailUi, immediate: Boolean) {
        val oid = changed.objectSummary.id
        val observed = requireNotNull(changed.bodySaveDraft)

        saveDebounceJob?.cancel()
        saveDebounceJob = viewModelScope.launch {
            if (!immediate) delay(320L)
            withContext(Dispatchers.IO) {
                app.runtimeMutex.withLock {
                    ensureActive()
                    runCatching {
                        val active = _uiState.value.activeObject?.takeIf { it.objectSummary.id == oid }
                        val baseline = active?.bodySaveDraft?.baseBlocks ?: observed.baseBlocks
                        val request = JSONObject().put("objectId", oid)
                        val latest = GapacitiesParsers.parseObjectDetail(GapacitiesNative.rpcObject("getObjectDetail", request))
                        check(!latest.objectSummary.isDeleted && latest.objectSummary.isConfidential == changed.objectSummary.isConfidential) {
                            "このオブジェクトの状態が変更されました。"
                        }
                        check(!dailyNoteDraftHasBlockConflict(baseline, latest.blocks, changed.blocks)) {
                            "別の端末で本文が更新されました。"
                        }
                        ensureActive()
                        val saved = GapacitiesParsers.parseObjectDetail(
                            GapacitiesNative.rpcObject(
                                "saveObjectBlocks",
                                request.put("expectedRevision", latest.objectSummary.revision)
                                    .put("blocks", changed.blocks.toBlockInputs())
                            )
                        )
                        _uiState.update { st ->
                            val cur = st.activeObject
                            if (cur != null && cur.objectSummary.id == oid) {
                                val newerEdit = cur.blocks != changed.blocks
                                st.copy(
                                    activeObject = if (!newerEdit) saved else saved.copy(
                                        blocks = cur.blocks,
                                        assetRefs = cur.assetRefs + saved.assetRefs,
                                        bodySaveDraft = BodySaveDraftUi(saved.blocks),
                                    ),
                                    bannerMessage = st.bannerMessage?.takeUnless { it.startsWith("ブロック保存エラー:") },
                                )
                            } else st
                        }
                    }.onFailure { e ->
                        if (e is CancellationException) throw e
                        _uiState.update { st ->
                            val active = st.activeObject?.takeIf { it.objectSummary.id == oid } ?: return@update st
                            val draft = active.bodySaveDraft ?: return@update st
                            st.copy(
                                activeObject = active.copy(bodySaveDraft = draft.copy(saveFailed = true)),
                                bannerMessage = "ブロック保存エラー: ${e.message}",
                            )
                        }
                    }
                }
            }
            scheduleForegroundAutoSync()
        }
    }

    fun retryBodySave() {
        val draft = _uiState.value.activeObject?.takeIf { it.bodySaveDraft?.saveFailed == true } ?: return
        if (saveDebounceJob?.isActive != true) scheduleBodySave(draft, immediate = true)
    }

    fun discardFailedBodySave() {
        val draft = _uiState.value.activeObject?.takeIf { it.bodySaveDraft?.saveFailed == true } ?: return
        if (saveDebounceJob?.isActive == true) return
        saveDebounceJob = viewModelScope.launch(Dispatchers.IO) {
            app.runtimeMutex.withLock {
                runCatching {
                    val detail = GapacitiesParsers.parseObjectDetail(GapacitiesNative.rpcObject(
                        "getObjectDetail", JSONObject().put("objectId", draft.objectSummary.id),
                    ))
                    _uiState.update { st ->
                        if (st.activeObject !== draft) st else st.copy(activeObject = detail, bannerMessage = null)
                    }
                }.onFailure { e ->
                    _uiState.update { it.copy(bannerMessage = "本文を再読み込みできません: ${e.message}") }
                }
            }
        }
    }

    fun editActiveRichBodyRun(expected: BlockUi, index: Int, text: String, replacement: String): Boolean {
        return updateActiveBlocks({ blocks ->
            blocks.map { block ->
                if (block.id == expected.id && block.blockType == expected.blockType &&
                    block.content == expected.content && block.rawPropsJson == expected.rawPropsJson
                ) block.editRichBodyRun(index, text, replacement) ?: block else block
            }
        }, immediate = true)
    }

    fun toggleActiveObjectConfidential() {
        val current = _uiState.value.activeObject ?: return
        if (current.dailyNoteDraft != null || current.bodySaveDraft != null) return
        val targetConf = !current.objectSummary.isConfidential
        viewModelScope.launch {
            app.purgeTransientVisualMemoryAndSandbox()
            withContext(Dispatchers.IO) {
                app.runtimeMutex.withLock {
                    runCatching {
                        val updated = GapacitiesParsers.parseObjectDetail(
                            GapacitiesNative.rpcObject(
                                "setObjectConfidential",
                                JSONObject()
                                    .put("objectId", current.objectSummary.id)
                                    .put("isConfidential", targetConf)
                            )
                        )
                        loadBootstrapLocked(_uiState.value.activeSpace?.id)
                        _uiState.update {
                            it.copy(
                                activeObject = updated,
                                bannerMessage = if (targetConf) {
                                    "機密ドメインへ昇格しました（通常同期チャネルには MaskAsConfidential が送信されます）。"
                                } else {
                                    "通常ドメインへ変更しました。"
                                },
                            )
                        }
                    }.onFailure { e ->
                        _uiState.update {
                            it.copy(
                                bannerMessage = "機密保護の切替には生体認証ステップアップが必要です: ${e.message}"
                            )
                        }
                    }
                }
            }
        }
    }

    fun deleteActiveObjectToTrash() {
        val oid = _uiState.value.activeObject?.takeIf { it.bodySaveDraft == null }
            ?.objectSummary?.id?.takeIf(String::isNotBlank) ?: return
        viewModelScope.launch {
            withContext(Dispatchers.IO) {
                app.runtimeMutex.withLock {
                    runCatching {
                        GapacitiesNative.rpcObject("softDeleteObject", JSONObject().put("objectId", oid))
                        loadBootstrapLocked(_uiState.value.activeSpace?.id)
                        _uiState.update {
                            it.copy(
                                activeObject = null, activeObjectRevisions = emptyList(), objectBackstack = emptyList(),
                                startQuickNote = false, quickNoteDraft = "", bannerMessage = "ゴミ箱へ移動しました。",
                            )
                        }
                    }
                }
            }
        }
    }

    fun loadTrashPage(more: Boolean) {
        val request = TrashPageRequest(more)
        val started = _uiState.updateAndGet { state ->
            val scope = state.trashScope ?: return@updateAndGet state
            if (state.currentTab != MobileTab.Trash) return@updateAndGet state
            val current = state.currentTrash ?: TrashState(scope)
            val pending = current.pageRequest
            // A refresh replaces an append whose offset was computed before the workspace changed.
            val blocksNewPage = pending != null && (more || !pending.more)
            if (blocksNewPage || current.restoreRequest != null || (more && !current.hasMore)) {
                return@updateAndGet state
            }
            state.copy(trash = current.copy(pageRequest = request, failedPage = null))
        }.currentTrash?.takeIf { it.pageRequest === request } ?: return
        val offset = if (more) started.nextOffset else 0
        val pageSize = 50
        viewModelScope.launch(Dispatchers.IO) {
            app.runtimeMutex.withLock {
                if (_uiState.value.currentTrash?.pageRequest !== request) return@withLock
                val result = runCatching {
                    GapacitiesParsers.parseObjectSummaryList(GapacitiesNative.rpcArray(
                        "listObjects",
                        JSONObject()
                            .put("spaceId", started.scope.spaceId)
                            .put("includeDeleted", true)
                            .put("sortBy", "updated_at")
                            .put("sortDir", "desc")
                            .put("limit", pageSize + 1)
                            .put("offset", offset),
                    ))
                }
                _uiState.update { state ->
                    val current = state.currentTrash?.takeIf { it.pageRequest === request } ?: return@update state
                    val page = result.getOrNull()
                        ?: return@update state.copy(trash = current.copy(pageRequest = null, failedPage = request))
                    val received = page.take(pageSize)
                    val rows = received.filter { it.spaceId == current.scope.spaceId && it.isDeleted }
                    state.copy(trash = current.copy(
                        rows = if (request.more) (current.rows + rows).distinctBy { it.id } else rows,
                        nextOffset = offset + received.size,
                        hasMore = page.size > pageSize,
                        pageRequest = null,
                    ))
                }
            }
        }
    }

    fun restoreTrashedObject(objectId: String) {
        val request = TrashRestoreRequest(objectId)
        val started = _uiState.updateAndGet { state ->
            val current = state.currentTrash ?: return@updateAndGet state
            if (state.currentTab != MobileTab.Trash || current.restoreRequest != null || current.pageRequest != null) {
                return@updateAndGet state
            }
            val row = current.rows.firstOrNull { it.id == objectId } ?: return@updateAndGet state
            if (row.isConfidential && current.scope.confidentialLocked) return@updateAndGet state
            state.copy(trash = current.copy(restoreRequest = request, restoreError = null))
        }.currentTrash?.takeIf { it.restoreRequest === request } ?: return

        viewModelScope.launch {
            val committed = withContext(Dispatchers.IO) {
                app.runtimeMutex.withLock {
                    if (_uiState.value.currentTrash?.restoreRequest !== request) return@withLock null
                    val result = runCatching {
                        GapacitiesNative.rpcObject(
                            "restoreObject",
                            JSONObject().put("objectId", request.objectId).put("spaceId", started.scope.spaceId),
                        ).getBoolean("restored")
                    }
                    if (result.isFailure) {
                        val code = (result.exceptionOrNull() as? GapacitiesNative.NativeException)?.code
                        val message = when (code) {
                            "VAULT_LOCKED" -> "復元するには機密セッションを解錠してください。"
                            "NOT_FOUND" -> "このスペースで対象が見つかりません。ゴミ箱を再読み込みしてください。"
                            "VALIDATION_ERROR" -> "同じ日付の日誌など、既存のオブジェクトと競合しています。"
                            else -> "復元に失敗しました。もう一度お試しください。"
                        }
                        _uiState.update { state ->
                            val current = state.currentTrash?.takeIf { it.restoreRequest === request }
                                ?: return@update state
                            state.copy(trash = current.copy(restoreRequest = null, restoreError = message))
                        }
                        return@withLock null
                    }

                    val changed = result.getOrThrow()
                    val successMessage = if (changed) "オブジェクトを復元しました。" else "オブジェクトは復元済みです。"
                    _uiState.update { state ->
                        val current = state.currentTrash?.takeIf { it.restoreRequest === request }
                            ?: return@update state
                        state.copy(
                            trash = current.copy(
                                rows = current.rows.filterNot { it.id == request.objectId },
                                nextOffset = (current.nextOffset - 1).coerceAtLeast(0),
                                restoreRequest = null,
                            ),
                            calendarRead = null,
                            bannerMessage = successMessage,
                        )
                    }
                    if (_uiState.value.trashScope == started.scope) {
                        runCatching { loadBootstrapLocked(started.scope.spaceId) }.onFailure {
                            _uiState.update { state ->
                                if (state.trashScope != started.scope) state else
                                    state.copy(bannerMessage = "$successMessage ワークスペースを再読み込みできませんでした。")
                            }
                        }
                    }
                    changed
                }
            }
            if (committed == null) return@launch
            if (committed) scheduleForegroundAutoSync()
            val current = _uiState.value
            if (current.trashScope != started.scope) return@launch
            when (current.currentTab) {
                MobileTab.Trash -> loadTrashPage(more = false)
                MobileTab.Calendar -> loadCalendarForSelectedDate(current.selectedDate)
                else -> Unit
            }
            if (current.showSearchSheet && current.searchQuery.isNotBlank()) updateSearchQuery(current.searchQuery)
        }
    }

    fun loadActiveObjectRevisions() {
        val oid = _uiState.value.activeObject?.objectSummary?.id?.takeIf(String::isNotBlank) ?: return
        viewModelScope.launch(Dispatchers.IO) {
            app.runtimeMutex.withLock {
                runCatching {
                    val revs = GapacitiesParsers.parseRevisions(
                        GapacitiesNative.rpcArray(
                            "listObjectRevisions",
                            JSONObject().put("objectId", oid)
                        )
                    )
                    _uiState.update { it.copy(activeObjectRevisions = revs) }
                }
            }
        }
    }

    fun restoreObjectRevision(revisionId: String) {
        val oid = _uiState.value.activeObject?.takeIf { it.bodySaveDraft == null }
            ?.objectSummary?.id?.takeIf(String::isNotBlank) ?: return
        viewModelScope.launch(Dispatchers.IO) {
            app.runtimeMutex.withLock {
                runCatching {
                    val restored = GapacitiesParsers.parseObjectDetail(
                        GapacitiesNative.rpcObject(
                            "restoreObjectRevision",
                            JSONObject()
                                .put("objectId", oid)
                                .put("revisionId", revisionId)
                        )
                    )
                    _uiState.update {
                        it.copy(
                            activeObject = restored,
                            bannerMessage = "選択した履歴リビジョンを復元しました。",
                        )
                    }
                }
            }
        }
    }

    fun dismissConflictBackups() {
        val oid = _uiState.value.activeObject?.objectSummary?.id?.takeIf(String::isNotBlank) ?: return
        viewModelScope.launch(Dispatchers.IO) {
            app.runtimeMutex.withLock {
                runCatching {
                    GapacitiesNative.rpcObject(
                        "dismissConflictRevisions",
                        JSONObject().put("objectId", oid)
                    )
                    val detail = GapacitiesParsers.parseObjectDetail(
                        GapacitiesNative.rpcObject(
                            "getObjectDetail",
                            JSONObject().put("objectId", oid)
                        )
                    )
                    _uiState.update {
                        val current = it.activeObject?.takeIf { active -> active.objectSummary.id == oid } ?: return@update it
                        val updated = if (current.bodySaveDraft == null) detail else current.copy(hasConflictBackups = false)
                        it.copy(activeObject = updated, activeObjectRevisions = emptyList())
                    }
                }
            }
        }
    }

    fun createTagAndAttachToActive(name: String, color: String) {
        val active = _uiState.value.activeObject ?: return
        val sid = active.objectSummary.spaceId
        if (name.isBlank()) return
        viewModelScope.launch(Dispatchers.IO) {
            app.runtimeMutex.withLock {
                if (!isActiveEditor(active)) return@withLock
                runCatching {
                    val tag = GapacitiesParsers.parseTag(
                        GapacitiesNative.rpcObject(
                            "createTag",
                            JSONObject()
                                .put("spaceId", sid)
                                .put("name", name.trim())
                                .put("color", accentColorForStorage(color))
                                .put("description", "")
                        )
                    )
                    loadBootstrapLocked(sid)
                    withContext(Dispatchers.Main) {
                        if (isActiveEditor(active)) {
                            val currentTags = _uiState.value.activeObject?.objectSummary?.tagIds.orEmpty()
                            updateActiveObjectMetaDraft(tagIds = (currentTags + tag.id).distinct())
                        }
                    }
                }
            }
        }
    }

    // =========================================================================
    // 4. Isolated-Process Image CDR & Verified SAF Attachment Pipeline
    // =========================================================================

    private fun resolveUriDisplayName(uri: Uri): String {
        runCatching {
            app.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)
                ?.use { c ->
                    if (c.moveToFirst()) {
                        val n = c.getString(0)
                        if (!n.isNullOrBlank()) return n
                    }
                }
        }
        return uri.lastPathSegment?.substringAfterLast('/') ?: "attachment.bin"
    }

    fun ingestImageIntoActiveObjectViaIsolatedCdr(uri: Uri) {
        val active = _uiState.value.activeObject ?: return
        val sid = active.objectSummary.spaceId
        val isConf = active.objectSummary.isConfidential

        viewModelScope.launch {
            _uiState.update { it.copy(isBusy = true) }
            try {
                val displayName = withContext(Dispatchers.IO) { resolveUriDisplayName(uri) }
                val untrustedBytes = withContext(Dispatchers.IO) {
                    app.contentResolver.openInputStream(uri)?.use { it.readBytes() }
                        ?: error("画像ストリームを開けませんでした。")
                }
                // Sanitize inside `ImageCdrIsolatedService` (`android:isolatedProcess="true"`)!
                val sanitized = app.isolatedCdrClient.sanitizeUntrustedImage(
                    untrustedBytes = untrustedBytes,
                    maxEdge = 2048,
                    decodeBitmap = true,
                )
                val cleanName = displayName.substringBeforeLast('.', displayName) + ".png"

                val asset = withContext(Dispatchers.IO) {
                    app.runtimeMutex.withLock {
                        if (!isActiveEditor(active)) return@withLock null
                        val rawAssetJson = GapacitiesNative.nativeStoreSanitizedImageBytes(
                            spaceId = sid,
                            displayName = cleanName,
                            isConfidential = isConf,
                            sanitizedBytes = sanitized.cleanPngBytes,
                        )
                        GapacitiesParsers.parseFileAsset(
                            GapacitiesNative.parseEnvelopeObject(rawAssetJson)
                        )
                    }
                } ?: return@launch
                if (isActiveEditor(active)) {
                    sanitized.bitmap?.let { app.cdrBitmapCache.put(asset.id, it) }
                    appendIngestedAsset(active, asset, isImage = true)
                }
            } catch (t: Throwable) {
                _uiState.update { it.copy(bannerMessage = "画像CDR取り込み拒否: ${t.message}") }
            } finally {
                _uiState.update { it.copy(isBusy = false) }
            }
        }
    }

    fun ingestSafFileIntoActiveObject(uri: Uri) {
        val active = _uiState.value.activeObject ?: return
        val sid = active.objectSummary.spaceId
        val isConf = active.objectSummary.isConfidential

        viewModelScope.launch {
            _uiState.update { it.copy(isBusy = true) }
            try {
                val asset = withContext(Dispatchers.IO) {
                    val displayName = resolveUriDisplayName(uri)
                    app.runtimeMutex.withLock {
                        if (!isActiveEditor(active)) return@withLock null
                        val pfd = app.contentResolver.openFileDescriptor(uri, "r")
                            ?: error("ファイル記述子を取得できません。")
                        // Rust takes ownership of the detached FD and verifies its UID.
                        val detachedFd = pfd.use { it.detachFd() }
                        val rawAsset = GapacitiesNative.nativeIngestDetachedSafFd(
                            spaceId = sid,
                            detachedFd = detachedFd,
                            displayName = displayName,
                            isConfidential = isConf,
                        )
                        GapacitiesParsers.parseFileAsset(
                            GapacitiesNative.parseEnvelopeObject(rawAsset)
                        )
                    }
                } ?: return@launch
                appendIngestedAsset(active, asset, isImage = false)
            } catch (t: Throwable) {
                _uiState.update { it.copy(bannerMessage = "添付取り込みエラー: ${t.message}") }
            } finally {
                _uiState.update { it.copy(isBusy = false) }
            }
        }
    }

    private fun isActiveEditor(origin: ObjectDetailUi): Boolean {
        val state = _uiState.value
        val active = state.activeObject ?: return false
        return state.security?.isLocked == false &&
            active.objectSummary.editorStateKey() == origin.objectSummary.editorStateKey() &&
            active.objectSummary.isConfidential == origin.objectSummary.isConfidential &&
            (active.dailyNoteDraft == null || active.dailyNoteDraft.originalBlocks === origin.dailyNoteDraft?.originalBlocks)
    }

    private fun appendIngestedAsset(origin: ObjectDetailUi, asset: FileAssetUi, isImage: Boolean) {
        if (!isActiveEditor(origin)) return
        val active = _uiState.value.activeObject ?: return
        val block = BlockUi(
            id = "",
            objectId = active.objectSummary.id,
            position = active.blocks.size.toLong(),
            sortKey = "",
            blockType = if (isImage) "image" else "attachment",
            content = asset.displayName,
            checked = false,
            mediaId = asset.id.takeIf { isImage },
            assetId = asset.id.takeUnless { isImage },
            calloutIcon = null,
            codeLanguage = null,
            rawPropsJson = "{}",
        )
        _uiState.update { state ->
            state.copy(
                activeObject = active.copy(assetRefs = active.assetRefs + (asset.id to asset)),
                renderedBitmapsVersion = state.renderedBitmapsVersion + if (isImage) 1 else 0,
                bannerMessage = if (isImage) {
                    "隔離CDRサンドボックスで画像のメタデータを除去しました。"
                } else {
                    "SAF FD検証を通過し、添付ファイルを暗号化保存しました。"
                },
            )
        }
        updateActiveBlocks({ it + block }, immediate = true)
    }

    /**
     * Loads a local `GCBLOB02` image asset (or hydrates it on-demand from R2 first if `remote_only`)
     * and decodes it exclusively inside `ImageCdrIsolatedService`.
     */
    fun loadOrHydrateImageAsset(asset: FileAssetUi, hydrateFromR2IfNeeded: Boolean = false) {
        if (app.cdrBitmapCache.get(asset.id) != null) return
        if (!asset.storeAvailable && !hydrateFromR2IfNeeded) return
        if (_uiState.value.hydratingAssetIds.contains(asset.id)) return

        viewModelScope.launch {
            _uiState.update { it.copy(hydratingAssetIds = it.hydratingAssetIds + asset.id) }
            try {
                val rawBytes = withContext(Dispatchers.IO) {
                    if (!asset.storeAvailable && hydrateFromR2IfNeeded) {
                        // Non-blocking network download via `hydrate_remote_blob_shared`
                        GapacitiesNative.rpcObject(
                            "hydrateRemoteBlob",
                            JSONObject().put("assetId", asset.id)
                        )
                    }
                    app.runtimeMutex.withLock {
                        GapacitiesNative.nativeReadAuthorizedRawBlobBytes(asset.spaceId, asset.id)
                    }
                } ?: error("暗号化ブロブの復号または検証に失敗しました。")

                val cdrResult = app.isolatedCdrClient.sanitizeUntrustedImage(
                    untrustedBytes = rawBytes,
                    maxEdge = 2048,
                    decodeBitmap = true,
                )
                cdrResult.bitmap?.let { bmp ->
                    app.cdrBitmapCache.put(asset.id, bmp)
                }

                if (!asset.storeAvailable) {
                    _uiState.value.activeObject?.objectSummary?.id?.takeIf(String::isNotBlank)?.let { oid ->
                        withContext(Dispatchers.IO) {
                            app.runtimeMutex.withLock {
                                val refreshed = GapacitiesParsers.parseObjectDetail(
                                    GapacitiesNative.rpcObject(
                                        "getObjectDetail",
                                        JSONObject().put("objectId", oid)
                                    )
                                )
                                publishRefreshedAssets(oid, refreshed)
                            }
                        }
                    }
                }
                _uiState.update { it.copy(renderedBitmapsVersion = it.renderedBitmapsVersion + 1) }
            } catch (t: Throwable) {
                if (hydrateFromR2IfNeeded) {
                    _uiState.update { it.copy(bannerMessage = "画像取得エラー: ${t.message}") }
                }
            } finally {
                _uiState.update { it.copy(hydratingAssetIds = it.hydratingAssetIds - asset.id) }
            }
        }
    }

    fun hydrateRemoteAttachment(assetId: String) {
        viewModelScope.launch {
            _uiState.update { it.copy(hydratingAssetIds = it.hydratingAssetIds + assetId) }
            try {
                withContext(Dispatchers.IO) {
                    // Non-blocking R2 chunk download outside `app.runtimeMutex`
                    GapacitiesNative.rpcObject(
                        "hydrateRemoteBlob",
                        JSONObject().put("assetId", assetId)
                    )
                    app.runtimeMutex.withLock {
                        _uiState.value.activeObject?.objectSummary?.id?.takeIf(String::isNotBlank)?.let { oid ->
                            val refreshed = GapacitiesParsers.parseObjectDetail(
                                GapacitiesNative.rpcObject(
                                    "getObjectDetail",
                                    JSONObject().put("objectId", oid)
                                )
                            )
                            publishRefreshedAssets(oid, refreshed, "R2から暗号化チャンクを検証付きで取得しました。")
                        }
                    }
                }
            } catch (t: Throwable) {
                _uiState.update { it.copy(bannerMessage = "R2ブロブ取得失敗: ${t.message}") }
            } finally {
                _uiState.update { it.copy(hydratingAssetIds = it.hydratingAssetIds - assetId) }
            }
        }
    }

    private fun publishRefreshedAssets(objectId: String, detail: ObjectDetailUi, message: String? = null) {
        _uiState.update { state ->
            val active = state.activeObject?.takeIf { it.objectSummary.id == objectId } ?: return@update state
            val refreshed = if (active.bodySaveDraft == null) detail else active.copy(assetRefs = active.assetRefs + detail.assetRefs)
            state.copy(activeObject = refreshed, bannerMessage = message ?: state.bannerMessage)
        }
    }

    // =========================================================================
    // 5. Daily Notes, Calendar & Tasks Hub
    // =========================================================================

    fun openTodayDailyNote() {
        openDailyNoteForDate(LocalDate.now().toString())
    }

    fun openQuickNote() {
        setQuickCreateVisible(false)
        openDailyNoteForDate(LocalDate.now().toString(), startQuickNote = true)
    }

    fun updateQuickNoteDraft(value: String) {
        _uiState.update { it.copy(quickNoteDraft = value) }
    }

    fun dismissQuickNote() {
        _uiState.update { it.copy(startQuickNote = false, quickNoteDraft = "") }
    }

    fun openDailyNoteForDate(dateIso: String) {
        openDailyNoteForDate(dateIso, startQuickNote = false)
    }

    private fun openDailyNoteForDate(dateIso: String, startQuickNote: Boolean) {
        val sid = _uiState.value.activeSpace?.id ?: return
        val active = _uiState.value.activeObject?.objectSummary
        dailyNoteOpenJob?.cancel()
        if (active?.spaceId == sid && active.dailyDate == dateIso) {
            _uiState.update {
                it.copy(
                    showSpaceOverview = false,
                    startQuickNote = startQuickNote,
                    quickNoteDraft = if (startQuickNote && it.startQuickNote) it.quickNoteDraft else "",
                )
            }
            return
        }
        dailyNoteOpenJob = viewModelScope.launch {
            dailyNoteSaveJob?.join()
            saveDebounceJob?.join()
            if (_uiState.value.editorSaveFailed()) return@launch
            try {
                val detail = withContext(Dispatchers.IO) {
                    app.runtimeMutex.withLock {
                        val opened = GapacitiesParsers.parseObjectDetail(
                            GapacitiesNative.rpcObject(
                                "getDailyNoteOrDraft",
                                JSONObject().put("spaceId", sid).put("date", dateIso),
                            )
                        )
                        if (opened.objectSummary.id.isBlank()) {
                            opened.copy(dailyNoteDraft = DailyNoteDraftUi(opened.objectSummary, opened.blocks))
                        } else opened
                    }
                }
                _uiState.update {
                    if (it.activeSpace?.id != sid || it.security?.isLocked != false || it.activeObject?.bodySaveDraft != null) it
                    else it.copy(
                        activeObject = detail,
                        activeObjectRevisions = emptyList(),
                        objectBackstack = it.recordObjectHistory(detail.objectSummary.id),
                        showSpaceOverview = false,
                        startQuickNote = startQuickNote,
                        quickNoteDraft = "",
                    )
                }
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                _uiState.update { it.copy(bannerMessage = "デイリーノート取得失敗: ${e.message}") }
            }
        }
    }

    fun retryDailyNoteDraftSave() {
        scheduleDailyNoteDraftSave(immediate = true)
    }

    fun discardFailedDailyNoteDraft() {
        if (dailyNoteSaveJob?.isActive == true) return
        _uiState.update { state ->
            val draft = state.activeObject ?: return@update state
            val baseline = draft.dailyNoteDraft?.takeIf { it.saveFailed } ?: return@update state
            state.copy(activeObject = draft.copy(dailyNoteDraft = baseline.copy(saveFailed = false)), bannerMessage = null)
        }
        closeActiveObject()
    }

    private fun scheduleDailyNoteDraftSave(immediate: Boolean) {
        if (dailyNoteSaveJob?.isActive == true) return
        dailyNoteSaveJob = viewModelScope.launch {
            if (!immediate) delay(320L)
            val draft = _uiState.value.activeObject ?: return@launch
            val baseline = draft.dailyNoteDraft ?: return@launch
            var previousWrite = baseline.lastWrite
            var submitted = draft
            try {
                while (true) {
                    val before = previousWrite?.submittedSummary ?: baseline.originalSummary
                    val meta = dailyNoteDraftMetaPatch(before, submitted.objectSummary)
                    if (previousWrite == null && meta.length() == 0 &&
                        !dailyNoteDraftBlocksChanged(baseline.originalBlocks, submitted.blocks)
                    ) {
                        if (baseline.saveFailed) {
                            _uiState.update { st ->
                                if (st.activeObject !== submitted) st
                                else st.copy(activeObject = submitted.copy(dailyNoteDraft = baseline.copy(saveFailed = false)))
                            }
                        }
                        return@launch
                    }

                    val prior = previousWrite
                    val saved = withContext(Dispatchers.IO) {
                        app.runtimeMutex.withLock {
                            if (!isActiveEditor(submitted)) return@withLock null
                            writeDailyNoteDraftLocked(submitted, meta, prior)
                        }
                    } ?: return@launch
                    previousWrite = saved
                    val latest = _uiState.value.activeObject ?: return@launch
                    if (latest.dailyNoteDraft?.originalBlocks !== baseline.originalBlocks) return@launch
                    if (latest.blocks == submitted.blocks && latest.objectSummary == submitted.objectSummary) {
                        _uiState.update { st ->
                            if (st.activeObject !== latest) st
                            else st.copy(
                                activeObject = saved.detail,
                                bannerMessage = st.bannerMessage?.takeUnless { it.startsWith("デイリーノート保存エラー:") },
                            )
                        }
                        if (_uiState.value.activeObject === saved.detail) {
                            refreshHomeQuietly()
                            val state = _uiState.value
                            if (state.currentTab == MobileTab.Calendar) {
                                loadCalendarForSelectedDate(state.selectedDate)
                            }
                            scheduleForegroundAutoSync()
                            return@launch
                        }
                    }
                    submitted = _uiState.value.activeObject?.takeIf {
                        it.dailyNoteDraft?.originalBlocks === baseline.originalBlocks
                    } ?: return@launch
                }
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                _uiState.update { st ->
                    val current = st.activeObject
                    if (current == null || current.dailyNoteDraft?.originalBlocks !== baseline.originalBlocks) st
                    else st.copy(
                        activeObject = current.copy(dailyNoteDraft = baseline.copy(saveFailed = true, lastWrite = previousWrite)),
                        bannerMessage = "デイリーノート保存エラー: ${e.message}",
                    )
                }
            }
        }
    }

    private fun dailyNoteDraftMetaPatch(before: ObjectSummaryUi, after: ObjectSummaryUi): JSONObject =
        JSONObject().apply {
            if (after.title.isNotBlank() && before.title != after.title) put("title", after.title)
            val subtitle = after.subtitle.ifBlank { "" }
            if (before.subtitle.ifBlank { "" } != subtitle) put("subtitle", subtitle)
            if (before.pinned != after.pinned) put("pinned", after.pinned)
            if (before.coverColor != after.coverColor) put("coverColor", after.coverColor ?: JSONObject.NULL)
            if (before.tagIds != after.tagIds) put("tagIds", JSONArray(after.tagIds))
            if (before.rawPropertiesJson != after.rawPropertiesJson) put("properties", JSONObject(after.rawPropertiesJson))
        }

    private fun writeDailyNoteDraftLocked(
        draft: ObjectDetailUi,
        meta: JSONObject,
        prior: DailyNoteDraftWriteUi?,
    ): DailyNoteDraftWriteUi {
        val baseline = requireNotNull(draft.dailyNoteDraft)
        val summary = draft.objectSummary
        val date = requireNotNull(summary.dailyDate)
        var persisted = if (prior == null) {
            val result = GapacitiesNative.rpcObject(
                "createDailyNoteFromDraft",
                JSONObject()
                    .put("spaceId", summary.spaceId)
                    .put("typeId", summary.typeId)
                    .put("dailyDate", date)
                    .put("title", summary.title.ifBlank { baseline.originalSummary.title })
                    .put("subtitle", summary.subtitle.ifBlank { "" })
                    .put("pinned", summary.pinned)
                    .put("icon", summary.icon)
                    .put("coverColor", summary.coverColor)
                    .put("coverMediaId", summary.coverMediaId)
                    .put("wideMode", summary.wideMode)
                    .put("properties", JSONObject(summary.rawPropertiesJson))
                    .put("tagIds", JSONArray(summary.tagIds))
                    .put("collectionIds", JSONArray(summary.collectionIds))
                    .put("initialBlocks", draft.blocks.toBlockInputs()),
            )
            val detail = GapacitiesParsers.parseObjectDetail(result.getJSONObject("detail"))
            if (result.getBoolean("created")) {
                return DailyNoteDraftWriteUi(detail, summary, draft.blocks, createdHere = true)
            }
            detail
        } else {
            GapacitiesParsers.parseObjectDetail(
                GapacitiesNative.rpcObject(
                    "getDailyNoteOrDraft",
                    JSONObject().put("spaceId", summary.spaceId).put("date", date),
                )
            ).also {
                check(it.objectSummary.id == prior.detail.objectSummary.id) {
                    "別の端末でこの日誌が置き換えられました。"
                }
            }
        }

        val remote = persisted.objectSummary
        check(remote.isConfidential == summary.isConfidential) {
            "別の端末で日誌の機密設定が変更されました。"
        }
        if (prior?.createdHere != true || prior.detail.objectSummary.revision != remote.revision) {
            val before = prior?.detail?.objectSummary ?: baseline.originalSummary
            // Refuse concurrent changes to the same field while preserving all untouched metadata.
            fun preserveRemote(field: String, previous: Any?, current: Any?, wanted: Any?) {
                check(!meta.has(field) || current == previous || current == wanted) {
                    "同じ日誌の項目が別の端末で更新されました。"
                }
            }
            preserveRemote("title", before.title, remote.title, summary.title)
            preserveRemote("subtitle", before.subtitle, remote.subtitle, summary.subtitle.ifBlank { "" })
            preserveRemote("coverColor", before.coverColor, remote.coverColor, summary.coverColor)
            preserveRemote("properties", before.propertiesMap, remote.propertiesMap, summary.propertiesMap)
        }
        if (meta.has("tagIds")) {
            val localTags = prior?.submittedSummary?.tagIds ?: baseline.originalSummary.tagIds
            val removed = localTags.toSet() - summary.tagIds.toSet()
            val added = summary.tagIds - localTags.toSet()
            meta.put("tagIds", JSONArray((remote.tagIds - removed + added).distinct()))
        }
        val nextBlocks = when {
            prior?.submittedBlocks == draft.blocks -> persisted.blocks
            prior?.createdHere == true -> draft.blocks
            else -> {
                val writtenIds = prior?.let {
                    mergeDailyNoteDraftBlocks(emptyList(), baseline.originalBlocks, it.submittedBlocks)
                        .mapTo(mutableSetOf(), BlockUi::id)
                }.orEmpty()
                mergeDailyNoteDraftBlocks(persisted.blocks, baseline.originalBlocks, draft.blocks, writtenIds)
            }
        }
        if (prior != null) {
            check(!dailyNoteDraftHasBlockConflict(prior.detail.blocks, persisted.blocks, nextBlocks)) {
                "同じ日誌の本文が別の端末で更新されました。"
            }
        }
        if (meta.length() > 0) {
            meta.put("id", remote.id).put("expectedRevision", remote.revision)
            persisted = GapacitiesParsers.parseObjectDetail(GapacitiesNative.rpcObject("updateObjectMeta", meta))
        }
        if (nextBlocks != persisted.blocks) {
            persisted = GapacitiesParsers.parseObjectDetail(
                GapacitiesNative.rpcObject(
                    "saveObjectBlocks",
                    JSONObject()
                        .put("objectId", remote.id)
                        .put("expectedRevision", persisted.objectSummary.revision)
                        .put("blocks", nextBlocks.toBlockInputs()),
                )
            )
        }
        return DailyNoteDraftWriteUi(persisted, summary, draft.blocks, createdHere = prior?.createdHere == true)
    }

    private fun List<BlockUi>.toBlockInputs(): JSONArray = JSONArray().also { array ->
        forEach { array.put(it.toBlockInputJson()) }
    }

    fun loadCalendarForSelectedDate(dateIso: String) {
        val localDate = runCatching { LocalDate.parse(dateIso) }.getOrDefault(LocalDate.now())
        val ym = YearMonth.from(localDate)
        val started = _uiState.updateAndGet { it.startCalendarRead(localDate) }.currentCalendarRead ?: return
        viewModelScope.launch(Dispatchers.IO) {
            app.runtimeMutex.withLock {
                if (_uiState.value.currentCalendarRead !== started) return@withLock
                val days = runCatching {
                    GapacitiesParsers.parseCalendarRange(
                        GapacitiesNative.rpcArray(
                            "getCalendarRange",
                            JSONObject()
                                .put("spaceId", started.spaceId)
                                .put("startDate", ym.atDay(1).toString())
                                .put("endDate", ym.atEndOfMonth().toString())
                        )
                    )
                }.getOrDefault(emptyList())
                val detail = runCatching {
                    GapacitiesParsers.parseCalendarDayDetail(
                        GapacitiesNative.rpcObject(
                            "getCalendarDay",
                            JSONObject()
                                .put("spaceId", started.spaceId)
                                .put("date", localDate.toString())
                        )
                    )
                }.getOrNull()
                _uiState.update { it.finishCalendarRead(started, days, detail) }
            }
        }
    }

    fun shiftCalendarMonth(deltaMonths: Long) {
        val curYm = runCatching { YearMonth.parse(_uiState.value.calendarYearMonth) }
            .getOrDefault(YearMonth.now())
        val nextYm = curYm.plusMonths(deltaMonths)
        loadCalendarForSelectedDate(nextYm.atDay(1).toString())
    }

    fun selectTaskFilter(filter: TaskFilter) {
        _uiState.update { it.copy(taskFilter = filter) }
    }

    fun reloadTasks() {
        _uiState.update { it.copy(taskLoadFailed = false) }
        viewModelScope.launch(Dispatchers.IO) {
            app.runtimeMutex.withLock {
                if (_uiState.value.currentTab == MobileTab.Tasks) refreshTasksLocked()
            }
        }
    }

    private fun readTasksLocked(spaceId: String, onlyOpen: Boolean): List<TaskItemUi> =
        GapacitiesParsers.parseTaskList(
            GapacitiesNative.rpcArray("listTasks", JSONObject().put("spaceId", spaceId).put("onlyOpen", onlyOpen)),
        )

    private fun refreshTasksLocked() {
        val state = _uiState.value
        val spaceId = state.activeSpace?.id ?: return
        if (state.security?.isLocked != false) return
        val onlyOpen = state.currentTab != MobileTab.Tasks
        try {
            val tasks = readTasksLocked(spaceId, onlyOpen)
            val openTaskCount = tasks.count { !it.completed }
            _uiState.update {
                it.copy(
                    tasks = if (!onlyOpen && it.currentTab == MobileTab.Tasks) tasks else null,
                    openTaskCount = openTaskCount,
                    taskLoadFailed = false,
                )
            }
        } catch (error: CancellationException) {
            throw error
        } catch (_: Exception) {
            _uiState.update {
                if (it.currentTab == MobileTab.Tasks) it.copy(tasks = null, taskLoadFailed = true) else it
            }
        }
    }

    fun toggleTaskItem(task: TaskItemUi) {
        viewModelScope.launch(Dispatchers.IO) {
            try {
                app.runtimeMutex.withLock {
                    val req = JSONObject()
                        .put("source", task.source)
                        .put("objectId", task.objectId)
                        .put("completed", !task.completed)
                    if (task.blockId != null) req.put("blockId", task.blockId)
                    GapacitiesNative.rpcObject("toggleTask", req)
                    refreshTasksLocked()
                }
            } catch (error: CancellationException) {
                throw error
            } catch (_: Exception) {
                _uiState.update { it.copy(bannerMessage = "タスクを更新できませんでした") }
                return@launch
            }
            _uiState.update { it.copy(homeActivityRevision = it.homeActivityRevision + 1) }
            scheduleForegroundAutoSync()
        }
    }

    // =========================================================================
    // 6. Cloudflare R2 Post-Quantum E2EE Sync (`X-Wing` + `ECDSA P-256` + Shamir)
    // =========================================================================

    private fun scheduleForegroundAutoSync(delayMs: Long = 3200L) {
        autoSyncDebounceJob?.cancel()
        autoSyncDebounceJob = viewModelScope.launch {
            delay(delayMs)
            // A new edit replaces only a pending delay, never a running cycle.
            quietSyncRequests.trySend(Unit)
        }
    }

    private suspend fun runQuietAutoSync() {
        if (!app.isForeground.value) return
        val ready = _uiState.first { !it.isBooting && !it.isBusy }
        if (ready.security?.isLocked != false) return
        try {
            app.syncCoordinator.run(automatic = true, shouldStart = { app.isForeground.value })
        } catch (error: CancellationException) {
            throw error
        } catch (_: Exception) {
            // A foreground trigger, poll, or connected worker can retry.
        }
    }

    private suspend fun applySyncUpdate(update: VaultSyncUpdate) {
        val refreshed = withContext(Dispatchers.IO) {
            app.runtimeMutex.withLock {
                if (!app.isForeground.value || _uiState.value.security?.isLocked != false) return@withLock false
                try {
                    if (displayedSyncUpdate !== update && (update.status != null || update.report != null)) {
                        // Pairing or a vault transition may have changed status since this cycle finished.
                        val current = GapacitiesParsers.parseSyncStatus(GapacitiesNative.rpcObject("getSyncStatus"))
                        val cfRep = runCatching {
                            GapacitiesParsers.parseCloudflareUsageReport(
                                GapacitiesNative.rpcObject("getCachedCloudflareUsageReport")
                            )
                        }.getOrNull()
                        val warning = update.missingAttachmentError?.takeIf {
                            current.pendingOutboxOps > 0 &&
                                current.syncVaultIdHex == update.status?.syncVaultIdHex &&
                                current.localDeviceId == update.status?.localDeviceId &&
                                it != displayedSyncUpdate?.missingAttachmentError
                        }
                        _uiState.update {
                            it.copy(
                                syncStatus = current,
                                lastSyncReport = update.report ?: it.lastSyncReport,
                                cfUsageReport = cfRep ?: it.cfUsageReport,
                                bannerMessage = warning ?: it.bannerMessage,
                            )
                        }
                        displayedSyncUpdate = update
                    }
                    val refreshWorkspace = update.contentRevision != displayedSyncContentRevision
                    if (refreshWorkspace) {
                        loadBootstrapLocked(_uiState.value.activeSpace?.id)
                        displayedSyncContentRevision = update.contentRevision
                    }
                    if (update.contentRevision != displayedEditorSyncContentRevision &&
                        refreshActiveObjectAfterSyncLocked()
                    ) {
                        displayedEditorSyncContentRevision = update.contentRevision
                    }
                    refreshWorkspace
                } catch (error: CancellationException) {
                    throw error
                } catch (_: Exception) {
                    false
                }
            }
        }
        if (refreshed) {
            val state = _uiState.value
            when (state.currentTab) {
                MobileTab.Calendar -> loadCalendarForSelectedDate(state.selectedDate)
                MobileTab.Trash -> loadTrashPage(more = false)
                else -> Unit
            }
        }
    }

    private fun refreshActiveObjectAfterSyncLocked(): Boolean {
        val state = _uiState.value
        if (state.security?.isLocked != false) return false
        val opened = state.activeObject ?: return true
        if (opened.dailyNoteDraft != null || opened.bodySaveDraft != null) return false
        val fresh = try {
            GapacitiesParsers.parseObjectDetail(
                GapacitiesNative.rpcObject("getObjectDetail", JSONObject().put("objectId", opened.objectSummary.id))
            ).takeUnless { it.objectSummary.isDeleted }
        } catch (error: GapacitiesNative.NativeException) {
            if (error.code != "NOT_FOUND" && error.code != "VAULT_LOCKED") throw error
            null
        }
        val refreshed = _uiState.updateAndGet {
            if (it.activeObject !== opened || fresh == opened) it else it.copy(
                activeObject = fresh,
                activeObjectRevisions = if (fresh == null) emptyList() else it.activeObjectRevisions,
            )
        }
        return refreshed.activeObject == fresh || refreshed.activeObject?.objectSummary?.id != opened.objectSummary.id
    }

    private fun ensurePairingRendezvousPolling(forceRestart: Boolean = false) {
        if (!forceRestart && pairingPollJob?.isActive == true) return
        pairingPollJob?.cancel()
        pairingPollJob = viewModelScope.launch {
            while (true) {
                val pre = _uiState.value
                val preSync = pre.syncStatus
                val waitingForAdminApproval =
                    preSync?.initialized != true &&
                    (preSync?.hasPendingJoin == true || !pre.pendingJoinSasCode.isNullOrBlank())
                val onSyncTab = pre.currentTab == MobileTab.SecuritySync
                if (!waitingForAdminApproval && !onSyncTab) {
                    break
                }

                delay(2500L)
                val cur = _uiState.value
                if (!app.isForeground.value || cur.isBusy || cur.security?.isLocked != false) continue
                val sync = cur.syncStatus

                // Case A: Admin issued an invite on SecuritySync tab -> auto-poll Worker rendezvous for joining device
                if (cur.currentTab == MobileTab.SecuritySync &&
                    sync?.initialized == true &&
                    (sync.hasPendingInvite || !cur.latestInviteCompactCode.isNullOrBlank()) &&
                    cur.polledJoinCandidate == null
                ) {
                    withContext(Dispatchers.IO) {
                        runCatching {
                            val raw = app.runtimeMutex.withLock {
                                GapacitiesNative.rpcObject("pollPairingJoin")
                            }
                            val reqObj = raw.optJSONObject("request")
                            val sas = raw.optString("sasCode")
                            if (reqObj != null && sas.isNotBlank()) {
                                val cand = PolledJoinCandidateUi(
                                    requestJson = reqObj.toString(),
                                    deviceId = reqObj.optString("deviceId"),
                                    displayName = reqObj.optString("displayName", "Device"),
                                    platform = reqObj.optString("platform", "windows"),
                                    sasCode = sas,
                                )
                                _uiState.update {
                                    it.copy(
                                        polledJoinCandidate = cand,
                                        bannerMessage = "新端末「${cand.displayName}」から参加要求を受信！照合コード ${cand.sasCode} を確認してください。",
                                    )
                                }
                            }
                        }
                    }
                }

                // Case B: Joining device submitted request -> auto-complete as soon as Admin approves,
                // EVEN IF the user navigated to Home/Calendar/Tasks while approving on Windows!
                if (sync?.initialized != true &&
                    (sync?.hasPendingJoin == true || !cur.pendingJoinSasCode.isNullOrBlank())
                ) {
                    var joinedHeadSeq: Long? = null
                    withContext(Dispatchers.IO) {
                        runCatching {
                            val rep = GapacitiesParsers.parseSyncCycleReport(
                                app.runtimeMutex.withLock {
                                    GapacitiesNative.rpcObject("completePairingJoin", JSONObject())
                                }
                            )
                            app.runtimeMutex.withLock {
                                val nextSync = GapacitiesParsers.parseSyncStatus(
                                    GapacitiesNative.rpcObject("getSyncStatus")
                                )
                                loadBootstrapLocked(null)
                                _uiState.update {
                                    it.copy(
                                        syncStatus = nextSync,
                                        lastSyncReport = rep,
                                        pendingJoinSasCode = null,
                                        pendingJoinRelaySubmitted = null,
                                        pendingJoinRelayError = null,
                                        pendingJoinPskB64 = null,
                                        pendingJoinEndpoint = null,
                                        latestJoinRequestJson = null,
                                        bannerMessage = "ペアリング承認を自動検知し、初期E2EE同期を完了しました (HEAD #${rep.headSeq})。",
                                    )
                                }
                            }
                            joinedHeadSeq = rep.headSeq
                        }
                    }
                    if (joinedHeadSeq != null) break
                }
            }
        }
    }

    fun refreshSyncAndHealth() {
        viewModelScope.launch(Dispatchers.IO) {
            app.runtimeMutex.withLock {
                runCatching {
                    val sync = GapacitiesParsers.parseSyncStatus(
                        GapacitiesNative.rpcObject("getSyncStatus")
                    )
                    val health = GapacitiesParsers.parseVaultHealth(
                        GapacitiesNative.rpcObject("getVaultHealth")
                    )
                    _uiState.update {
                        it.copy(
                            syncStatus = sync,
                            vaultHealth = health,
                            pendingJoinSasCode = sync.pendingJoinSas ?: it.pendingJoinSasCode,
                        )
                    }
                }
            }
        }
    }

    fun initSyncGenesis(displayName: String, workerEndpoint: String, bootstrapToken: String) {
        if (displayName.isBlank() || workerEndpoint.isBlank()) return
        viewModelScope.launch {
            _uiState.update { it.copy(isBusy = true) }
            try {
                withContext(Dispatchers.IO) {
                    val params = JSONObject()
                        .put("displayName", displayName.trim())
                        .put("workerEndpoint", workerEndpoint.trim())
                    if (bootstrapToken.isNotBlank()) {
                        params.put("bootstrapToken", bootstrapToken.trim())
                    }
                    val res = GapacitiesNative.rpcObject("initSyncGenesis", params)
                    val arr = res.optJSONArray("shares") ?: JSONArray()
                    val shares = List(arr.length()) { i -> arr.getString(i) }
                    app.runtimeMutex.withLock {
                        val sync = GapacitiesParsers.parseSyncStatus(
                            GapacitiesNative.rpcObject("getSyncStatus")
                        )
                        _uiState.update {
                            it.copy(
                                syncStatus = sync,
                                generatedShamirShares = shares,
                                bannerMessage = "R2耐量子E2EE同期を初期化しました。2-of-3 Shamir復旧シェアを安全に保管してください。",
                            )
                        }
                    }
                }
            } catch (t: Throwable) {
                _uiState.update { it.copy(bannerMessage = "同期Genesis初期化エラー: ${t.message}") }
            } finally {
                _uiState.update { it.copy(isBusy = false) }
            }
        }
    }

    fun runSyncNow() {
        viewModelScope.launch {
            if (_uiState.value.isBusy) return@launch
            _uiState.update { it.copy(isBusy = true) }
            try {
                val rep = checkNotNull(app.syncCoordinator.run())
                _uiState.update {
                    it.copy(
                        bannerMessage = "R2同期完了 (HEAD #${rep.headSeq} / 受信:${rep.pulledCommits} / 競合退避:${rep.conflictBackupsCreated})",
                    )
                }
            } catch (error: CancellationException) {
                throw error
            } catch (error: Exception) {
                _uiState.update { it.copy(bannerMessage = "R2同期エラー: ${error.message}") }
            } finally {
                _uiState.update { it.copy(isBusy = false) }
            }
        }
    }

    fun createPairingInviteToken() {
        viewModelScope.launch {
            _uiState.update { it.copy(isBusy = true) }
            try {
                withContext(Dispatchers.IO) {
                    app.runtimeMutex.withLock {
                        val res = GapacitiesNative.rpcObject("createPairingInvite")
                        val compact = res.optString("compactCode")
                        val invObj = res.optJSONObject("invite") ?: res
                        val sync = GapacitiesParsers.parseSyncStatus(
                            GapacitiesNative.rpcObject("getSyncStatus")
                        )
                        _uiState.update {
                            it.copy(
                                syncStatus = sync,
                                latestInviteCompactCode = compact.ifBlank { null },
                                latestPairingInviteJson = invObj.toString(2),
                                polledJoinCandidate = null,
                                pendingJoinPskB64 = res.optString("pairingPskB64").ifBlank { invObj.optString("pairingPskB64") },
                                bannerMessage = "10分間有効な招待コードを発行しました（参加要求を自動待機中）。",
                            )
                        }
                    }
                }
                ensurePairingRendezvousPolling(forceRestart = true)
            } catch (t: Throwable) {
                _uiState.update { it.copy(bannerMessage = "招待トークン発行失敗: ${t.message}") }
            } finally {
                _uiState.update { it.copy(isBusy = false) }
            }
        }
    }

    fun approveIncomingPairingJoin(joinRequestJson: String, pairingPskB64: String) {
        viewModelScope.launch {
            _uiState.update { it.copy(isBusy = true) }
            try {
                withContext(Dispatchers.IO) {
                    app.runtimeMutex.withLock {
                        val effectiveJson = joinRequestJson.trim()
                            .ifEmpty { _uiState.value.polledJoinCandidate?.requestJson.orEmpty() }
                        val reqObj = JSONObject(effectiveJson)
                        val params = JSONObject().put("request", reqObj)
                        if (pairingPskB64.isNotBlank()) {
                            params.put("pairingPskB64", pairingPskB64.trim())
                        }
                        GapacitiesNative.rpcObject("approvePairingJoin", params)
                        val sync = GapacitiesParsers.parseSyncStatus(
                            GapacitiesNative.rpcObject("getSyncStatus")
                        )
                        _uiState.update {
                            it.copy(
                                syncStatus = sync,
                                latestInviteCompactCode = null,
                                latestPairingInviteJson = null,
                                polledJoinCandidate = null,
                                bannerMessage = "新端末のX-Wing耐量子鍵束を署名承認しました。",
                            )
                        }
                    }
                }
            } catch (t: Throwable) {
                _uiState.update { it.copy(bannerMessage = "ペアリング承認失敗: ${t.message}") }
            } finally {
                _uiState.update { it.copy(isBusy = false) }
            }
        }
    }

    fun prepareJoiningFromInvite(displayName: String, inviteCodeOrJson: String) {
        viewModelScope.launch {
            _uiState.update { it.copy(isBusy = true) }
            try {
                withContext(Dispatchers.IO) {
                    app.runtimeMutex.withLock {
                        val prep = GapacitiesNative.rpcObject(
                            "preparePairingJoin",
                            JSONObject()
                                .put("displayName", displayName.trim().ifEmpty { "Android" })
                                .put("inviteCode", inviteCodeOrJson.trim())
                        )
                        val reqObj = prep.optJSONObject("request") ?: prep
                        val sas = prep.optString("sasCode")
                        val relaySubmitted = prep.optBoolean("relaySubmitted", false)
                        val relayError = prep.optString("relayError").takeIf { it.isNotBlank() }
                        val sync = GapacitiesParsers.parseSyncStatus(
                            GapacitiesNative.rpcObject("getSyncStatus")
                        )
                        _uiState.update {
                            it.copy(
                                syncStatus = sync,
                                latestJoinRequestJson = reqObj.toString(2),
                                pendingJoinSasCode = sas.ifBlank { sync.pendingJoinSas },
                                pendingJoinRelaySubmitted = relaySubmitted,
                                pendingJoinRelayError = relayError,
                                pendingJoinEndpoint = prep.optString("workerEndpoint"),
                                bannerMessage = if (relaySubmitted) {
                                    "参加要求を送信しました。Windows 側で6桁コード $sas を確認して「承認」を押すと自動で同期されます。"
                                } else {
                                    "参加リクエスト送信エラー: ${relayError ?: "通信環境またはQR有効期限を確認して再スキャンしてください。"}"
                                },
                            )
                        }
                    }
                }
                ensurePairingRendezvousPolling(forceRestart = true)
            } catch (t: Throwable) {
                _uiState.update { it.copy(bannerMessage = "招待コード検証失敗: ${t.message}") }
            } finally {
                _uiState.update { it.copy(isBusy = false) }
            }
        }
    }

    fun completeJoiningVault() {
        viewModelScope.launch {
            _uiState.update { it.copy(isBusy = true) }
            try {
                withContext(Dispatchers.IO) {
                    app.runtimeMutex.withLock {
                        val params = JSONObject()
                        _uiState.value.pendingJoinPskB64?.takeIf { it.isNotBlank() }?.let {
                            params.put("pairingPskB64", it)
                        }
                        _uiState.value.pendingJoinEndpoint?.takeIf { it.isNotBlank() }?.let {
                            params.put("workerEndpoint", it)
                        }
                        val rep = GapacitiesParsers.parseSyncCycleReport(
                            GapacitiesNative.rpcObject("completePairingJoin", params)
                        )
                        val sync = GapacitiesParsers.parseSyncStatus(
                            GapacitiesNative.rpcObject("getSyncStatus")
                        )
                        loadBootstrapLocked(null)
                        _uiState.update {
                            it.copy(
                                syncStatus = sync,
                                lastSyncReport = rep,
                                pendingJoinSasCode = null,
                                pendingJoinRelaySubmitted = null,
                                pendingJoinRelayError = null,
                                pendingJoinPskB64 = null,
                                pendingJoinEndpoint = null,
                                latestJoinRequestJson = null,
                                bannerMessage = "ペアリング完了・全履歴検証同期に成功しました (HEAD #${rep.headSeq})。",
                            )
                        }
                    }
                }
            } catch (t: Throwable) {
                _uiState.update { it.copy(bannerMessage = "ペアリング完了エラー: ${t.message}") }
            } finally {
                _uiState.update { it.copy(isBusy = false) }
            }
        }
    }

    fun cancelPendingJoin() {
        viewModelScope.launch {
            _uiState.update { it.copy(isBusy = true) }
            try {
                pairingPollJob?.cancel()
                withContext(Dispatchers.IO) {
                    app.runtimeMutex.withLock {
                        GapacitiesNative.rpcObject("cancelPairingJoin")
                        val sync = GapacitiesParsers.parseSyncStatus(
                            GapacitiesNative.rpcObject("getSyncStatus")
                        )
                        _uiState.update {
                            it.copy(
                                syncStatus = sync,
                                pendingJoinSasCode = null,
                                pendingJoinRelaySubmitted = null,
                                pendingJoinRelayError = null,
                                pendingJoinPskB64 = null,
                                pendingJoinEndpoint = null,
                                latestJoinRequestJson = null,
                                bannerMessage = "ペアリング参加待ちをキャンセルしました。新しいQRコードをスキャンできます。",
                            )
                        }
                    }
                }
            } catch (t: Throwable) {
                _uiState.update { it.copy(bannerMessage = "キャンセル失敗: ${t.message}") }
            } finally {
                _uiState.update { it.copy(isBusy = false) }
            }
        }
    }

    fun revokeDeviceMember(targetDeviceId: String) {
        viewModelScope.launch {
            _uiState.update { it.copy(isBusy = true) }
            try {
                withContext(Dispatchers.IO) {
                    app.runtimeMutex.withLock {
                        val res = GapacitiesNative.rpcObject(
                            "revokeSyncMember",
                            JSONObject().put("targetDeviceId", targetDeviceId)
                        )
                        val newEpoch = res.optLong("keyEpoch")
                        val sync = GapacitiesParsers.parseSyncStatus(
                            GapacitiesNative.rpcObject("getSyncStatus")
                        )
                        _uiState.update {
                            it.copy(
                                syncStatus = sync,
                                bannerMessage = "端末を失効し、X-Wing鍵世代を Epoch #$newEpoch へローテーションしました。",
                            )
                        }
                    }
                }
            } catch (t: Throwable) {
                _uiState.update { it.copy(bannerMessage = "端末失効エラー: ${t.message}") }
            } finally {
                _uiState.update { it.copy(isBusy = false) }
            }
        }
    }

    fun recoverVaultFromShamirShares(
        shareA: String,
        shareB: String,
        expectedVaultIdHex: String,
        displayName: String,
        workerEndpoint: String,
    ) {
        viewModelScope.launch {
            _uiState.update { it.copy(isBusy = true) }
            try {
                withContext(Dispatchers.IO) {
                    app.runtimeMutex.withLock {
                        val rep = GapacitiesParsers.parseSyncCycleReport(
                            GapacitiesNative.rpcObject(
                                "recoverSyncFromShamir",
                                JSONObject()
                                    .put("shareA", shareA.trim())
                                    .put("shareB", shareB.trim())
                                    .put("expectedVaultIdHex", expectedVaultIdHex.trim())
                                    .put("displayName", displayName.trim().ifEmpty { "Android Recovery" })
                                    .put("workerEndpoint", workerEndpoint.trim())
                            )
                        )
                        val sync = GapacitiesParsers.parseSyncStatus(
                            GapacitiesNative.rpcObject("getSyncStatus")
                        )
                        loadBootstrapLocked(null)
                        _uiState.update {
                            it.copy(
                                syncStatus = sync,
                                lastSyncReport = rep,
                                bannerMessage = "2-of-3 Shamirシェアから全端末喪失復旧が完了しました (HEAD #${rep.headSeq})。",
                            )
                        }
                    }
                }
            } catch (t: Throwable) {
                _uiState.update { it.copy(bannerMessage = "Shamir災害復旧エラー: ${t.message}") }
            } finally {
                _uiState.update { it.copy(isBusy = false) }
            }
        }
    }

    // =========================================================================
    // 7. Cloudflare R2 & Workers Free Tier Monitor
    // =========================================================================

    fun openCloudflareMonitorSettings() {
        _uiState.update { it.copy(scrollToCloudflareNonce = it.scrollToCloudflareNonce + 1) }
        selectTab(MobileTab.SecuritySync)
    }

    fun consumeScrollToCloudflare() {
        _uiState.update { it.copy(scrollToCloudflareNonce = 0) }
    }

    fun refreshCloudflareUsage(force: Boolean) {
        viewModelScope.launch {
            if (_uiState.value.isRefreshingCfUsage) return@launch
            if (_uiState.value.security?.isLocked != false) return@launch
            _uiState.update { it.copy(isRefreshingCfUsage = true) }
            try {
                // `getCloudflareUsageReport` runs via `dispatch_nonblocking_android_rpc` without holding `ANDROID_RUNTIME` across HTTPS!
                val report = withContext(Dispatchers.IO) {
                    GapacitiesParsers.parseCloudflareUsageReport(
                        GapacitiesNative.rpcObject(
                            "getCloudflareUsageReport",
                            JSONObject().put("force", force),
                        )
                    )
                }
                _uiState.update {
                    it.copy(
                        cfUsageReport = report,
                        bannerMessage = if (force && report.source == "graphql") {
                            "Cloudflare 無料枠の使用状況を更新しました。"
                        } else {
                            it.bannerMessage
                        },
                    )
                }
            } catch (error: CancellationException) {
                throw error
            } catch (error: Exception) {
                if (force) {
                    _uiState.update { it.copy(bannerMessage = "無料枠の取得エラー: ${error.message}") }
                }
            } finally {
                _uiState.update { it.copy(isRefreshingCfUsage = false) }
            }
        }
    }

    fun saveCloudflareMonitorConfig(
        accountId: String,
        apiToken: String?,
        hardBrakeEnabled: Boolean,
        hardBrakePct: Int,
        billableEnabled: Boolean,
    ) {
        viewModelScope.launch {
            _uiState.update { it.copy(isRefreshingCfUsage = true) }
            try {
                val savedCfg = withContext(Dispatchers.IO) {
                    app.runtimeMutex.withLock {
                        val params = JSONObject()
                            .put("accountId", accountId.trim())
                            .put("hardBrakeEnabled", hardBrakeEnabled)
                            .put("hardBrakePct", hardBrakePct)
                            .put("billableEnabled", billableEnabled)
                        if (!apiToken.isNullOrBlank()) {
                            params.put("apiToken", apiToken.trim())
                        }
                        GapacitiesParsers.parseCloudflareMonitorConfig(
                            GapacitiesNative.rpcObject("saveCloudflareMonitorConfig", params)
                        )
                    }
                }
                val report = withContext(Dispatchers.IO) {
                    if (savedCfg.accountId.isNotBlank() && savedCfg.hasApiToken) {
                        GapacitiesParsers.parseCloudflareUsageReport(
                            GapacitiesNative.rpcObject(
                                "getCloudflareUsageReport",
                                JSONObject().put("force", true),
                            )
                        )
                    } else {
                        app.runtimeMutex.withLock {
                            GapacitiesParsers.parseCloudflareUsageReport(
                                GapacitiesNative.rpcObject("getCachedCloudflareUsageReport")
                            )
                        }
                    }
                }
                _uiState.update {
                    it.copy(
                        cfMonitorConfig = savedCfg,
                        cfUsageReport = report,
                        bannerMessage = if (apiToken == "__CLEAR__") {
                            "保存済みの Analytics API トークンを削除しました。"
                        } else {
                            "Cloudflare 無料枠モニター設定を保存しました。"
                        },
                    )
                }
            } catch (error: CancellationException) {
                throw error
            } catch (error: Exception) {
                _uiState.update { it.copy(bannerMessage = "無料枠設定エラー: ${error.message}") }
            } finally {
                _uiState.update { it.copy(isRefreshingCfUsage = false) }
            }
        }
    }
}
