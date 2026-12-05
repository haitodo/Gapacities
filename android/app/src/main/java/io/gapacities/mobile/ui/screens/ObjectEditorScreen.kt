package io.gapacities.mobile.ui.screens

import android.graphics.Bitmap
import android.net.Uri
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.MergeType
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import io.gapacities.mobile.data.*
import io.gapacities.mobile.ui.StudioUiState
import io.gapacities.mobile.ui.editorStateKey
import io.gapacities.mobile.ui.components.CapacitiesSheetDragHandle
import io.gapacities.mobile.ui.components.HardenedIncognitoEditText
import io.gapacities.mobile.ui.components.StudioHeader
import io.gapacities.mobile.ui.components.StudioHeaderButton
import io.gapacities.mobile.ui.components.StudioIcons
import io.gapacities.mobile.ui.components.StudioMode
import io.gapacities.mobile.ui.components.StudioModePicker
import io.gapacities.mobile.ui.components.WorkspaceGlyph
import io.gapacities.mobile.ui.theme.CAPACITIES_ACCENT_NAMES
import io.gapacities.mobile.ui.theme.LocalCapacitiesColors
import io.gapacities.mobile.ui.theme.resolveCapacitiesAccent
import org.json.JSONObject

private enum class ObjectPanel(val mode: StudioMode) {
    Properties(StudioMode("プロパティ", StudioIcons.Fields)),
    Content(StudioMode("本文", StudioIcons.Content)),
    Links(StudioMode("グラフ", StudioIcons.Graph)),
}

@OptIn(ExperimentalLayoutApi::class, ExperimentalMaterial3Api::class)
@Composable
fun ObjectEditorScreen(
    state: StudioUiState,
    detail: ObjectDetailUi,
    keyboardVisible: Boolean,
    getCachedBitmap: (String) -> Bitmap?,
    onBack: () -> Unit,
    onUpdateMeta: (
        title: String?,
        subtitle: String?,
        pinned: Boolean?,
        coverColor: String?,
        tagIds: List<String>?,
        propertyPatch: Pair<String, Any?>?,
    ) -> Unit,
    onUpdateBlocks: (List<BlockUi>, Boolean) -> Unit,
    onQuickNoteChange: (String) -> Unit,
    onDismissQuickNote: () -> Unit,
    onToggleConfidential: () -> Unit,
    onDeleteObject: () -> Unit,
    onOpenLinkedObject: (String) -> Unit,
    onCreateTagAndAttach: (String, String) -> Unit,
    onIngestCdrImageUri: (Uri) -> Unit,
    onIngestSafAttachmentUri: (Uri) -> Unit,
    onLoadOrHydrateImage: (FileAssetUi, Boolean) -> Unit,
    onHydrateAttachment: (String) -> Unit,
    onLoadRevisions: () -> Unit,
    onRestoreRevision: (String) -> Unit,
    onDismissConflictBackups: () -> Unit,
    onRetryDailyNoteSave: () -> Unit,
    onDiscardDailyNoteDraft: () -> Unit,
) {
    val cap = LocalCapacitiesColors.current
    val obj = detail.objectSummary
    val editorKey = obj.editorStateKey()
    val objectType = remember(state.objectTypes, obj.typeId) {
        state.objectTypes.firstOrNull { it.id == obj.typeId }
    }
    val typeAccent = resolveCapacitiesAccent(obj.typeColor, cap.mode.isDark)

    var panel by rememberSaveable(editorKey) { mutableStateOf(ObjectPanel.Content) }
    var showObjectMenu by remember(editorKey) { mutableStateOf(false) }
    var showDeleteConfirmation by remember(editorKey) { mutableStateOf(false) }
    var showFormatting by rememberSaveable(editorKey) { mutableStateOf(false) }
    val showQuickNote = state.startQuickNote
    val quickNote = state.quickNoteDraft
    val keyboard = LocalSoftwareKeyboardController.current
    val focusManager = LocalFocusManager.current
    val leaveEditor = {
        keyboard?.hide()
        focusManager.clearFocus()
        onBack()
    }
    BackHandler(onBack = leaveEditor)
    var focusedBlockIndex by rememberSaveable(editorKey) { mutableIntStateOf(0) }
    var showTagSheet by remember { mutableStateOf(false) }
    var showMentionSheet by remember { mutableStateOf(false) }
    var showRevisionsSheet by remember { mutableStateOf(false) }

    val imagePickerLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.GetContent(),
    ) { uri ->
        if (uri != null) onIngestCdrImageUri(uri)
    }

    val filePickerLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.OpenDocument(),
    ) { uri ->
        if (uri != null) onIngestSafAttachmentUri(uri)
    }

    // Read bitmap version so Compose recomposes when isolated CDR finishes decoding
    val bitmapTick = state.renderedBitmapsVersion

    Scaffold(
        modifier = Modifier.imePadding(),
        containerColor = cap.bgCanvas,
        topBar = {
            StudioHeader(
                onBack = leaveEditor,
                center = {
                    StudioModePicker(ObjectPanel.entries.map { it.mode }, panel.ordinal) { index ->
                        val nextPanel = ObjectPanel.entries[index]
                        if (panel != nextPanel) {
                            keyboard?.hide()
                            focusManager.clearFocus()
                            panel = nextPanel
                        }
                    }
                },
                end = {
                    StudioHeaderButton(
                        StudioIcons.Menu, "オブジェクトの操作",
                        tint = if (detail.hasConflictBackups) cap.confidentialAmber else cap.textPrimary,
                        onClick = {
                            keyboard?.hide()
                            focusManager.clearFocus()
                            showObjectMenu = true
                        },
                    )
                },
            )
        },
        bottomBar = {
            if (panel == ObjectPanel.Content && !showQuickNote && (keyboardVisible || showFormatting)) EditorFormattingBar(
                blocks = detail.blocks,
                focusedIndex = focusedBlockIndex.coerceIn(0, (detail.blocks.size - 1).coerceAtLeast(0)),
                onMutateBlocks = { next -> onUpdateBlocks(next, true) },
                onInsertInlineMention = { showMentionSheet = true },
                onInsertInlineTag = { showTagSheet = true },
                onPickImageCdr = { imagePickerLauncher.launch("image/*") },
                onPickFileSaf = { filePickerLauncher.launch(arrayOf("*/*")) },
            )
        },
    ) { innerPadding ->
        LazyColumn(
            modifier = Modifier
                .fillMaxSize()
                .padding(innerPadding),
            contentPadding = PaddingValues(
                start = 17.dp, end = 17.dp,
                top = if (panel == ObjectPanel.Links) 14.dp else 27.dp,
                bottom = 20.dp,
            ),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            if (detail.dailyNoteDraft?.saveFailed == true) {
                item {
                    Column(
                        Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp))
                            .background(cap.confidentialAmberSoft).padding(10.dp),
                    ) {
                        Text("デイリーノートを保存できませんでした。", color = cap.textPrimary)
                        Row(Modifier.align(Alignment.End)) {
                            TextButton(onClick = onDiscardDailyNoteDraft) { Text("下書きを破棄") }
                            TextButton(onClick = onRetryDailyNoteSave) { Text("再試行") }
                        }
                    }
                }
            }
            // 1. Automatic Conflict Backup Banner (Zero Silent Overwrite Guarantee)
            if (detail.hasConflictBackups) {
                item {
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(14.dp))
                            .background(cap.confidentialAmberSoft)
                            .border(1.dp, cap.confidentialAmber, RoundedCornerShape(14.dp))
                            .padding(12.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Icon(
                            imageVector = Icons.AutoMirrored.Outlined.MergeType,
                            contentDescription = null,
                            tint = cap.confidentialAmber,
                        )
                        Spacer(Modifier.width(10.dp))
                        Column(Modifier.weight(1f)) {
                            Text(
                                text = "同期時の同一ブロック競合バックアップがあります",
                                fontSize = 13.sp,
                                fontWeight = FontWeight.Bold,
                                color = cap.confidentialAmber,
                            )
                            Text(
                                text = "敗者側の編集内容は自動退避されています。履歴から1タップで比較・復元できます。",
                                fontSize = 11.sp,
                                color = cap.textPrimary,
                            )
                        }
                        TextButton(
                            onClick = {
                                onLoadRevisions()
                                showRevisionsSheet = true
                            },
                        ) {
                            Text("確認", color = cap.confidentialAmber, fontWeight = FontWeight.Bold)
                        }
                    }
                }
            }

            if (panel != ObjectPanel.Links) item {
                Column(verticalArrangement = Arrangement.spacedBy(5.dp)) {
                    Row(
                        modifier = Modifier.padding(bottom = 4.dp),
                        verticalAlignment = Alignment.Bottom,
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        Box(
                            modifier = Modifier
                                .size(62.dp)
                                .clip(RoundedCornerShape(13.dp))
                                .background(cap.bgElevated)
                                .border(0.8.dp, cap.borderSubtle, RoundedCornerShape(13.dp)),
                            contentAlignment = Alignment.Center,
                        ) {
                            WorkspaceGlyph(
                                obj.icon ?: obj.typeIcon,
                                if (obj.typeSlug == "page") cap.textSecondary else typeAccent.fg,
                                size = 30.dp,
                            )
                        }
                        Text(
                            obj.typeName,
                            modifier = Modifier
                                .clip(RoundedCornerShape(7.dp))
                                .background(cap.bgSurface)
                                .padding(horizontal = 8.dp, vertical = 4.dp),
                            color = cap.textSecondary,
                            style = MaterialTheme.typography.labelLarge,
                        )
                        if (obj.isConfidential) {
                            Icon(Icons.Outlined.Lock, "機密", tint = cap.confidentialAmber, modifier = Modifier.size(16.dp))
                        }
                    }
                    HardenedIncognitoEditText(
                        value = obj.title,
                        onValueChange = { next -> onUpdateMeta(next, null, null, null, null, null) },
                        hint = "無題の${obj.typeName}",
                        textColor = cap.textPrimary,
                        hintColor = cap.textMuted,
                        textSizeSp = 29f,
                        isBold = true,
                        singleLine = true,
                    )
                    HardenedIncognitoEditText(
                        value = obj.subtitle,
                        onValueChange = { next -> onUpdateMeta(null, next, null, null, null, null) },
                        hint = "サブタイトル・要約を追加...",
                        textColor = cap.textSecondary,
                        hintColor = cap.textMuted,
                        textSizeSp = 14f,
                        singleLine = true,
                    )
                }
            }

            if (panel != ObjectPanel.Links) {
                item {
                    LazyRow(
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        items(obj.tagIds, key = { "obj_tag_$it" }) { tid ->
                            val tag = state.tags.firstOrNull { it.id == tid }
                            if (tag != null) {
                                val ac = resolveCapacitiesAccent(tag.color, cap.mode.isDark)
                                Row(
                                    modifier = Modifier
                                        .clip(RoundedCornerShape(8.dp))
                                        .background(ac.softBg)
                                        .clickable {
                                            onUpdateMeta(null, null, null, null, obj.tagIds - tid, null)
                                        }
                                        .padding(horizontal = 8.dp, vertical = 4.dp),
                                    verticalAlignment = Alignment.CenterVertically,
                                ) {
                                    Text("#${tag.name}", fontSize = 12.sp, color = ac.fg)
                                    Spacer(Modifier.width(4.dp))
                                    Icon(
                                        imageVector = Icons.Outlined.Close,
                                        contentDescription = "外す",
                                        tint = ac.fg,
                                        modifier = Modifier.size(12.dp),
                                    )
                                }
                            }
                        }
                        item {
                            Row(
                                modifier = Modifier
                                    .clip(RoundedCornerShape(8.dp))
                                    .background(cap.bgSurface)
                                    .border(1.dp, cap.borderSubtle, RoundedCornerShape(8.dp))
                                    .clickable { showTagSheet = true }
                                    .padding(horizontal = 8.dp, vertical = 5.dp),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(5.dp),
                            ) {
                                Icon(
                                    Icons.Outlined.LocalOffer, null,
                                    tint = cap.textSecondary, modifier = Modifier.size(13.dp),
                                )
                                Text("タグを追加", fontSize = 12.sp, color = cap.textSecondary)
                            }
                        }
                    }
                }

            }

            if (panel == ObjectPanel.Properties) {
                val schema = objectType?.propertiesSchema.orEmpty()
                if (schema.isNotEmpty()) {
                    item {
                        Column(
                            modifier = Modifier
                                .fillMaxWidth()
                                .clip(RoundedCornerShape(14.dp))
                                .background(cap.bgSurface)
                                .border(1.dp, cap.borderSubtle, RoundedCornerShape(14.dp))
                                .padding(12.dp),
                            verticalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            Text(
                                text = "プロパティ",
                                fontSize = 11.sp,
                                fontWeight = FontWeight.SemiBold,
                                color = cap.textMuted,
                            )
                            schema.forEach { prop ->
                                val rawVal = obj.propertiesMap[prop.key].orEmpty()
                                Row(
                                    modifier = Modifier.fillMaxWidth(),
                                    verticalAlignment = Alignment.CenterVertically,
                                ) {
                                    Text(
                                        text = prop.label,
                                        fontSize = 13.sp,
                                        color = cap.textSecondary,
                                        modifier = Modifier.width(105.dp),
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                    if (prop.propType == "checkbox") {
                                        Checkbox(
                                            checked = rawVal == "true",
                                            onCheckedChange = { checked ->
                                                onUpdateMeta(null, null, null, null, null, prop.key to checked)
                                            },
                                        )
                                    } else {
                                        Box(
                                            modifier = Modifier
                                                .weight(1f)
                                                .clip(RoundedCornerShape(8.dp))
                                                .background(cap.bgElevated)
                                                .padding(horizontal = 8.dp, vertical = 4.dp),
                                        ) {
                                            HardenedIncognitoEditText(
                                                value = rawVal,
                                                onValueChange = { v ->
                                                    onUpdateMeta(null, null, null, null, null, prop.key to v)
                                                },
                                                hint = prop.propType,
                                                textColor = cap.textPrimary,
                                                hintColor = cap.textMuted,
                                                textSizeSp = 13f,
                                                singleLine = true,
                                            )
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            if (panel == ObjectPanel.Content && showQuickNote) {
                item {
                    Column(
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(12.dp))
                            .background(cap.accentPrimarySoft)
                            .padding(12.dp),
                    ) {
                        Text("今日の日誌に追記", style = MaterialTheme.typography.titleSmall, color = cap.textPrimary)
                        HardenedIncognitoEditText(
                            value = quickNote,
                            onValueChange = onQuickNoteChange,
                            hint = "メモを入力",
                            textColor = cap.textPrimary,
                            hintColor = cap.textSecondary,
                            modifier = Modifier.heightIn(min = 54.dp, max = 160.dp),
                            focusOnAttach = true,
                        )
                        Row(Modifier.align(Alignment.End), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                            TextButton(onClick = {
                                onDismissQuickNote()
                                keyboard?.hide()
                            }) {
                                Text("閉じる")
                            }
                            Button(
                                enabled = quickNote.isNotBlank(),
                                onClick = {
                                    val note = quickNote.trim()
                                    val blocks = detail.blocks
                                    val lastBlock = blocks.lastOrNull()
                                    val updatedBlocks = if (lastBlock?.let {
                                            it.blockType == "paragraph" && it.content.isBlank() &&
                                                it.assetId == null && it.mediaId == null
                                        } == true
                                    ) {
                                        blocks.dropLast(1) + lastBlock.copy(content = note)
                                    } else {
                                        blocks + newTextBlock(obj.id, blocks.size, content = note)
                                    }
                                    onUpdateBlocks(updatedBlocks, true)
                                    focusedBlockIndex = updatedBlocks.lastIndex
                                    onDismissQuickNote()
                                    keyboard?.hide()
                                },
                            ) {
                                Text("追記")
                            }
                        }
                    }
                }
            }
            if (panel == ObjectPanel.Content) itemsIndexed(
                items = detail.blocks,
                key = { idx, blk -> blk.id.ifBlank { "draft_blk_$idx" } },
            ) { index, blk ->
                BlockRowEditor(
                    block = blk,
                    index = index,
                    assetRefs = detail.assetRefs,
                    hydratingAssetIds = state.hydratingAssetIds,
                    bitmapTick = bitmapTick,
                    getCachedBitmap = getCachedBitmap,
                    onFocused = { focusedBlockIndex = index },
                    onBlockChanged = { updatedBlk, immediate ->
                        val next = detail.blocks.toMutableList().also { it[index] = updatedBlk }
                        onUpdateBlocks(next, immediate)
                    },
                    onDeleteBlock = {
                        if (detail.blocks.size > 1) {
                            val next = detail.blocks.toMutableList().also { it.removeAt(index) }
                            onUpdateBlocks(next, true)
                        }
                    },
                    onLoadOrHydrateImage = onLoadOrHydrateImage,
                    onHydrateAttachment = onHydrateAttachment,
                    onOpenLinkedObject = onOpenLinkedObject,
                )
            }

            if (panel == ObjectPanel.Links) {
                item { ObjectLinkDiagram(detail, onOpenLinkedObject) }
                if (detail.backlinks.isEmpty() && detail.outgoingLinks.isEmpty()) {
                    item {
                        Text(
                            "リンクされたオブジェクトはありません",
                            style = MaterialTheme.typography.bodyMedium,
                            color = cap.textSecondary,
                        )
                    }
                }
                if (detail.outgoingLinks.isNotEmpty()) {
                    item {
                        Text("リンク先", style = MaterialTheme.typography.titleSmall, color = cap.textPrimary)
                    }
                    items(detail.outgoingLinks.distinctBy { it.id }, key = { "outgoing_${it.id}" }) { linked ->
                        TextButton(onClick = { onOpenLinkedObject(linked.id) }) {
                            WorkspaceGlyph(linked.typeIcon, cap.accentPrimary)
                            Spacer(Modifier.width(8.dp))
                            Text(linked.title.ifBlank { "無題" })
                        }
                    }
                }
                if (detail.backlinks.isNotEmpty()) {
                    item {
                        HorizontalDivider(color = cap.borderSubtle, modifier = Modifier.padding(vertical = 8.dp))
                        Text(
                            text = "バックリンク (${detail.backlinks.size})",
                            fontSize = 13.sp,
                            fontWeight = FontWeight.Bold,
                            color = cap.textSecondary,
                            modifier = Modifier.padding(bottom = 6.dp),
                        )
                    }
                    items(detail.backlinks, key = { "${it.sourceObjectId}_${it.updatedAt}" }) { bl ->
                        val ac = resolveCapacitiesAccent(bl.sourceTypeColor, cap.mode.isDark)
                        Column(
                            modifier = Modifier
                                .fillMaxWidth()
                                .clip(RoundedCornerShape(12.dp))
                                .background(cap.bgSurface)
                                .border(1.dp, cap.borderSubtle, RoundedCornerShape(12.dp))
                                .clickable { onOpenLinkedObject(bl.sourceObjectId) }
                                .padding(12.dp),
                            verticalArrangement = Arrangement.spacedBy(4.dp),
                        ) {
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                            ) {
                                WorkspaceGlyph(bl.sourceTypeIcon, ac.fg)
                                Text(
                                    text = bl.sourceTitle.ifBlank { "無題" },
                                    fontSize = 13.sp,
                                    fontWeight = FontWeight.SemiBold,
                                    color = ac.fg,
                                )
                            }
                            if (bl.contextSnippet.isNotBlank()) {
                                Text(
                                    text = bl.contextSnippet,
                                    fontSize = 12.sp,
                                    color = cap.textSecondary,
                                    maxLines = 2,
                                    overflow = TextOverflow.Ellipsis,
                                )
                            }
                        }
                    }
                }

            }
            item { Spacer(Modifier.height(20.dp)) }
        }
    }

    // Inline Tag Picker / Creator Sheet (`#[[tagId|name]]` + Object Tag)
    if (showObjectMenu) {
        ModalBottomSheet(
            onDismissRequest = { showObjectMenu = false },
            sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
            containerColor = cap.bgSurface,
            shape = RoundedCornerShape(topStart = 18.dp, topEnd = 18.dp),
            dragHandle = { CapacitiesSheetDragHandle() },
        ) {
            Column(Modifier.fillMaxWidth().padding(start = 12.dp, end = 12.dp, bottom = 12.dp)) {
                Text(
                    "オブジェクトの操作",
                    modifier = Modifier.padding(start = 10.dp, bottom = 6.dp),
                    style = MaterialTheme.typography.titleMedium,
                    color = cap.textPrimary,
                )
                DropdownMenuItem(
                    text = { Text(if (showFormatting) "編集ツールを閉じる" else "編集ツールを表示") },
                    leadingIcon = { Icon(Icons.Outlined.Edit, null) },
                    onClick = {
                        showObjectMenu = false
                        panel = ObjectPanel.Content
                        showFormatting = !showFormatting
                    },
                )
                DropdownMenuItem(
                    text = { Text(if (obj.pinned) "ピン留めを解除" else "ピン留め") },
                    leadingIcon = { Icon(Icons.Outlined.PushPin, null) },
                    onClick = {
                        showObjectMenu = false
                        onUpdateMeta(null, null, !obj.pinned, null, null, null)
                    },
                )
                DropdownMenuItem(
                    text = { Text(if (obj.isConfidential) "機密保護を解除" else "機密として保護") },
                    leadingIcon = { Icon(Icons.Outlined.Lock, null) },
                    enabled = detail.dailyNoteDraft == null,
                    onClick = {
                        showObjectMenu = false
                        onToggleConfidential()
                    },
                )
                DropdownMenuItem(
                    text = { Text("変更履歴") },
                    leadingIcon = { Icon(Icons.Outlined.History, null) },
                    enabled = detail.dailyNoteDraft == null,
                    onClick = {
                        showObjectMenu = false
                        onLoadRevisions()
                        showRevisionsSheet = true
                    },
                )
                HorizontalDivider(color = cap.borderSubtle)
                DropdownMenuItem(
                    text = { Text("ゴミ箱へ移動", color = cap.dangerRed) },
                    leadingIcon = { Icon(Icons.Outlined.DeleteOutline, null, tint = cap.dangerRed) },
                    enabled = detail.dailyNoteDraft == null,
                    onClick = {
                        showObjectMenu = false
                        showDeleteConfirmation = true
                    },
                )
            }
        }
    }

    if (showDeleteConfirmation) {
        AlertDialog(
            onDismissRequest = { showDeleteConfirmation = false },
            title = { Text("オブジェクトをゴミ箱へ移動しますか？") },
            text = { Text(obj.title.ifBlank { "無題" }) },
            confirmButton = {
                TextButton(onClick = {
                    showDeleteConfirmation = false
                    onDeleteObject()
                }) {
                    Text("ゴミ箱へ移動", color = cap.dangerRed)
                }
            },
            dismissButton = {
                TextButton(onClick = { showDeleteConfirmation = false }) { Text("キャンセル") }
            },
        )
    }

    if (showTagSheet) {
        var newTagName by remember { mutableStateOf("") }
        var newTagColor by remember { mutableStateOf("indigo") }
        ModalBottomSheet(
            onDismissRequest = { showTagSheet = false },
            containerColor = cap.bgSurface,
            dragHandle = { CapacitiesSheetDragHandle() },
        ) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .navigationBarsPadding()
                    .padding(horizontal = 18.dp, vertical = 8.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Text("タグを追加 / インライン挿入 (#[[id|name]])", fontSize = 16.sp, fontWeight = FontWeight.Bold, color = cap.textPrimary)
                state.tags.forEach { t ->
                    val ac = resolveCapacitiesAccent(t.color, cap.mode.isDark)
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(10.dp))
                            .background(cap.bgElevated)
                            .padding(horizontal = 12.dp, vertical = 10.dp),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Text("#${t.name}", color = ac.fg, fontWeight = FontWeight.SemiBold)
                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            TextButton(
                                onClick = {
                                    if (!obj.tagIds.contains(t.id)) {
                                        onUpdateMeta(null, null, null, null, obj.tagIds + t.id, null)
                                    }
                                    showTagSheet = false
                                },
                            ) { Text("オブジェクトへ付与") }
                            TextButton(
                                onClick = {
                                    val idx = focusedBlockIndex.coerceIn(0, (detail.blocks.size - 1).coerceAtLeast(0))
                                    if (detail.blocks.isNotEmpty()) {
                                        val b = detail.blocks[idx]
                                        val token = GapacitiesParsers.formatInlineTagToken(t.id, t.name)
                                        val next = detail.blocks.toMutableList().also {
                                            it[idx] = b.copy(content = "${b.content} $token".trimStart())
                                        }
                                        onUpdateBlocks(next, true)
                                    }
                                    showTagSheet = false
                                },
                            ) { Text("本文へ挿入") }
                        }
                    }
                }

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Box(
                        modifier = Modifier
                            .weight(1f)
                            .clip(RoundedCornerShape(10.dp))
                            .background(cap.bgElevated)
                            .padding(horizontal = 10.dp, vertical = 6.dp),
                    ) {
                        HardenedIncognitoEditText(
                            value = newTagName,
                            onValueChange = { newTagName = it },
                            hint = "新規タグ名...",
                            textColor = cap.textPrimary,
                            hintColor = cap.textMuted,
                            singleLine = true,
                        )
                    }
                    Button(
                        onClick = {
                            onCreateTagAndAttach(newTagName, newTagColor)
                            showTagSheet = false
                        },
                        enabled = newTagName.isNotBlank(),
                    ) { Text("作成") }
                }
                Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    CAPACITIES_ACCENT_NAMES.take(7).forEach { c ->
                        val ac = resolveCapacitiesAccent(c, cap.mode.isDark)
                        Box(
                            modifier = Modifier
                                .size(22.dp)
                                .clip(CircleShape)
                                .background(ac.fg)
                                .border(if (newTagColor == c) 2.dp else 0.dp, cap.textPrimary, CircleShape)
                                .clickable { newTagColor = c },
                        )
                    }
                }
                Spacer(Modifier.height(12.dp))
            }
        }
    }

    // Inline Object Mention Picker (`@[[objId|label]]`)
    if (showMentionSheet) {
        ModalBottomSheet(
            onDismissRequest = { showMentionSheet = false },
            containerColor = cap.bgSurface,
            dragHandle = { CapacitiesSheetDragHandle() },
        ) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .navigationBarsPadding()
                    .padding(horizontal = 18.dp, vertical = 8.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Text("オブジェクトリンクを挿入 (@[[id|title]])", fontSize = 16.sp, fontWeight = FontWeight.Bold, color = cap.textPrimary)
                LazyColumn(modifier = Modifier.heightIn(max = 320.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    items(state.recentObjects.filter { it.id != obj.id }, key = { it.id }) { target ->
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .clip(RoundedCornerShape(10.dp))
                                .background(cap.bgElevated)
                                .clickable {
                                    val idx = focusedBlockIndex.coerceIn(0, (detail.blocks.size - 1).coerceAtLeast(0))
                                    if (detail.blocks.isNotEmpty()) {
                                        val b = detail.blocks[idx]
                                        val token = GapacitiesParsers.formatInlineObjectMention(target.id, target.title)
                                        val next = detail.blocks.toMutableList().also {
                                            it[idx] = b.copy(content = "${b.content} $token".trimStart())
                                        }
                                        onUpdateBlocks(next, true)
                                    }
                                    showMentionSheet = false
                                }
                                .padding(12.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            WorkspaceGlyph(target.typeIcon, cap.accentPrimary)
                            Spacer(Modifier.width(8.dp))
                            Text(target.title.ifBlank { "無題" }, color = cap.textPrimary, fontSize = 14.sp)
                        }
                    }
                }
                Spacer(Modifier.height(12.dp))
            }
        }
    }

    // Revision History & Conflict Backup Sheet
    if (showRevisionsSheet) {
        ModalBottomSheet(
            onDismissRequest = { showRevisionsSheet = false },
            containerColor = cap.bgSurface,
            dragHandle = { CapacitiesSheetDragHandle() },
        ) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .navigationBarsPadding()
                    .padding(horizontal = 18.dp, vertical = 8.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text("リビジョン履歴・競合退避", fontSize = 16.sp, fontWeight = FontWeight.Bold, color = cap.textPrimary)
                    if (detail.hasConflictBackups) {
                        TextButton(
                            onClick = {
                                onDismissConflictBackups()
                                showRevisionsSheet = false
                            },
                        ) {
                            Text("競合通知を解消", color = cap.confidentialAmber)
                        }
                    }
                }
                LazyColumn(modifier = Modifier.heightIn(max = 340.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    if (state.activeObjectRevisions.isEmpty()) {
                        item {
                            Text("保存された履歴スナップショットはまだありません。", color = cap.textMuted, fontSize = 13.sp)
                        }
                    }
                    items(state.activeObjectRevisions, key = { it.id }) { rev ->
                        Column(
                            modifier = Modifier
                                .fillMaxWidth()
                                .clip(RoundedCornerShape(12.dp))
                                .background(if (rev.isConflictBackup) cap.confidentialAmberSoft else cap.bgElevated)
                                .border(
                                    1.dp,
                                    if (rev.isConflictBackup) cap.confidentialAmber else cap.borderSubtle,
                                    RoundedCornerShape(12.dp),
                                )
                                .padding(12.dp),
                            verticalArrangement = Arrangement.spacedBy(4.dp),
                        ) {
                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                horizontalArrangement = Arrangement.SpaceBetween,
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                Text(
                                    text = if (rev.isConflictBackup) "⚡ 同期競合バックアップ (Rev #${rev.revision})" else "Rev #${rev.revision}",
                                    fontSize = 13.sp,
                                    fontWeight = FontWeight.Bold,
                                    color = if (rev.isConflictBackup) cap.confidentialAmber else cap.textPrimary,
                                )
                                TextButton(
                                    onClick = {
                                        onRestoreRevision(rev.id)
                                        showRevisionsSheet = false
                                    },
                                ) {
                                    Text("この版を復元")
                                }
                            }
                            Text(
                                text = rev.summary.ifBlank { rev.title },
                                fontSize = 12.sp,
                                color = cap.textSecondary,
                                maxLines = 2,
                                overflow = TextOverflow.Ellipsis,
                            )
                            Text(rev.createdAt, fontSize = 10.sp, color = cap.textMuted)
                        }
                    }
                }
                Spacer(Modifier.height(12.dp))
            }
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun BlockRowEditor(
    block: BlockUi,
    index: Int,
    assetRefs: Map<String, FileAssetUi>,
    hydratingAssetIds: Set<String>,
    bitmapTick: Int,
    getCachedBitmap: (String) -> Bitmap?,
    onFocused: () -> Unit,
    onBlockChanged: (BlockUi, Boolean) -> Unit,
    onDeleteBlock: () -> Unit,
    onLoadOrHydrateImage: (FileAssetUi, Boolean) -> Unit,
    onHydrateAttachment: (String) -> Unit,
    onOpenLinkedObject: (String) -> Unit,
) {
    val cap = LocalCapacitiesColors.current

    when (block.blockType) {
        "divider" -> {
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                HorizontalDivider(modifier = Modifier.weight(1f), color = cap.borderSubtle)
                IconButton(onClick = onDeleteBlock, modifier = Modifier.size(28.dp)) {
                    Icon(Icons.Outlined.Close, contentDescription = "削除", tint = cap.textMuted, modifier = Modifier.size(14.dp))
                }
            }
        }

        "image" -> {
            val asset = block.mediaId?.let { assetRefs[it] }
            val bmp = remember(block.mediaId, bitmapTick) {
                block.mediaId?.let(getCachedBitmap)
            }
            LaunchedEffect(asset?.id, asset?.storeAvailable) {
                if (asset != null && asset.storeAvailable && bmp == null) {
                    onLoadOrHydrateImage(asset, false)
                }
            }

            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(14.dp))
                    .background(cap.bgSurface)
                    .border(1.dp, cap.borderSubtle, RoundedCornerShape(14.dp))
                    .padding(10.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                if (bmp != null) {
                    Image(
                        bitmap = bmp.asImageBitmap(),
                        contentDescription = block.content,
                        modifier = Modifier
                            .fillMaxWidth()
                            .heightIn(max = 280.dp)
                            .clip(RoundedCornerShape(10.dp)),
                        contentScale = ContentScale.Fit,
                    )
                } else if (asset != null && !asset.storeAvailable) {
                    val isHydrating = hydratingAssetIds.contains(asset.id)
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(12.dp),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Column(Modifier.weight(1f)) {
                            Text("☁️ R2リモート画像 (${formatBytes(asset.sizeBytes)})", fontSize = 13.sp, fontWeight = FontWeight.SemiBold, color = cap.textPrimary)
                            Text("タップでチャンク検証取得し、隔離CDRサンドボックスで描画します", fontSize = 11.sp, color = cap.textSecondary)
                        }
                        Button(
                            onClick = { onLoadOrHydrateImage(asset, true) },
                            enabled = !isHydrating,
                        ) {
                            Text(if (isHydrating) "取得中..." else "表示")
                        }
                    }
                } else {
                    Box(
                        modifier = Modifier
                            .fillMaxWidth()
                            .height(84.dp),
                        contentAlignment = Alignment.Center,
                    ) {
                        Text("隔離CDRサンドボックスで画像を検証・無害化中...", fontSize = 12.sp, color = cap.textMuted)
                    }
                }
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        text = "🛡️ Isolated-CDR Verified • ${asset?.displayName ?: block.content}",
                        fontSize = 11.sp,
                        color = cap.textMuted,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f),
                    )
                    IconButton(onClick = onDeleteBlock, modifier = Modifier.size(26.dp)) {
                        Icon(Icons.Outlined.Close, contentDescription = "削除", tint = cap.textMuted, modifier = Modifier.size(14.dp))
                    }
                }
            }
        }

        "attachment" -> {
            val asset = block.assetId?.let { assetRefs[it] }
            val isHydrating = asset != null && hydratingAssetIds.contains(asset.id)
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(14.dp))
                    .background(cap.bgSurface)
                    .border(1.dp, cap.borderSubtle, RoundedCornerShape(14.dp))
                    .padding(12.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Icon(Icons.Outlined.AttachFile, contentDescription = null, tint = cap.accentPrimary)
                Spacer(Modifier.width(10.dp))
                Column(Modifier.weight(1f)) {
                    Text(
                        text = asset?.displayName ?: block.content.ifBlank { "添付ファイル" },
                        fontSize = 13.sp,
                        fontWeight = FontWeight.SemiBold,
                        color = cap.textPrimary,
                    )
                    Text(
                        text = if (asset == null) "暗号化ブロブ"
                        else if (asset.storeAvailable) "ローカル暗号化済 (GCBLOB02 • ${formatBytes(asset.sizeBytes)})"
                        else "R2オンデマンド待機 (${formatBytes(asset.sizeBytes)})",
                        fontSize = 11.sp,
                        color = cap.textSecondary,
                    )
                }
                if (asset != null && !asset.storeAvailable) {
                    OutlinedButton(
                        onClick = { onHydrateAttachment(asset.id) },
                        enabled = !isHydrating,
                    ) {
                        Text(if (isHydrating) "取得中" else "R2取得", fontSize = 12.sp)
                    }
                }
                IconButton(onClick = onDeleteBlock, modifier = Modifier.size(28.dp)) {
                    Icon(Icons.Outlined.Close, contentDescription = "削除", tint = cap.textMuted, modifier = Modifier.size(15.dp))
                }
            }
        }

        else -> {
            val isHeading1 = block.blockType == "heading1"
            val isHeading2 = block.blockType == "heading2" || block.blockType == "heading3"
            val isQuote = block.blockType == "quote" || block.blockType == "callout"
            val isCode = block.blockType == "code"

            Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .then(
                            if (isQuote || isCode) {
                                Modifier
                                    .clip(RoundedCornerShape(10.dp))
                                    .background(cap.bgSurface)
                                    .border(1.dp, cap.borderSubtle, RoundedCornerShape(10.dp))
                                    .padding(horizontal = 10.dp, vertical = 6.dp)
                            } else Modifier
                        ),
                    verticalAlignment = Alignment.Top,
                ) {
                    when (block.blockType) {
                        "todo" -> {
                            Checkbox(
                                checked = block.checked,
                                onCheckedChange = { chk ->
                                    onBlockChanged(block.copy(checked = chk), true)
                                },
                                modifier = Modifier.size(28.dp).padding(top = 4.dp, end = 6.dp),
                            )
                        }
                        "bullet" -> {
                            Text(
                                text = "•",
                                fontSize = 18.sp,
                                fontWeight = FontWeight.Bold,
                                color = cap.textSecondary,
                                modifier = Modifier.padding(top = 4.dp, end = 8.dp),
                            )
                        }
                        "numbered" -> {
                            Text(
                                text = "${index + 1}.",
                                fontSize = 14.sp,
                                fontWeight = FontWeight.SemiBold,
                                color = cap.textSecondary,
                                modifier = Modifier.padding(top = 6.dp, end = 8.dp),
                            )
                        }
                        "quote", "callout" -> {
                            Text(
                                text = block.calloutIcon ?: "❝",
                                fontSize = 15.sp,
                                color = cap.accentPrimary,
                                modifier = Modifier.padding(top = 5.dp, end = 8.dp),
                            )
                        }
                    }

                    Box(Modifier.weight(1f)) {
                        HardenedIncognitoEditText(
                            value = block.content,
                            onValueChange = { next ->
                                onBlockChanged(block.copy(content = next), false)
                            },
                            hint = when (block.blockType) {
                                "heading1" -> "見出し 1"
                                "heading2" -> "見出し 2"
                                "todo" -> "To-Do タスク..."
                                "code" -> "コードブロック..."
                                else -> "テキストを入力..."
                            },
                            textColor = cap.textPrimary,
                            hintColor = cap.textMuted,
                            textSizeSp = when {
                                isHeading1 -> 22f
                                isHeading2 -> 19f
                                isCode -> 13.5f
                                else -> 16f
                            },
                            isBold = isHeading1 || isHeading2,
                            isMonospace = isCode,
                            lineSpacingMultiplier = if (isCode) 1.18f else 1.28f,
                            onFocusChanged = { hasFocus -> if (hasFocus) onFocused() },
                        )
                    }
                }

                // Render interactive inline AST pills (`@[[objId|label]]` & `#[[tagId|name]]`) present in this block!
                val astPills = remember(block.content) {
                    GapacitiesParsers.parseInlineAstSegments(block.content)
                        .filter { it !is InlineAstSegment.PlainText }
                }
                if (astPills.isNotEmpty()) {
                    FlowRow(
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                        verticalArrangement = Arrangement.spacedBy(4.dp),
                    ) {
                        astPills.forEach { seg ->
                            when (seg) {
                                is InlineAstSegment.InlineObjectMention -> {
                                    Box(
                                        modifier = Modifier
                                            .clip(RoundedCornerShape(7.dp))
                                            .background(cap.accentPrimarySoft)
                                            .clickable { onOpenLinkedObject(seg.objectId) }
                                            .padding(horizontal = 8.dp, vertical = 3.dp),
                                    ) {
                                        Text(
                                            text = "↗ @${seg.label}",
                                            fontSize = 11.sp,
                                            fontWeight = FontWeight.SemiBold,
                                            color = cap.accentPrimary,
                                        )
                                    }
                                }
                                is InlineAstSegment.InlineTagRef -> {
                                    Box(
                                        modifier = Modifier
                                            .clip(RoundedCornerShape(7.dp))
                                            .background(cap.bgElevated)
                                            .border(1.dp, cap.borderSubtle, RoundedCornerShape(7.dp))
                                            .padding(horizontal = 8.dp, vertical = 3.dp),
                                    ) {
                                        Text(
                                            text = "#${seg.displayName}",
                                            fontSize = 11.sp,
                                            color = cap.textSecondary,
                                        )
                                    }
                                }
                                is InlineAstSegment.PlainText -> Unit
                            }
                        }
                    }
                }
            }
        }
    }
}

private fun newTextBlock(
    objectId: String,
    position: Int,
    type: String = "paragraph",
    content: String = "",
) = BlockUi(
    id = "",
    objectId = objectId,
    position = position.toLong(),
    sortKey = "",
    blockType = type,
    content = content,
    checked = false,
    mediaId = null,
    assetId = null,
    calloutIcon = null,
    codeLanguage = null,
    rawPropsJson = "{}",
)

@Composable
private fun EditorFormattingBar(
    blocks: List<BlockUi>,
    focusedIndex: Int,
    onMutateBlocks: (List<BlockUi>) -> Unit,
    onInsertInlineMention: () -> Unit,
    onInsertInlineTag: () -> Unit,
    onPickImageCdr: () -> Unit,
    onPickFileSaf: () -> Unit,
) {
    val cap = LocalCapacitiesColors.current

    fun setFocusedBlockType(type: String) {
        if (blocks.isEmpty()) return
        val cur = blocks[focusedIndex]
        val nextType = if (cur.blockType == type) "paragraph" else type
        val next = blocks.toMutableList().also { it[focusedIndex] = cur.copy(blockType = nextType) }
        onMutateBlocks(next)
    }

    fun appendNewBlock(type: String = "paragraph") {
        val insertAt = (focusedIndex + 1).coerceAtMost(blocks.size)
        val blank = newTextBlock(blocks.firstOrNull()?.objectId.orEmpty(), insertAt, type)
        val next = blocks.toMutableList().also { it.add(insertAt, blank) }
        onMutateBlocks(next)
    }

    fun moveFocusedBlock(delta: Int) {
        val target = focusedIndex + delta
        if (target !in blocks.indices || focusedIndex !in blocks.indices) return
        val next = blocks.toMutableList()
        val item = next.removeAt(focusedIndex)
        next.add(target, item)
        onMutateBlocks(next)
    }

    Row(
        modifier = Modifier
            .fillMaxWidth()
            .background(cap.bgSurface)
            .border(1.dp, cap.borderSubtle)
            .navigationBarsPadding()
            .horizontalScroll(rememberScrollState())
            .padding(horizontal = 10.dp, vertical = 6.dp),
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        FormatPill("+ 段落") { appendNewBlock("paragraph") }
        FormatPill("H1") { setFocusedBlockType("heading1") }
        FormatPill("H2") { setFocusedBlockType("heading2") }
        FormatPill("☑ Todo") { setFocusedBlockType("todo") }
        FormatPill("• 箇条書き") { setFocusedBlockType("bullet") }
        FormatPill("❝ 引用") { setFocusedBlockType("quote") }
        FormatPill("{ } Code") { setFocusedBlockType("code") }
        FormatPill("@ リンク") { onInsertInlineMention() }
        FormatPill("# タグ") { onInsertInlineTag() }
        FormatPill("🖼 画像(CDR)") { onPickImageCdr() }
        FormatPill("📎 添付(SAF)") { onPickFileSaf() }
        FormatPill("↑") { moveFocusedBlock(-1) }
        FormatPill("↓") { moveFocusedBlock(1) }
    }
}

@Composable
private fun FormatPill(label: String, onClick: () -> Unit) {
    val cap = LocalCapacitiesColors.current
    Box(
        modifier = Modifier
            .clip(RoundedCornerShape(9.dp))
            .background(cap.bgElevated)
            .border(1.dp, cap.borderSubtle, RoundedCornerShape(9.dp))
            .clickable(onClick = onClick)
            .padding(horizontal = 10.dp, vertical = 6.dp),
    ) {
        Text(
            text = label,
            fontSize = 12.sp,
            fontWeight = FontWeight.Medium,
            color = cap.textPrimary,
        )
    }
}

private fun formatBytes(bytes: Long): String = when {
    bytes >= 1024 * 1024 -> String.format("%.1f MiB", bytes / (1024.0 * 1024.0))
    bytes >= 1024 -> String.format("%.1f KiB", bytes / 1024.0)
    else -> "$bytes B"
}
