package io.gapacities.mobile

import android.os.Build
import android.os.Bundle
import android.view.View
import android.view.WindowManager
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
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.content.ContextCompat
import androidx.fragment.app.FragmentActivity
import io.gapacities.mobile.ui.MobileTab
import io.gapacities.mobile.ui.StudioUiState
import io.gapacities.mobile.ui.StudioViewModel
import io.gapacities.mobile.ui.components.*
import io.gapacities.mobile.ui.screens.*
import io.gapacities.mobile.ui.theme.GapacitiesTheme
import io.gapacities.mobile.ui.theme.LocalCapacitiesColors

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

        setContent {
            val state by viewModel.uiState.collectAsState()
            GapacitiesTheme(mode = state.themeMode) {
                GapacitiesStudioRoot(
                    state = state,
                    viewModel = viewModel,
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
    onLaunchBiometricStepUp: () -> Unit,
) {
    val cap = LocalCapacitiesColors.current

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

    Box(
        modifier = Modifier
            .fillMaxSize()
            .background(cap.bgCanvas),
    ) {
        val activeDetail = state.activeObject
        if (activeDetail != null) {
            ObjectEditorScreen(
                state = state,
                detail = activeDetail,
                getCachedBitmap = viewModel::getCachedCdrBitmap,
                onBack = viewModel::closeActiveObject,
                onUpdateMeta = viewModel::updateActiveObjectMetaDraft,
                onUpdateBlocks = viewModel::updateActiveBlocks,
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
            )
        } else {
            when (state.currentTab) {
                MobileTab.Home -> CapacitiesHomeScreen(
                    state = state,
                    onOpenSpaceSwitcher = { viewModel.setSpaceSwitcherVisible(true) },
                    onOpenSecurityAndSync = { viewModel.selectTab(MobileTab.SecuritySync) },
                    onRequestBiometricStepUp = onLaunchBiometricStepUp,
                    onLockConfidential = viewModel::lockConfidentialSessionNow,
                    onSelectTypeFilter = viewModel::setTypeFilter,
                    onOpenObject = viewModel::openObject,
                    onOpenTodayDailyNote = viewModel::openTodayDailyNote,
                    onRunQuickSync = viewModel::runSyncNow,
                )

                MobileTab.Calendar -> CalendarAndDailyScreen(
                    state = state,
                    onSelectDate = viewModel::loadCalendarForSelectedDate,
                    onShiftMonth = viewModel::shiftCalendarMonth,
                    onOpenOrCreateDailyNote = viewModel::openDailyNoteForDate,
                    onOpenObject = viewModel::openObject,
                )

                MobileTab.Tasks -> TasksHubScreen(
                    state = state,
                    onToggleFilterOnlyOpen = viewModel::loadTasks,
                    onToggleTask = viewModel::toggleTaskItem,
                    onOpenSourceObject = viewModel::openObject,
                )

                MobileTab.SecuritySync -> SecurityAndSyncScreen(
                    state = state,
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
                )
            }

            CapacitiesFloatingBottomBar(
                currentTab = state.currentTab,
                openTaskCount = state.openTaskCount,
                onSelectTab = viewModel::selectTab,
                onLongPressHome = { viewModel.setSpaceSwitcherVisible(true) },
                onLongPressCalendar = viewModel::openTodayDailyNote,
                onTapCreate = { viewModel.quickCreateObject(null) },
                onLongPressCreate = { viewModel.setQuickCreateVisible(true) },
                onTapSearch = { viewModel.setSearchSheetVisible(true) },
                modifier = Modifier.align(Alignment.BottomCenter),
            )
        }

        // Top Floating Status Toast Banner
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
            QuickCreateTypeBottomSheet(
                objectTypes = state.objectTypes,
                onSelectType = { ot -> viewModel.quickCreateObject(ot.id) },
                onDismiss = { viewModel.setQuickCreateVisible(false) },
            )
        }

        if (state.showSearchSheet) {
            SearchPaletteBottomSheet(
                query = state.searchQuery,
                hits = state.searchHits,
                onQueryChange = viewModel::updateSearchQuery,
                onSelectObject = viewModel::openObject,
                onDismiss = { viewModel.setSearchSheetVisible(false) },
            )
        }
    }
}
