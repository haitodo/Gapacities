package io.gapacities.mobile.ui.screens

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.ChevronRight
import androidx.compose.material3.Icon
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.key
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import io.gapacities.mobile.ui.ObjectListFilter
import io.gapacities.mobile.ui.ObjectListLoadStatus
import io.gapacities.mobile.ui.StudioUiState
import io.gapacities.mobile.ui.components.StudioHeaderButton
import io.gapacities.mobile.ui.components.StudioIcons
import io.gapacities.mobile.ui.components.WorkspaceBadge
import io.gapacities.mobile.ui.currentObjectListRead
import io.gapacities.mobile.ui.theme.LocalCapacitiesColors

@Composable
internal fun ObjectListScreen(
    state: StudioUiState,
    onSelectFilter: (ObjectListFilter?) -> Unit,
    onMovePage: (Int) -> Unit,
    onRetryPage: () -> Unit,
    onOpenObject: (String) -> Unit,
) {
    val cap = LocalCapacitiesColors.current
    val filter = state.objectListFilter
    val rootListState = key(state.activeSpace?.id) { rememberLazyListState() }
    if (filter == null) {
        LazyColumn(
            modifier = Modifier.fillMaxSize(),
            state = rootListState,
            contentPadding = PaddingValues(start = 14.dp, end = 14.dp, top = 7.dp, bottom = 20.dp),
        ) {
            item {
                Text(
                    "オブジェクト一覧",
                    color = cap.textPrimary,
                    style = MaterialTheme.typography.headlineSmall,
                    modifier = Modifier.padding(horizontal = 8.dp, vertical = 10.dp).semantics { heading() },
                )
                ObjectBrowseRow("すべてのオブジェクト", "objects", "indigo") {
                    onSelectFilter(ObjectListFilter.All)
                }
            }
            if (state.pinnedObjects.isNotEmpty()) {
                item { WorkspaceHeading("ピン留め") }
                items(state.pinnedObjects.take(4), key = { "pin_${it.id}" }) { obj ->
                    WorkspaceObjectRow(obj, compact = true) { onOpenObject(obj.id) }
                }
                if (state.pinnedObjects.size > 4) {
                    item {
                        ObjectBrowseRow("すべてのピン留め", "pin", "amber") {
                            onSelectFilter(ObjectListFilter.Pinned)
                        }
                    }
                }
            }
            item { WorkspaceHeading("コレクション", count = state.collections.size) }
            if (state.collections.isEmpty()) {
                item { WorkspaceMessage("コレクションはまだありません") }
            }
            items(state.collections, key = { "collection_${it.id}" }) { collection ->
                ObjectBrowseRow(collection.name, collection.icon, collection.color, collection.objectCount) {
                    onSelectFilter(ObjectListFilter.Collection(collection.id))
                }
            }
            if (state.objectTypes.isNotEmpty()) {
                item { WorkspaceHeading("オブジェクトタイプ", count = state.objectTypes.size) }
                items(state.objectTypes, key = { "type_${it.id}" }) { type ->
                    ObjectBrowseRow(type.pluralName.ifBlank { type.name }, type.icon, type.color, type.objectCount) {
                        onSelectFilter(ObjectListFilter.Type(type.id))
                    }
                }
            }
        }
        return
    }

    val onBack = { onSelectFilter(null) }
    BackHandler(onBack = onBack)
    val type = (filter as? ObjectListFilter.Type)?.let { selected ->
        state.objectTypes.firstOrNull { it.id == selected.id }
    }
    val collection = (filter as? ObjectListFilter.Collection)?.let { selected ->
        state.collections.firstOrNull { it.id == selected.id }
    }
    val title = when (filter) {
        ObjectListFilter.All -> "すべてのオブジェクト"
        ObjectListFilter.Pinned -> "ピン留め"
        is ObjectListFilter.Type -> type?.let { it.pluralName.ifBlank { it.name } } ?: "オブジェクトタイプ"
        is ObjectListFilter.Collection -> collection?.name ?: "コレクション"
    }
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .padding(start = 12.dp, end = 12.dp, top = 10.dp, bottom = 6.dp)
            .heightIn(min = 48.dp),
        horizontalArrangement = Arrangement.spacedBy(6.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        StudioHeaderButton(StudioIcons.Back, "オブジェクト一覧に戻る", onClick = onBack, iconSize = 24.dp)
        when {
            type != null -> WorkspaceBadge(type.icon, type.color)
            collection != null -> WorkspaceBadge(collection.icon, collection.color)
            filter == ObjectListFilter.Pinned -> WorkspaceBadge("pin", "amber")
            else -> WorkspaceBadge("objects", "indigo")
        }
        Text(
            title,
            modifier = Modifier.weight(1f).padding(horizontal = 4.dp).semantics { heading() },
            style = MaterialTheme.typography.titleMedium,
            color = cap.textPrimary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
    val read = state.currentObjectListRead
    val page = read?.page
    val loading = read == null || read.status == ObjectListLoadStatus.Loading
    if (page != null && (page.hasNext || page.index > 0)) {
        Row(
            Modifier.fillMaxWidth().padding(horizontal = 16.dp),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            TextButton(onClick = { onMovePage(-1) }, enabled = !loading && page.index > 0) {
                Text("前へ")
            }
            Text("${page.index.toLong() + 1}ページ", color = cap.textPrimary, style = MaterialTheme.typography.labelLarge)
            TextButton(onClick = { onMovePage(1) }, enabled = !loading && page.hasNext) {
                Text("次へ")
            }
        }
    }
    if (loading) LinearProgressIndicator(Modifier.fillMaxWidth())
    if (read?.status == ObjectListLoadStatus.Failed) {
        Row(
            Modifier.fillMaxWidth().padding(horizontal = 16.dp),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text("一覧を読み込めませんでした", Modifier.weight(1f), color = cap.textSecondary)
            TextButton(onClick = onRetryPage) { Text("再試行") }
        }
    }
    key(filter, page?.index) {
        LazyColumn(
            modifier = Modifier.fillMaxSize(),
            contentPadding = PaddingValues(horizontal = 16.dp, vertical = 12.dp),
        ) {
            if (page != null && page.objects.isEmpty() && !loading) {
                item {
                    WorkspaceMessage(
                        when (filter) {
                            ObjectListFilter.All -> "オブジェクトはまだありません"
                            ObjectListFilter.Pinned -> "ピン留めされたオブジェクトはありません"
                            is ObjectListFilter.Type -> "このタイプのオブジェクトはまだありません"
                            is ObjectListFilter.Collection -> "このコレクションにオブジェクトはありません"
                        }
                    )
                }
            }
            items(page?.objects.orEmpty(), key = { it.id }) { obj ->
                WorkspaceObjectRow(obj) { onOpenObject(obj.id) }
            }
        }
    }
}

@Composable
private fun ObjectBrowseRow(
    title: String,
    icon: String,
    color: String,
    count: Long? = null,
    onClick: () -> Unit,
) {
    val cap = LocalCapacitiesColors.current
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(min = 48.dp)
            .clip(RoundedCornerShape(8.dp))
            .clickable(role = Role.Button, onClick = onClick)
            .padding(horizontal = 12.dp, vertical = 5.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        WorkspaceBadge(icon, color, size = 24.dp)
        Text(
            title,
            modifier = Modifier.weight(1f),
            style = MaterialTheme.typography.bodyLarge,
            color = cap.textPrimary,
            maxLines = 2,
            overflow = TextOverflow.Ellipsis,
        )
        if (count != null) {
            Text(count.toString(), style = MaterialTheme.typography.bodySmall, color = cap.textSecondary)
        }
        Icon(Icons.Outlined.ChevronRight, null, tint = cap.textSecondary, modifier = Modifier.size(16.dp))
    }
}
