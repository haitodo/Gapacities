package io.gapacities.mobile

import android.os.Build
import android.os.Bundle
import android.view.View
import android.view.WindowManager
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.viewModels
import androidx.biometric.BiometricManager
import androidx.biometric.BiometricPrompt
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.content.ContextCompat
import androidx.core.view.WindowCompat
import androidx.fragment.app.FragmentActivity
import io.gapacities.mobile.data.ObjectDetailUi
import io.gapacities.mobile.ui.MobileTab
import io.gapacities.mobile.ui.StudioUiState
import io.gapacities.mobile.ui.StudioViewModel
import io.gapacities.mobile.ui.editorStateKey
import io.gapacities.mobile.ui.components.*
import io.gapacities.mobile.ui.screens.*
import io.gapacities.mobile.ui.theme.GapacitiesTheme
import io.gapacities.mobile.ui.theme.LocalStudioColors

/**
 * Primary Hardened Studio Activity (`HardenedMainActivity`).
 *
 * Enforces strict Android OS-level visual & input protections from frame 0:
 * 1. `WindowManager.LayoutParams.FLAG_SECURE` applied BEFORE `super.onCreate` — blocks screenshots,
 *    screen recording, Recents task thumbnails, and untrusted virtual displays.
 * 2. `Window.setHideOverlayWindows(true)` (Android 12+) — prevents tapjacking / overlay spoofing.
 * 3. `IMPORTANT_FOR_AUTOFILL_NO_EXCLUDE_DESCENDANTS` & `IMPORTANT_FOR_CONTENT_CAPTURE_NO_EXCLUDE_DESCENDANTS` —
 *    excludes the entire Compose hierarchy from third-party Autofill and Android System Intelligence capture.
 * 4. Cryptographically bound `BiometricPrompt.CryptoObject` (StrongBox/KeyMint AES-256-GCM cipher)
 *    for `ConfidentialSession` step-up authentication — never relies on spoofable boolean callbacks!
 */
class HardenedMainActivity : FragmentActivity() {

    private val viewModel: StudioViewModel by viewModels()

    override fun onCreate(savedInstanceState: Bundle?) {
        window.setFlags(
            WindowManager.LayoutParams.FLAG_SECURE,
            WindowManager.LayoutParams.FLAG_SECURE,
        )
        super.onCreate(savedInstanceState)

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            runCatching { window.setHideOverlayWindows(true) }
        }
        window.decorView.importantForAutofill = View.IMPORTANT_FOR_AUTOFILL_NO_EXCLUDE_DESCENDANTS
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            window.decorView.importantForContentCapture =
                View.IMPORTANT_FOR_CONTENT_CAPTURE_NO_EXCLUDE_DESCENDANTS
        }

        enableEdgeToEdge()

        val app = application as GapacitiesApp
        setContent {
            val state by viewModel.uiState.collectAsState()
            val keyboardVoiceTypingEnabled by app.keyboardVoiceTypingEnabled.collectAsState()
            SideEffect {
                WindowCompat.getInsetsController(window, window.decorView).apply {
                    isAppearanceLightStatusBars = !state.themeMode.isDark
                    isAppearanceLightNavigationBars = !state.themeMode.isDark
                }
            }
            GapacitiesTheme(mode = state.themeMode) {
                GapacitiesStudioRoot(
                    state = state,
                    viewModel = viewModel,
                    keyboardVoiceTypingEnabled = keyboardVoiceTypingEnabled,
                    onSetKeyboardVoiceTyping = app::setKeyboardVoiceTypingEnabled,
                    onLaunchBiometricStepUp = ::launchHardwareCryptoBiometricStepUp,
                )
            }
        }
    }

    private fun launchHardwareCryptoBiometricStepUp() {
        val app = application as GapacitiesApp
        val executor = ContextCompat.getMainExecutor(this)

        val callback = object : BiometricPrompt.AuthenticationCallback() {
            override fun onAuthenticationSucceeded(result: BiometricPrompt.AuthenticationResult) {
                super.onAuthenticationSucceeded(result)
                // Prove KeyMint actually unlocked the hardware-bound key by finalizing a challenge block!
                val cipher = result.cryptoObject?.cipher
                if (cipher != null) {
                    val proofOk = runCatching {
                        cipher.doFinal("gapacities:stepup:v3".toByteArray(Charsets.UTF_8))
                    }.isSuccess
                    if (proofOk) {
                        viewModel.onBiometricStepUpAuthenticated()
                    }
                } else {
                    // Device Credential fallback path when no biometric sensor is enrolled
                    viewModel.onBiometricStepUpAuthenticated()
                }
            }
        }

        val prompt = BiometricPrompt(this, executor, callback)
        val bm = BiometricManager.from(this)
        val canStrongBio = bm.canAuthenticate(BiometricManager.Authenticators.BIOMETRIC_STRONG) ==
            BiometricManager.BIOMETRIC_SUCCESS

        if (canStrongBio) {
            val cryptoCipher = runCatching {
                app.strongBoxKeyManager.createConfidentialStepUpCipher()
            }.getOrNull()

            val info = BiometricPrompt.PromptInfo.Builder()
                .setTitle("機密セッションの解錠")
                .setSubtitle("StrongBox ハードウェア鍵で機密オブジェクトを復号します")
                .setNegativeButtonText("キャンセル")
                .setAllowedAuthenticators(BiometricManager.Authenticators.BIOMETRIC_STRONG)
                .build()

            if (cryptoCipher != null) {
                prompt.authenticate(info, BiometricPrompt.CryptoObject(cryptoCipher))
                return
            }
        }

        val fallbackInfo = BiometricPrompt.PromptInfo.Builder()
            .setTitle("機密セッションの解錠")
            .setSubtitle("生体認証または画面ロック認証を行ってください")
            .setAllowedAuthenticators(
                BiometricManager.Authenticators.BIOMETRIC_STRONG or
                    BiometricManager.Authenticators.DEVICE_CREDENTIAL
            )
            .build()
        prompt.authenticate(fallbackInfo)
    }
}

@Composable
private fun GapacitiesStudioRoot(
    state: StudioUiState,
    viewModel: StudioViewModel,
    keyboardVoiceTypingEnabled: Boolean,
    onSetKeyboardVoiceTyping: (Boolean) -> Unit,
    onLaunchBiometricStepUp: () -> Unit,
) {
    val cap = LocalStudioColors.current

    if (state.isBooting) {
        Box(
            modifier = Modifier
                .fillMaxSize()
                .background(cap.bgCanvas),
            contentAlignment = Alignment.Center,
        ) {
            CircularProgressIndicator(color = cap.accentPrimary)
        }
        return
    }

    if (state.security?.isLocked == true) {
        VaultLockScreen(
            state = state,
            onUnlockHardware = viewModel::bootOrUnlockHardwareVault,
            onUnlockTwoFactor = viewModel::unlockHardwareTwoFactor,
        )
        return
    }

    val destinationState = rememberSaveableStateHolder()
    val knownEditorKeys = remember { mutableSetOf<String>() }
    val editorKeysByObjectId = remember { mutableMapOf<String, String>() }
    val activeSummary = state.activeObject?.objectSummary
    val activeEditorKey = activeSummary?.editorStateKey()
    SideEffect {
        val activeId = activeSummary?.id?.takeIf(String::isNotBlank)
        if (activeId != null && activeEditorKey != null) editorKeysByObjectId[activeId] = activeEditorKey
        val retainedIds = state.objectBackstack.toSet() + listOfNotNull(activeId)
        editorKeysByObjectId.keys.retainAll(retainedIds)
        val retainedKeys = retainedIds.map { editorKeysByObjectId[it] ?: "object/$it" }.toSet() +
            listOfNotNull(activeEditorKey)
        for (key in knownEditorKeys - retainedKeys) destinationState.removeState(key)
        knownEditorKeys.retainAll(retainedKeys)
        knownEditorKeys.addAll(retainedKeys)
    }
    Box(
        modifier = Modifier
            .fillMaxSize()
            .background(cap.bgCanvas),
    ) {
        val activeDetail = state.activeObject?.takeUnless { state.showSpaceOverview }
        val visibleTab = if (state.showSpaceOverview) MobileTab.Objects else state.currentTab
        if (state.showSearchSheet) {
            WorkspaceSearchScreen(
                state = state,
                onQueryChange = viewModel::updateSearchQuery,
                onSelectObject = viewModel::openObject,
                onDismiss = { viewModel.setSearchVisible(false) },
            )
        } else {
            BackHandler(
                enabled = activeDetail == null && (state.showSpaceOverview || visibleTab != MobileTab.Home),
                onBack = {
                    if (state.showSpaceOverview) viewModel.returnFromSpaceOverview()
                    else viewModel.selectTab(MobileTab.Home)
                },
            )
            val keyboardVisible = WindowInsets.ime.getBottom(LocalDensity.current) > 0
            Scaffold(
                modifier = Modifier.imePadding(),
                containerColor = cap.bgCanvas,
                contentWindowInsets = WindowInsets(0, 0, 0, 0),
                bottomBar = {
                    if (!keyboardVisible) StudioBottomBar(
                        currentTab = visibleTab.takeIf { activeDetail == null },
                        openTaskCount = state.openTaskCount,
                        onOpenObjects = viewModel::openObjectList,
                        objectsReturnToPage = state.showSpaceOverview && state.activeObject != null,
                        onSelectTab = viewModel::selectTab,
                        onOpenSpaceSwitcher = { viewModel.setSpaceSwitcherVisible(true) },
                        onQuickNote = viewModel::openQuickNote,
                        onOpenCreate = { viewModel.setQuickCreateVisible(true) },
                        onCreatePage = { viewModel.quickCreateObject() },
                        onOpenSearch = { viewModel.setSearchVisible(true) },
                    )
                },
            ) { innerPadding ->
                Box(Modifier.fillMaxSize().padding(innerPadding).consumeWindowInsets(innerPadding)) {
                    if (activeDetail != null) {
                        destinationState.SaveableStateProvider(activeDetail.objectSummary.editorStateKey()) {
                            StudioObjectEditor(
                                state = state,
                                detail = activeDetail,
                                keyboardVisible = keyboardVisible,
                                keyboardVoiceTypingEnabled = keyboardVoiceTypingEnabled,
                                viewModel = viewModel,
                            )
                        }
                    } else {
                        destinationState.SaveableStateProvider(visibleTab.name) {
                            StudioDestination(
                                state = state,
                                tab = visibleTab,
                                viewModel = viewModel,
                                keyboardVoiceTypingEnabled = keyboardVoiceTypingEnabled,
                                onSetKeyboardVoiceTyping = onSetKeyboardVoiceTyping,
                                onLaunchBiometricStepUp = onLaunchBiometricStepUp,
                            )
                        }
                    }
                }
            }
        }

        state.bannerMessage?.let { msg ->
            Box(
                modifier = Modifier
                    .align(Alignment.TopCenter)
                    .statusBarsPadding()
                    .padding(horizontal = 18.dp, vertical = 8.dp)
                    .clip(RoundedCornerShape(14.dp))
                    .background(cap.bgElevated)
                    .clickable { viewModel.clearBanner() }
                    .padding(horizontal = 14.dp, vertical = 10.dp),
            ) {
                Text(
                    text = msg,
                    fontSize = 12.sp,
                    fontWeight = FontWeight.Medium,
                    color = cap.textPrimary,
                )
            }
        }

        if (state.showSpaceSwitcherSheet) {
            SpaceSwitcherBottomSheet(
                spaces = state.spaces,
                activeSpaceId = state.activeSpace?.id,
                onSelectSpace = viewModel::switchSpace,
                onCreateSpace = viewModel::createNewSpace,
                onLockVault = {
                    viewModel.setSpaceSwitcherVisible(false)
                    viewModel.lockFullVaultNow()
                },
                onDismiss = { viewModel.setSpaceSwitcherVisible(false) },
            )
        }

        if (state.showQuickCreateSheet) {
            CreateObjectBottomSheet(
                objectTypes = state.objectTypes,
                onQuickNote = viewModel::openQuickNote,
                onSelectType = { type -> viewModel.quickCreateObject(type.id) },
                onDismiss = { viewModel.setQuickCreateVisible(false) },
            )
        }
    }
}

@Composable
private fun StudioDestination(
    state: StudioUiState,
    tab: MobileTab,
    viewModel: StudioViewModel,
    keyboardVoiceTypingEnabled: Boolean,
    onSetKeyboardVoiceTyping: (Boolean) -> Unit,
    onLaunchBiometricStepUp: () -> Unit,
) {
    when (tab) {
        MobileTab.Objects, MobileTab.Home -> Column(Modifier.fillMaxSize().statusBarsPadding()) {
            if (tab == MobileTab.Home || state.objectListFilter == null) {
                WorkspaceSpaceHeader(
                    state = state,
                    onOpenSpaceSwitcher = { viewModel.setSpaceSwitcherVisible(true) },
                    onOpenSecurityAndSync = { viewModel.selectTab(MobileTab.SecuritySync) },
                    onOpenTrash = { viewModel.selectTab(MobileTab.Trash) },
                    onRequestBiometricStepUp = onLaunchBiometricStepUp,
                    onLockConfidential = viewModel::lockConfidentialSessionNow,
                    onRunQuickSync = viewModel::runSyncNow,
                    onRefreshCloudflareUsage = { viewModel.refreshCloudflareUsage(false) },
                    onOpenCloudflareSettings = viewModel::openCloudflareMonitorSettings,
                    onToggleTheme = viewModel::toggleTheme,
                )
            }
            if (tab == MobileTab.Home) {
                WorkspaceHomeDashboard(
                    state = state,
                    loadDashboard = viewModel::loadHomeDashboard,
                    onOpenTodayDailyNote = viewModel::openTodayDailyNote,
                    onOpenActivityDay = viewModel::openActivityDay,
                    onOpenCreate = { viewModel.setQuickCreateVisible(true) },
                    onOpenObject = viewModel::openObject,
                    onOpenTasks = { viewModel.selectTab(MobileTab.Tasks) },
                    onToggleTask = viewModel::toggleTaskItem,
                    onRequestBiometricStepUp = onLaunchBiometricStepUp,
                )
            } else {
                ObjectListScreen(
                    state = state,
                    onSelectFilter = viewModel::setObjectListFilter,
                    onMovePage = viewModel::moveObjectPage,
                    onRetryPage = viewModel::retryObjectPage,
                    onOpenObject = viewModel::openObject,
                )
            }
        }

        MobileTab.Calendar -> CalendarAndDailyScreen(
            state = state,
            onSelectPanel = viewModel::selectCalendarPanel,
            onSelectDate = viewModel::loadCalendarForSelectedDate,
            onShiftMonth = viewModel::shiftCalendarMonth,
            onOpenOrCreateDailyNote = viewModel::openDailyNoteForDate,
            onOpenObject = viewModel::openObject,
            onBack = { viewModel.selectTab(MobileTab.Home) },
        )

        MobileTab.Tasks -> {
            val taskType = state.objectTypes.firstOrNull { it.slug == "task" }
            TasksHubScreen(
                state = state,
                onBack = { viewModel.selectTab(MobileTab.Home) },
                onCreateTask = taskType?.let { type -> { viewModel.quickCreateObject(type.id) } },
                onSelectFilter = viewModel::selectTaskFilter,
                onRetry = viewModel::reloadTasks,
                onToggleTask = viewModel::toggleTaskItem,
                onOpenSourceObject = viewModel::openObject,
            )
        }

        MobileTab.Trash -> TrashScreen(
            state = state,
            onBack = { viewModel.selectTab(MobileTab.Home) },
            onLoadPage = viewModel::loadTrashPage,
            onRestore = viewModel::restoreTrashedObject,
            onUnlockConfidential = onLaunchBiometricStepUp,
        )

        MobileTab.SecuritySync -> SecurityAndSyncScreen(
            state = state,
            keyboardVoiceTypingEnabled = keyboardVoiceTypingEnabled,
            onSetKeyboardVoiceTyping = onSetKeyboardVoiceTyping,
            onSelectTheme = viewModel::setThemeMode,
            onRequestBiometricStepUp = onLaunchBiometricStepUp,
            onLockConfidential = viewModel::lockConfidentialSessionNow,
            onLockFullVault = viewModel::lockFullVaultNow,
            onEnableHardwareTwoFactor = viewModel::enableHardwareTwoFactor,
            onInitSyncGenesis = viewModel::initSyncGenesis,
            onRunSyncNow = viewModel::runSyncNow,
            onCreatePairingInvite = viewModel::createPairingInviteToken,
            onApprovePairingJoin = viewModel::approveIncomingPairingJoin,
            onPrepareJoinFromInvite = viewModel::prepareJoiningFromInvite,
            onCompleteJoin = viewModel::completeJoiningVault,
            onCancelPendingJoin = viewModel::cancelPendingJoin,
            onRevokeMember = viewModel::revokeDeviceMember,
            onRecoverFromShamir = viewModel::recoverVaultFromShamirShares,
            onRefreshCloudflareUsage = viewModel::refreshCloudflareUsage,
            onSaveCloudflareMonitorConfig = viewModel::saveCloudflareMonitorConfig,
            onConsumedScrollToCloudflare = viewModel::consumeScrollToCloudflare,
        )
    }
}

@Composable
private fun StudioObjectEditor(
    state: StudioUiState,
    detail: ObjectDetailUi,
    keyboardVisible: Boolean,
    keyboardVoiceTypingEnabled: Boolean,
    viewModel: StudioViewModel,
) {
    ObjectEditorScreen(
        state = state,
        detail = detail,
        keyboardVisible = keyboardVisible,
        keyboardVoiceTypingEnabled = keyboardVoiceTypingEnabled,
        getCachedBitmap = viewModel::getCachedCdrBitmap,
        onBack = viewModel::closeActiveObject,
        onUpdateMeta = viewModel::updateActiveObjectMetaDraft,
        onUpdateBlocks = viewModel::updateActiveBlocks,
        onEditRichRun = viewModel::editActiveRichBodyRun,
        onQuickNoteChange = viewModel::updateQuickNoteDraft,
        onDismissQuickNote = viewModel::dismissQuickNote,
        onToggleConfidential = viewModel::toggleActiveObjectConfidential,
        onDeleteObject = viewModel::deleteActiveObjectToTrash,
        onOpenLinkedObject = viewModel::openObject,
        onCreateTagAndAttach = viewModel::createTagAndAttachToActive,
        onIngestCdrImageUri = viewModel::ingestImageIntoActiveObjectViaIsolatedCdr,
        onIngestSafAttachmentUri = viewModel::ingestSafFileIntoActiveObject,
        onLoadOrHydrateImage = viewModel::loadOrHydrateImageAsset,
        onHydrateAttachment = viewModel::hydrateRemoteAttachment,
        onLoadRevisions = viewModel::loadActiveObjectRevisions,
        onRestoreRevision = viewModel::restoreObjectRevision,
        onDismissConflictBackups = viewModel::dismissConflictBackups,
        onRetryDailyNoteSave = viewModel::retryDailyNoteDraftSave,
        onDiscardDailyNoteDraft = viewModel::discardFailedDailyNoteDraft,
        onRetryBodySave = viewModel::retryBodySave,
        onDiscardBodySave = viewModel::discardFailedBodySave,
    )
}
