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
import io.gapacities.mobile.ui.theme.CapacitiesThemeMode
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.time.LocalDate
import java.time.YearMonth

enum class MobileTab {
    Home,
    Calendar,
    Tasks,
    SecuritySync,
}

data class StudioUiState(
    val isBooting: Boolean = true,
    val isStrongBoxBacked: Boolean = false,
    val security: SecurityStatusUi? = null,
    val themeMode: CapacitiesThemeMode = CapacitiesThemeMode.DarkDimmed,
    val currentTab: MobileTab = MobileTab.Home,

    val spaces: List<SpaceUi> = emptyList(),
    val activeSpace: SpaceUi? = null,
    val objectTypes: List<ObjectTypeUi> = emptyList(),
    val tags: List<TagUi> = emptyList(),
    val collections: List<CollectionUi> = emptyList(),
    val pinnedObjects: List<ObjectSummaryUi> = emptyList(),
    val recentObjects: List<ObjectSummaryUi> = emptyList(),
    val selectedTypeFilterId: String? = null,
    val filteredObjects: List<ObjectSummaryUi> = emptyList(),

    val activeObject: ObjectDetailUi? = null,
    val activeObjectRevisions: List<ObjectRevisionUi> = emptyList(),
    val hydratingAssetIds: Set<String> = emptySet(),
    val renderedBitmapsVersion: Int = 0,

    val calendarYearMonth: String = YearMonth.now().toString(),
    val selectedDate: String = LocalDate.now().toString(),
    val calendarDays: List<CalendarDaySummaryUi> = emptyList(),
    val selectedDayDetail: CalendarDayDetailUi? = null,

    val tasksOnlyOpen: Boolean = true,
    val tasks: List<TaskItemUi> = emptyList(),
    val openTaskCount: Int = 0,

    val showSpaceSwitcherSheet: Boolean = false,
    val showQuickCreateSheet: Boolean = false,
    val showSearchSheet: Boolean = false,
    val searchQuery: String = "",
    val searchHits: List<SearchHitUi> = emptyList(),

    val syncStatus: SyncStatusUi? = null,
    val lastSyncReport: SyncCycleReportUi? = null,
    val isAutoSyncing: Boolean = false,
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
    val isBusy: Boolean = false,
    val bannerMessage: String? = null,
)

class StudioViewModel(application: Application) : AndroidViewModel(application) {

    private val app: GapacitiesApp = application as GapacitiesApp
    private val _uiState = MutableStateFlow(StudioUiState())
    val uiState: StateFlow<StudioUiState> = _uiState.asStateFlow()

    private var runtimeOpenedOnce = false
    private var saveDebounceJob: Job? = null
    private var searchDebounceJob: Job? = null
    private var autoSyncDebounceJob: Job? = null
    private var pairingPollJob: Job? = null

    init {
        viewModelScope.launch {
            app.securityLockEvents.collect {
                refreshSecurityAndWorkspaceAfterLifecycle()
            }
        }
        viewModelScope.launch {
            while (true) {
                delay(30_000L)
                val st = _uiState.value
                if (!st.isBooting &&
                    st.security?.isLocked == false &&
                    st.syncStatus?.initialized == true &&
                    st.syncStatus.quarantinedReason == null &&
                    !st.isBusy &&
                    !st.isAutoSyncing
                ) {
                    runQuietAutoSync()
                }
            }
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

    fun setThemeMode(mode: CapacitiesThemeMode) {
        _uiState.update { it.copy(themeMode = mode) }
    }

    fun selectTab(tab: MobileTab) {
        _uiState.update { it.copy(currentTab = tab, activeObject = null) }
        when (tab) {
            MobileTab.Calendar -> loadCalendarForSelectedDate(_uiState.value.selectedDate)
            MobileTab.Tasks -> loadTasks(_uiState.value.tasksOnlyOpen)
            MobileTab.SecuritySync -> {
                refreshSyncAndHealth()
                ensurePairingRendezvousPolling()
            }
            MobileTab.Home -> refreshHomeQuietly()
        }
    }

    fun setSpaceSwitcherVisible(visible: Boolean) {
        _uiState.update { it.copy(showSpaceSwitcherSheet = visible) }
    }

    fun setQuickCreateVisible(visible: Boolean) {
        _uiState.update { it.copy(showQuickCreateSheet = visible) }
    }

    fun setSearchSheetVisible(visible: Boolean) {
        _uiState.update {
            it.copy(
                showSearchSheet = visible,
                searchQuery = if (visible) it.searchQuery else "",
                searchHits = if (visible) it.searchHits else emptyList(),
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
                        _uiState.update { it.copy(security = sec) }

                        // If deferred confidential packs arrived while locked, apply them immediately!
                        val syncPre = GapacitiesParsers.parseSyncStatus(
                            GapacitiesNative.rpcObject("getSyncStatus")
                        )
                        if (syncPre.initialized && syncPre.pendingConfidentialInboxPacks > 0L) {
                            runCatching { GapacitiesNative.rpcObject("syncNow") }
                        }

                        loadBootstrapLocked(spaceId = _uiState.value.activeSpace?.id)
                        _uiState.value.activeObject?.objectSummary?.id?.let { oid ->
                            val detail = GapacitiesParsers.parseObjectDetail(
                                GapacitiesNative.rpcObject(
                                    "getObjectDetail",
                                    JSONObject().put("objectId", oid)
                                )
                            )
                            _uiState.update { it.copy(activeObject = detail) }
                        }
                    }
                }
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
                            renderedBitmapsVersion = it.renderedBitmapsVersion + 1,
                        )
                    }
                    loadBootstrapLocked(spaceId = _uiState.value.activeSpace?.id)
                }
            }
        }
    }

    fun lockFullVaultNow() {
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
                            pinnedObjects = emptyList(),
                            recentObjects = emptyList(),
                            filteredObjects = emptyList(),
                            tasks = emptyList(),
                            searchHits = emptyList(),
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
                            it.copy(
                                security = sec,
                                activeObject = if (sec.isLocked || dropConf) null else it.activeObject,
                            )
                        }
                        if (!sec.isLocked) {
                            loadBootstrapLocked(spaceId = _uiState.value.activeSpace?.id)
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
    }

    private fun loadBootstrapLocked(spaceId: String?) {
        val params = JSONObject().apply {
            if (!spaceId.isNullOrBlank()) put("spaceId", spaceId)
        }
        val payload = GapacitiesNative.rpcObject("bootWorkspace", params)
        val sec = GapacitiesParsers.parseSecurityStatus(payload.getJSONObject("security"))
        val bootJson = payload.optJSONObject("bootstrap")
        if (sec.isLocked || bootJson == null) {
            _uiState.update { it.copy(security = sec) }
            return
        }
        val boot = GapacitiesParsers.parseSpaceBootstrap(bootJson)
        val openTasksArr = GapacitiesNative.rpcArray(
            "listTasks",
            JSONObject().put("spaceId", boot.activeSpace.id).put("onlyOpen", true)
        )
        val openTasks = GapacitiesParsers.parseTaskList(openTasksArr)
        val sync = runCatching {
            GapacitiesParsers.parseSyncStatus(GapacitiesNative.rpcObject("getSyncStatus"))
        }.getOrNull()

        val filterTypeId = _uiState.value.selectedTypeFilterId
            ?.takeIf { tid -> boot.objectTypes.any { it.id == tid } }
        val filtered = if (filterTypeId != null) {
            GapacitiesParsers.parseObjectSummaryList(
                GapacitiesNative.rpcArray(
                    "listObjects",
                    JSONObject()
                        .put("spaceId", boot.activeSpace.id)
                        .put("typeId", filterTypeId)
                        .put("limit", 100)
                )
            )
        } else {
            boot.recentObjects
        }

        _uiState.update {
            it.copy(
                security = sec,
                spaces = boot.spaces,
                activeSpace = boot.activeSpace,
                objectTypes = boot.objectTypes,
                tags = boot.tags,
                collections = boot.collections,
                pinnedObjects = boot.pinnedObjects,
                recentObjects = boot.recentObjects,
                selectedTypeFilterId = filterTypeId,
                filteredObjects = filtered,
                openTaskCount = openTasks.size,
                tasks = if (it.tasksOnlyOpen) openTasks else it.tasks,
                syncStatus = sync ?: it.syncStatus,
                pendingJoinSasCode = when {
                    sync?.initialized == true -> null
                    !sync?.pendingJoinSas.isNullOrBlank() -> sync?.pendingJoinSas
                    else -> it.pendingJoinSasCode
                },
            )
        }
    }

    // =========================================================================
    // 2. Spaces, Home Filters, Quick Create & Triple-FTS5 Search
    // =========================================================================

    private fun refreshHomeQuietly() {
        viewModelScope.launch(Dispatchers.IO) {
            app.runtimeMutex.withLock {
                runCatching { loadBootstrapLocked(_uiState.value.activeSpace?.id) }
            }
        }
    }

    fun switchSpace(spaceId: String) {
        viewModelScope.launch {
            app.purgeTransientVisualMemoryAndSandbox()
            _uiState.update {
                it.copy(
                    showSpaceSwitcherSheet = false,
                    activeObject = null,
                    selectedTypeFilterId = null,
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
        viewModelScope.launch {
            withContext(Dispatchers.IO) {
                app.runtimeMutex.withLock {
                    runCatching {
                        val sp = GapacitiesParsers.parseSpace(
                            GapacitiesNative.rpcObject(
                                "createSpace",
                                JSONObject()
                                    .put("name", name.trim())
                                    .put("icon", icon.ifBlank { "🌌" })
                                    .put("color", color.ifBlank { "indigo" })
                                    .put("description", "")
                            )
                        )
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

    fun setTypeFilter(typeId: String?) {
        val sid = _uiState.value.activeSpace?.id ?: return
        _uiState.update { it.copy(selectedTypeFilterId = typeId) }
        viewModelScope.launch(Dispatchers.IO) {
            app.runtimeMutex.withLock {
                runCatching {
                    val objs = if (typeId == null) {
                        _uiState.value.recentObjects
                    } else {
                        GapacitiesParsers.parseObjectSummaryList(
                            GapacitiesNative.rpcArray(
                                "listObjects",
                                JSONObject()
                                    .put("spaceId", sid)
                                    .put("typeId", typeId)
                                    .put("limit", 100)
                            )
                        )
                    }
                    _uiState.update { it.copy(filteredObjects = objs) }
                }
            }
        }
    }

    fun quickCreateObject(typeId: String? = null, initialTitle: String = "") {
        val st = _uiState.value
        val sid = st.activeSpace?.id ?: return
        val chosenType = st.objectTypes.firstOrNull { it.id == typeId }
            ?: st.objectTypes.firstOrNull { it.slug == "page" }
            ?: st.objectTypes.firstOrNull()
            ?: return

        viewModelScope.launch {
            _uiState.update { it.copy(showQuickCreateSheet = false) }
            if (chosenType.slug == "daily_note") {
                openTodayDailyNote()
                return@launch
            }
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
                        _uiState.update { it.copy(activeObject = created, activeObjectRevisions = emptyList()) }
                    }.onFailure { e ->
                        _uiState.update { it.copy(bannerMessage = "オブジェクト作成エラー: ${e.message}") }
                    }
                }
            }
            scheduleForegroundAutoSync()
        }
    }

    fun updateSearchQuery(query: String) {
        _uiState.update { it.copy(searchQuery = query) }
        searchDebounceJob?.cancel()
        val sid = _uiState.value.activeSpace?.id ?: return
        if (query.isBlank()) {
            _uiState.update { it.copy(searchHits = emptyList()) }
            return
        }
        searchDebounceJob = viewModelScope.launch {
            delay(140L)
            withContext(Dispatchers.IO) {
                app.runtimeMutex.withLock {
                    runCatching {
                        val hits = GapacitiesParsers.parseSearchHits(
                            GapacitiesNative.rpcArray(
                                "searchObjects",
                                JSONObject()
                                    .put("spaceId", sid)
                                    .put("query", query.trim())
                                    .put("limit", 40)
                            )
                        )
                        _uiState.update { it.copy(searchHits = hits) }
                    }
                }
            }
        }
    }

    // =========================================================================
    // 3. Object Studio Editor, Blocks, Tags, Revisions & Conflict Recovery
    // =========================================================================

    fun openObject(objectId: String) {
        saveDebounceJob?.cancel()
        viewModelScope.launch {
            _uiState.update { it.copy(showSearchSheet = false) }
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
                            it.copy(
                                activeObject = detail,
                                activeObjectRevisions = revs,
                            )
                        }
                    }.onFailure { e ->
                        _uiState.update {
                            it.copy(bannerMessage = "オブジェクトを開けません（機密ロック中の可能性）: ${e.message}")
                        }
                    }
                }
            }
        }
    }

    fun closeActiveObject() {
        saveDebounceJob?.cancel()
        _uiState.update { it.copy(activeObject = null, activeObjectRevisions = emptyList()) }
        refreshHomeQuietly()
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
        if (propertyPatch != null) {
            val (k, v) = propertyPatch
            if (v == null || v.toString().isEmpty()) {
                propsJson.remove(k)
            } else {
                propsJson.put(k, v)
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
                    val (k, v) = propertyPatch
                    if (v == null || v.toString().isEmpty()) remove(k) else put(k, v.toString())
                }
            },
        )
        _uiState.update { it.copy(activeObject = current.copy(objectSummary = nextSummary)) }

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

    fun updateActiveBlocks(newBlocks: List<BlockUi>, immediate: Boolean = false) {
        val current = _uiState.value.activeObject ?: return
        val oid = current.objectSummary.id
        _uiState.update { it.copy(activeObject = current.copy(blocks = newBlocks)) }

        saveDebounceJob?.cancel()
        saveDebounceJob = viewModelScope.launch {
            if (!immediate) delay(320L)
            withContext(Dispatchers.IO) {
                app.runtimeMutex.withLock {
                    runCatching {
                        val arr = JSONArray()
                        newBlocks.forEach { arr.put(it.toBlockInputJson()) }
                        val saved = GapacitiesParsers.parseObjectDetail(
                            GapacitiesNative.rpcObject(
                                "saveObjectBlocks",
                                JSONObject()
                                    .put("objectId", oid)
                                    .put("blocks", arr)
                            )
                        )
                        _uiState.update { st ->
                            val cur = st.activeObject
                            if (cur != null && cur.objectSummary.id == oid) {
                                // Preserve live cursor text while adopting assigned IDs, sortKeys, revision & backlinks
                                val mergedBlocks = if (cur.blocks.size == saved.blocks.size) {
                                    cur.blocks.mapIndexed { idx, localBlk ->
                                        val srvBlk = saved.blocks[idx]
                                        localBlk.copy(
                                            id = srvBlk.id,
                                            sortKey = srvBlk.sortKey,
                                            position = srvBlk.position,
                                        )
                                    }
                                } else saved.blocks
                                st.copy(
                                    activeObject = saved.copy(blocks = mergedBlocks)
                                )
                            } else st
                        }
                    }.onFailure { e ->
                        _uiState.update { it.copy(bannerMessage = "ブロック保存エラー: ${e.message}") }
                    }
                }
            }
            scheduleForegroundAutoSync()
        }
    }

    fun toggleActiveObjectConfidential() {
        val current = _uiState.value.activeObject ?: return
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
        val oid = _uiState.value.activeObject?.objectSummary?.id ?: return
        viewModelScope.launch {
            withContext(Dispatchers.IO) {
                app.runtimeMutex.withLock {
                    runCatching {
                        GapacitiesNative.rpcObject("softDeleteObject", JSONObject().put("objectId", oid))
                        loadBootstrapLocked(_uiState.value.activeSpace?.id)
                        _uiState.update {
                            it.copy(activeObject = null, bannerMessage = "ゴミ箱へ移動しました。")
                        }
                    }
                }
            }
        }
    }

    fun loadActiveObjectRevisions() {
        val oid = _uiState.value.activeObject?.objectSummary?.id ?: return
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
        val oid = _uiState.value.activeObject?.objectSummary?.id ?: return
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
        val oid = _uiState.value.activeObject?.objectSummary?.id ?: return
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
                        it.copy(activeObject = detail, activeObjectRevisions = emptyList())
                    }
                }
            }
        }
    }

    fun createTagAndAttachToActive(name: String, color: String) {
        val sid = _uiState.value.activeSpace?.id ?: return
        val active = _uiState.value.activeObject ?: return
        if (name.isBlank()) return
        viewModelScope.launch(Dispatchers.IO) {
            app.runtimeMutex.withLock {
                runCatching {
                    val tag = GapacitiesParsers.parseTag(
                        GapacitiesNative.rpcObject(
                            "createTag",
                            JSONObject()
                                .put("spaceId", sid)
                                .put("name", name.trim())
                                .put("color", color)
                                .put("description", "")
                        )
                    )
                    loadBootstrapLocked(sid)
                    val nextTags = (active.objectSummary.tagIds + tag.id).distinct()
                    withContext(Dispatchers.Main) {
                        updateActiveObjectMetaDraft(tagIds = nextTags)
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

                withContext(Dispatchers.IO) {
                    app.runtimeMutex.withLock {
                        val rawAssetJson = GapacitiesNative.nativeStoreSanitizedImageBytes(
                            spaceId = sid,
                            displayName = cleanName,
                            isConfidential = isConf,
                            sanitizedBytes = sanitized.cleanPngBytes,
                        )
                        val asset = GapacitiesParsers.parseFileAsset(
                            GapacitiesNative.parseEnvelopeObject(rawAssetJson)
                        )
                        sanitized.bitmap?.let { bmp ->
                            app.cdrBitmapCache.put(asset.id, bmp)
                        }

                        val imgBlock = BlockUi(
                            id = "",
                            objectId = active.objectSummary.id,
                            position = active.blocks.size.toLong(),
                            sortKey = "",
                            blockType = "image",
                            content = cleanName,
                            checked = false,
                            mediaId = asset.id,
                            assetId = null,
                            calloutIcon = null,
                            codeLanguage = null,
                            rawPropsJson = JSONObject().put("mediaId", asset.id).toString(),
                        )
                        val nextBlocks = active.blocks + imgBlock
                        val arr = JSONArray()
                        nextBlocks.forEach { arr.put(it.toBlockInputJson()) }
                        val saved = GapacitiesParsers.parseObjectDetail(
                            GapacitiesNative.rpcObject(
                                "saveObjectBlocks",
                                JSONObject()
                                    .put("objectId", active.objectSummary.id)
                                    .put("blocks", arr)
                            )
                        )
                        _uiState.update {
                            it.copy(
                                activeObject = saved,
                                renderedBitmapsVersion = it.renderedBitmapsVersion + 1,
                                bannerMessage = "隔離CDRサンドボックスでEXIF/メタデータを完全除去して画像を追加しました。",
                            )
                        }
                    }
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
                withContext(Dispatchers.IO) {
                    val displayName = resolveUriDisplayName(uri)
                    val pfd = app.contentResolver.openFileDescriptor(uri, "r")
                        ?: error("ファイル記述子を取得できません。")
                    // Detach raw FD; Rust `adopt_verified_external_fd` takes ownership & verifies `st_uid != getuid()`!
                    val detachedFd = pfd.detachFd()

                    app.runtimeMutex.withLock {
                        val rawAsset = GapacitiesNative.nativeIngestDetachedSafFd(
                            spaceId = sid,
                            detachedFd = detachedFd,
                            displayName = displayName,
                            isConfidential = isConf,
                        )
                        val asset = GapacitiesParsers.parseFileAsset(
                            GapacitiesNative.parseEnvelopeObject(rawAsset)
                        )
                        val attBlock = BlockUi(
                            id = "",
                            objectId = active.objectSummary.id,
                            position = active.blocks.size.toLong(),
                            sortKey = "",
                            blockType = "attachment",
                            content = asset.displayName,
                            checked = false,
                            mediaId = null,
                            assetId = asset.id,
                            calloutIcon = null,
                            codeLanguage = null,
                            rawPropsJson = JSONObject().put("assetId", asset.id).toString(),
                        )
                        val nextBlocks = active.blocks + attBlock
                        val arr = JSONArray()
                        nextBlocks.forEach { arr.put(it.toBlockInputJson()) }
                        val saved = GapacitiesParsers.parseObjectDetail(
                            GapacitiesNative.rpcObject(
                                "saveObjectBlocks",
                                JSONObject()
                                    .put("objectId", active.objectSummary.id)
                                    .put("blocks", arr)
                            )
                        )
                        _uiState.update {
                            it.copy(
                                activeObject = saved,
                                bannerMessage = "SAF FD検証（UID境界チェック）を通過し暗号化保存しました。",
                            )
                        }
                    }
                }
            } catch (t: Throwable) {
                _uiState.update { it.copy(bannerMessage = "添付取り込みエラー: ${t.message}") }
            } finally {
                _uiState.update { it.copy(isBusy = false) }
            }
        }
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
                    _uiState.value.activeObject?.objectSummary?.id?.let { oid ->
                        withContext(Dispatchers.IO) {
                            app.runtimeMutex.withLock {
                                val refreshed = GapacitiesParsers.parseObjectDetail(
                                    GapacitiesNative.rpcObject(
                                        "getObjectDetail",
                                        JSONObject().put("objectId", oid)
                                    )
                                )
                                _uiState.update { it.copy(activeObject = refreshed) }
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
                        _uiState.value.activeObject?.objectSummary?.id?.let { oid ->
                            val refreshed = GapacitiesParsers.parseObjectDetail(
                                GapacitiesNative.rpcObject(
                                    "getObjectDetail",
                                    JSONObject().put("objectId", oid)
                                )
                            )
                            _uiState.update {
                                it.copy(
                                    activeObject = refreshed,
                                    bannerMessage = "R2から暗号化チャンクを検証付きで取得しました。",
                                )
                            }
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

    // =========================================================================
    // 5. Daily Notes, Calendar & Tasks Hub
    // =========================================================================

    fun openTodayDailyNote() {
        openDailyNoteForDate(LocalDate.now().toString())
    }

    fun openDailyNoteForDate(dateIso: String) {
        val sid = _uiState.value.activeSpace?.id ?: return
        viewModelScope.launch(Dispatchers.IO) {
            app.runtimeMutex.withLock {
                runCatching {
                    val detail = GapacitiesParsers.parseObjectDetail(
                        GapacitiesNative.rpcObject(
                            "getOrCreateDailyNote",
                            JSONObject().put("spaceId", sid).put("date", dateIso)
                        )
                    )
                    loadBootstrapLocked(sid)
                    _uiState.update { it.copy(activeObject = detail, activeObjectRevisions = emptyList()) }
                }.onFailure { e ->
                    _uiState.update { it.copy(bannerMessage = "デイリーノート取得失敗: ${e.message}") }
                }
            }
        }
    }

    fun loadCalendarForSelectedDate(dateIso: String) {
        val sid = _uiState.value.activeSpace?.id ?: return
        val localDate = runCatching { LocalDate.parse(dateIso) }.getOrDefault(LocalDate.now())
        val ym = YearMonth.from(localDate)
        val start = ym.atDay(1).toString()
        val end = ym.atEndOfMonth().toString()

        _uiState.update {
            it.copy(selectedDate = localDate.toString(), calendarYearMonth = ym.toString())
        }
        viewModelScope.launch(Dispatchers.IO) {
            app.runtimeMutex.withLock {
                runCatching {
                    val days = GapacitiesParsers.parseCalendarRange(
                        GapacitiesNative.rpcArray(
                            "getCalendarRange",
                            JSONObject()
                                .put("spaceId", sid)
                                .put("startDate", start)
                                .put("endDate", end)
                        )
                    )
                    val detail = GapacitiesParsers.parseCalendarDayDetail(
                        GapacitiesNative.rpcObject(
                            "getCalendarDay",
                            JSONObject()
                                .put("spaceId", sid)
                                .put("date", localDate.toString())
                        )
                    )
                    _uiState.update {
                        it.copy(calendarDays = days, selectedDayDetail = detail)
                    }
                }
            }
        }
    }

    fun shiftCalendarMonth(deltaMonths: Long) {
        val curYm = runCatching { YearMonth.parse(_uiState.value.calendarYearMonth) }
            .getOrDefault(YearMonth.now())
        val nextYm = curYm.plusMonths(deltaMonths)
        loadCalendarForSelectedDate(nextYm.atDay(1).toString())
    }

    fun loadTasks(onlyOpen: Boolean) {
        val sid = _uiState.value.activeSpace?.id ?: return
        _uiState.update { it.copy(tasksOnlyOpen = onlyOpen) }
        viewModelScope.launch(Dispatchers.IO) {
            app.runtimeMutex.withLock {
                runCatching {
                    val list = GapacitiesParsers.parseTaskList(
                        GapacitiesNative.rpcArray(
                            "listTasks",
                            JSONObject().put("spaceId", sid).put("onlyOpen", onlyOpen)
                        )
                    )
                    val openCount = if (onlyOpen) list.size else list.count { !it.completed }
                    _uiState.update { it.copy(tasks = list, openTaskCount = openCount) }
                }
            }
        }
    }

    fun toggleTaskItem(task: TaskItemUi) {
        viewModelScope.launch(Dispatchers.IO) {
            app.runtimeMutex.withLock {
                runCatching {
                    val req = JSONObject()
                        .put("source", task.source)
                        .put("objectId", task.objectId)
                        .put("completed", !task.completed)
                    if (task.blockId != null) req.put("blockId", task.blockId)
                    GapacitiesNative.rpcObject("toggleTask", req)
                }
            }
            loadTasks(_uiState.value.tasksOnlyOpen)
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
            runQuietAutoSync()
        }
    }

    private suspend fun runQuietAutoSync() {
        val snap = _uiState.value
        if (snap.isBooting || snap.isBusy || snap.isAutoSyncing) return
        if (snap.security?.isLocked != false) return

        _uiState.update { it.copy(isAutoSyncing = true) }
        try {
            withContext(Dispatchers.IO) {
                val canRun = app.runtimeMutex.withLock {
                    val sec = GapacitiesNative.rpcObject("getSecurityStatus")
                    if (sec.optBoolean("isLocked", true) || sec.optBoolean("recoveryMode", false)) {
                        false
                    } else {
                        val st = GapacitiesParsers.parseSyncStatus(
                            GapacitiesNative.rpcObject("getSyncStatus")
                        )
                        _uiState.update { it.copy(syncStatus = st) }
                        st.initialized && st.quarantinedReason == null
                    }
                }
                if (!canRun) return@withContext

                // Non-blocking network sync (`sync_now_shared` releases Rust lock during HTTP)
                val rep = GapacitiesParsers.parseSyncCycleReport(
                    GapacitiesNative.rpcObject("syncNow")
                )
                app.runtimeMutex.withLock {
                    val sync = GapacitiesParsers.parseSyncStatus(
                        GapacitiesNative.rpcObject("getSyncStatus")
                    )
                    if (rep.pulledCommits > 0 || rep.appliedNormalOps > 0 || rep.appliedConfidentialOps > 0) {
                        loadBootstrapLocked(_uiState.value.activeSpace?.id)
                        val openObj = _uiState.value.activeObject
                        if (openObj != null && saveDebounceJob?.isActive != true) {
                            runCatching {
                                val fresh = GapacitiesParsers.parseObjectDetail(
                                    GapacitiesNative.rpcObject(
                                        "getObjectDetail",
                                        JSONObject().put("objectId", openObj.objectSummary.id)
                                    )
                                )
                                if (fresh.objectSummary.revision > openObj.objectSummary.revision) {
                                    _uiState.update { it.copy(activeObject = fresh) }
                                }
                            }
                        }
                    }
                    _uiState.update {
                        it.copy(
                            syncStatus = sync,
                            lastSyncReport = rep,
                        )
                    }
                }
            }
        } catch (_: Throwable) {
            // Transient offline errors during background auto-sync are retried quietly
        } finally {
            _uiState.update { it.copy(isAutoSyncing = false) }
        }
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
                if (cur.isBusy || cur.security?.isLocked != false) continue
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
            _uiState.update { it.copy(isBusy = true) }
            try {
                withContext(Dispatchers.IO) {
                    // Non-blocking R2 sync outside `app.runtimeMutex`
                    val rep = GapacitiesParsers.parseSyncCycleReport(
                        GapacitiesNative.rpcObject("syncNow")
                    )
                    app.runtimeMutex.withLock {
                        val sync = GapacitiesParsers.parseSyncStatus(
                            GapacitiesNative.rpcObject("getSyncStatus")
                        )
                        loadBootstrapLocked(_uiState.value.activeSpace?.id)
                        _uiState.update {
                            it.copy(
                                syncStatus = sync,
                                lastSyncReport = rep,
                                bannerMessage = "R2同期完了 (HEAD #${rep.headSeq} / 受信:${rep.pulledCommits} / 競合退避:${rep.conflictBackupsCreated})",
                            )
                        }
                    }
                }
            } catch (t: Throwable) {
                _uiState.update { it.copy(bannerMessage = "R2同期エラー: ${t.message}") }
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
}
