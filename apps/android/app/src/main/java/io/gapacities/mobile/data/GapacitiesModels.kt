package io.gapacities.mobile.data

import org.json.JSONArray
import org.json.JSONObject

data class SecurityStatusUi(
    val passphraseEnabled: Boolean,
    val isLocked: Boolean,
    val autoLockMinutes: Int,
    val failedAttempts: Int,
    val confidentialObjectCount: Long,
    val walMode: String,
    val synchronousMode: String,
    val secureDelete: Boolean,
    val protectionMode: String, // "hardware" | "two_factor" | "passphrase" | "dpapi"
    val dbEncryptionCipher: String,
    val hasRecoveryKey: Boolean,
    val recoveryMode: Boolean,
    val recoveryError: String?,
    val confidentialLocked: Boolean,
)

data class SpaceUi(
    val id: String,
    val name: String,
    val icon: String,
    val color: String,
    val description: String,
    val updatedAt: String,
)

data class PropertyDefUi(
    val key: String,
    val label: String,
    val propType: String,
    val options: List<String>,
    val showInCard: Boolean,
)

data class ObjectTypeUi(
    val id: String,
    val spaceId: String,
    val slug: String,
    val name: String,
    val pluralName: String,
    val icon: String,
    val color: String,
    val layout: String,
    val isBuiltin: Boolean,
    val objectCount: Long,
    val propertiesSchema: List<PropertyDefUi>,
)

data class TagUi(
    val id: String,
    val spaceId: String,
    val name: String,
    val color: String,
    val description: String,
    val pinned: Boolean,
    val objectCount: Long,
)

data class CollectionUi(
    val id: String,
    val spaceId: String,
    val typeId: String?,
    val name: String,
    val icon: String,
    val color: String,
    val objectCount: Long,
)

data class FileAssetUi(
    val id: String,
    val spaceId: String,
    val protection: Int,
    val displayName: String,
    val originalExt: String,
    val mimeHint: String,
    val sizeBytes: Long,
    val diskBytes: Long,
    val previewKind: String, // "image" | "text" | "card"
    val previewReason: String?,
    val isExecutable: Boolean,
    val storeAvailable: Boolean,
)

data class BlockUi(
    val id: String,
    val objectId: String,
    val position: Long,
    val sortKey: String,
    val blockType: String,
    val content: String,
    val checked: Boolean,
    val mediaId: String?,
    val assetId: String?,
    val calloutIcon: String?,
    val codeLanguage: String?,
    val rawPropsJson: String,
) {
    fun toBlockInputJson(): JSONObject {
        val props = runCatching { org.json.JSONTokener(rawPropsJson).nextValue() }.getOrElse { JSONObject() }
        if (props is JSONObject) {
            if (blockType == "todo" && checked != props.optBoolean("checked", false)) {
                props.put("checked", checked)
            }
            if (!props.has("mediaId")) mediaId?.let { props.put("mediaId", it) }
            if (!props.has("assetId") && !props.has("fileAssetId")) assetId?.let { props.put("assetId", it) }
            if (!props.has("icon")) calloutIcon?.let { props.put("icon", it) }
            if (!props.has("language")) codeLanguage?.let { props.put("language", it) }
        }

        return JSONObject().apply {
            if (id.isNotBlank()) put("id", id)
            if (sortKey.isNotBlank()) put("sortKey", sortKey)
            put("blockType", blockType)
            put("content", content)
            put("props", props)
        }
    }
}

data class BacklinkUi(
    val sourceObjectId: String,
    val sourceTitle: String,
    val sourceTypeName: String,
    val sourceTypeIcon: String,
    val sourceTypeColor: String,
    val contextSnippet: String,
    val updatedAt: String,
)

data class ObjectSummaryUi(
    val id: String,
    val spaceId: String,
    val typeId: String,
    val typeSlug: String,
    val typeName: String,
    val typeIcon: String,
    val typeColor: String,
    val title: String,
    val subtitle: String,
    val icon: String?,
    val coverColor: String?,
    val dailyDate: String?,
    val excerpt: String,
    val pinned: Boolean,
    val isConfidential: Boolean,
    val isDeleted: Boolean,
    val wordCount: Long,
    val backlinkCount: Long,
    val revision: Long,
    val tagIds: List<String>,
    val collectionIds: List<String>,
    val propertiesMap: Map<String, String>,
    val rawPropertiesJson: String,
    val updatedAt: String,
    val coverMediaId: String? = null,
    val wideMode: Boolean = false,
    val deletedAt: String? = null,
)

data class ObjectDetailUi(
    val objectSummary: ObjectSummaryUi,
    val blocks: List<BlockUi>,
    val backlinks: List<BacklinkUi>,
    val outgoingLinks: List<ObjectSummaryUi>,
    val assetRefs: Map<String, FileAssetUi>,
    val hasConflictBackups: Boolean,
    val dailyNoteDraft: DailyNoteDraftUi? = null,
    val bodySaveDraft: BodySaveDraftUi? = null,
)

data class BodySaveDraftUi(val baseBlocks: List<BlockUi>, val saveFailed: Boolean = false)

data class DailyNoteDraftUi(
    val originalSummary: ObjectSummaryUi,
    val originalBlocks: List<BlockUi>,
    val saveFailed: Boolean = false,
    val lastWrite: DailyNoteDraftWriteUi? = null,
)

data class DailyNoteDraftWriteUi(
    val detail: ObjectDetailUi,
    val submittedSummary: ObjectSummaryUi,
    val submittedBlocks: List<BlockUi>,
    val createdHere: Boolean,
)

data class ObjectRevisionUi(
    val id: String,
    val objectId: String,
    val revision: Long,
    val title: String,
    val summary: String,
    val blockCount: Int,
    val isConflictBackup: Boolean,
    val createdAt: String,
)

data class SearchHitUi(
    val objectId: String,
    val title: String,
    val subtitle: String,
    val typeId: String,
    val typeName: String,
    val typeIcon: String,
    val typeColor: String,
    val dailyDate: String?,
    val snippet: String,
    val updatedAt: String,
)

data class CalendarDaySummaryUi(
    val date: String,
    val dailyNoteId: String?,
    val hasDailyContent: Boolean,
    val createdCount: Long,
    val referenceCount: Long,
    val openTaskCount: Long,
)

data class CalendarDayDetailUi(
    val date: String,
    val dailyNote: ObjectDetailUi?,
    val createdToday: List<ObjectSummaryUi>,
    val dateReferences: List<ObjectSummaryUi>,
)

data class TaskItemUi(
    val id: String,
    val source: String, // "block" | "task_object"
    val objectId: String,
    val objectTitle: String,
    val objectTypeName: String,
    val objectTypeIcon: String,
    val objectTypeColor: String,
    val dailyDate: String?,
    val blockId: String?,
    val text: String,
    val completed: Boolean,
    val dueDate: String?,
    val priority: String,
)

data class MemberPublicUi(
    val deviceId: String,
    val displayName: String,
    val platform: String,
    val writerOrd: Int,
    val status: String,
    val addedAtSeq: Long,
)

data class PolledJoinCandidateUi(
    val requestJson: String,
    val deviceId: String,
    val displayName: String,
    val platform: String,
    val sasCode: String,
)

data class SyncStatusUi(
    val initialized: Boolean,
    val syncVaultIdHex: String?,
    val localDeviceId: String,
    val currentKeyEpoch: Long,
    val recoveryEpoch: Long,
    val lastVerifiedHeadSeq: Long,
    val pendingOutboxOps: Long,
    val pendingConfidentialInboxPacks: Long,
    val remoteOnlyBlobCount: Long,
    val quarantinedReason: String?,
    val workerEndpoint: String,
    val members: List<MemberPublicUi>,
    val hasPendingInvite: Boolean = false,
    val hasPendingJoin: Boolean = false,
    val pendingJoinSas: String? = null,
    val quotaPausedReason: String? = null,
)

data class SyncCycleReportUi(
    val pulledCommits: Int,
    val appliedNormalOps: Int,
    val appliedConfidentialOps: Int,
    val deferredConfidentialPacks: Int,
    val pushedCommitSeq: Long?,
    val rescuedObjects: Int,
    val conflictBackupsCreated: Int,
    val headSeq: Long,
    val quotaPausedReason: String? = null,
)

data class CloudflareMonitorConfigUi(
    val accountId: String,
    val hasApiToken: Boolean,
    val billableEnabled: Boolean,
    val hardBrakeEnabled: Boolean,
    val hardBrakePct: Int,
)

data class CloudflareQuotaMetricUi(
    val id: String,
    val service: String,
    val label: String,
    val unit: String,
    val resetCycle: String,
    val used: Long,
    val freeLimit: Long,
    val usagePct: Double,
    val isEstimated: Boolean,
    val projectedEndPct: Double?,
    val overagePolicy: String,
    val status: String,
)

data class QuotaOverviewUi(
    val level: String,
    val compact: String,
    val message: String,
    val r2StorageBytes: Long?,
    val r2StorageLimitBytes: Long,
    val r2ClassAOps: Long?,
    val r2ClassALimitOps: Long,
    val workersRequestsToday: Long?,
    val workersRequestsLimit: Long,
    val isEstimatedStorage: Boolean,
    val hardBrakeActive: Boolean,
    val hardBrakeReason: String?,
    val expiresAt: Long?,
    val details: List<Pair<String, String>>,
)

data class CloudflareUsageReportUi(
    val overview: QuotaOverviewUi,
    val source: String,
    val configured: Boolean,
    val accountIdMasked: String?,
    val fetchedAt: Long?,
    val overallStatus: String,
    val hardBrakeEnabled: Boolean,
    val hardBrakePct: Int,
    val metrics: List<CloudflareQuotaMetricUi>,
    val cpuSummaryText: String?,
    val billableUsd: Double?,
    val estimatedVaultR2Bytes: Long,
    val vaultBlobsBytes: Long,
    val vaultBlobCount: Long,
    val vaultCommitCount: Long,
    val warnings: List<String>,
)

data class VaultHealthUi(
    val integrityOk: Boolean,
    val integrityDetails: String,
    val foreignKeysOk: Boolean,
    val dbSizeBytes: Long,
    val activeBlobBytes: Long,
    val totalObjects: Long,
    val totalBlocks: Long,
)

data class SpaceBootstrapUi(
    val spaces: List<SpaceUi>,
    val activeSpace: SpaceUi,
    val objectTypes: List<ObjectTypeUi>,
    val tags: List<TagUi>,
    val collections: List<CollectionUi>,
    val pinnedObjects: List<ObjectSummaryUi>,
    val recentObjects: List<ObjectSummaryUi>,
    val trashCount: Long,
)

/**
 * Canonical Inline AST Segment (`#[[tagId|name]]` and `@[[objId|label]]`) matching `crates/gapacities-core/src/ast.rs`.
 */
sealed interface InlineAstSegment {
    data class PlainText(val text: String) : InlineAstSegment
    data class InlineTagRef(val tagId: String, val displayName: String) : InlineAstSegment
    data class InlineObjectMention(val objectId: String, val label: String) : InlineAstSegment
}

object GapacitiesParsers {

    private val INLINE_AST_REGEX =
        Regex("""([#@])\[\[([^|\]]+)\|([^\]]+)]]""")

    fun parseInlineAstSegments(content: String): List<InlineAstSegment> {
        if (content.isEmpty()) return emptyList()
        val out = ArrayList<InlineAstSegment>()
        var cursor = 0
        for (m in INLINE_AST_REGEX.findAll(content)) {
            if (m.range.first > cursor) {
                out += InlineAstSegment.PlainText(content.substring(cursor, m.range.first))
            }
            val sigil = m.groupValues[1]
            val id = m.groupValues[2].trim()
            val label = m.groupValues[3].trim()
            if (sigil == "#") {
                out += InlineAstSegment.InlineTagRef(id, label)
            } else {
                out += InlineAstSegment.InlineObjectMention(id, label)
            }
            cursor = m.range.last + 1
        }
        if (cursor < content.length) {
            out += InlineAstSegment.PlainText(content.substring(cursor))
        }
        return out
    }

    fun formatInlineTagToken(tagId: String, name: String): String =
        "#[[${tagId.trim()}|${name.replace("]", "").trim()}]]"

    fun formatInlineObjectMention(objectId: String, title: String): String =
        "@[[${objectId.trim()}|${title.replace("]", "").trim().ifEmpty { "無題" }}]]"

    private fun JSONObject.optNullableString(key: String): String? =
        if (isNull(key)) null else optString(key).takeIf { it.isNotEmpty() }

    private fun JSONArray?.toStringList(): List<String> {
        if (this == null) return emptyList()
        return List(length()) { idx -> optString(idx) }.filter { it.isNotEmpty() }
    }

    fun parseSecurityStatus(j: JSONObject): SecurityStatusUi = SecurityStatusUi(
        passphraseEnabled = j.optBoolean("passphraseEnabled", false),
        isLocked = j.optBoolean("isLocked", true),
        autoLockMinutes = j.optInt("autoLockMinutes", 15),
        failedAttempts = j.optInt("failedAttempts", 0),
        confidentialObjectCount = j.optLong("confidentialObjectCount", 0L),
        walMode = j.optString("walMode", "wal"),
        synchronousMode = j.optString("synchronousMode", "NORMAL"),
        secureDelete = j.optBoolean("secureDelete", true),
        protectionMode = j.optString("protectionMode", "hardware"),
        dbEncryptionCipher = j.optString("dbEncryptionCipher", "chacha20"),
        hasRecoveryKey = j.optBoolean("hasRecoveryKey", false),
        recoveryMode = j.optBoolean("recoveryMode", false),
        recoveryError = j.optNullableString("recoveryError"),
        confidentialLocked = j.optBoolean("confidentialLocked", true),
    )

    fun parseSpace(j: JSONObject): SpaceUi = SpaceUi(
        id = j.optString("id"),
        name = j.optString("name", "Space"),
        icon = j.optString("icon", "🌌"),
        color = j.optString("color", "indigo"),
        description = j.optString("description"),
        updatedAt = j.optString("updatedAt"),
    )

    fun parseObjectType(j: JSONObject): ObjectTypeUi {
        val propsArr = j.optJSONArray("propertiesSchema")
        val schema = if (propsArr == null) emptyList() else List(propsArr.length()) { i ->
            val p = propsArr.getJSONObject(i)
            PropertyDefUi(
                key = p.optString("key"),
                label = p.optString("label"),
                propType = p.optString("propType", "text"),
                options = p.optJSONArray("options").toStringList(),
                showInCard = p.optBoolean("showInCard", false),
            )
        }
        return ObjectTypeUi(
            id = j.optString("id"),
            spaceId = j.optString("spaceId"),
            slug = j.optString("slug"),
            name = j.optString("name"),
            pluralName = j.optString("pluralName", j.optString("name")),
            icon = j.optString("icon", "📄"),
            color = j.optString("color", "blue"),
            layout = j.optString("layout", "standard"),
            isBuiltin = j.optBoolean("isBuiltin", false),
            objectCount = j.optLong("objectCount", 0L),
            propertiesSchema = schema,
        )
    }

    fun parseTag(j: JSONObject): TagUi = TagUi(
        id = j.optString("id"),
        spaceId = j.optString("spaceId"),
        name = j.optString("name"),
        color = j.optString("color", "indigo"),
        description = j.optString("description"),
        pinned = j.optBoolean("pinned", false),
        objectCount = j.optLong("objectCount", 0L),
    )

    fun parseCollection(j: JSONObject): CollectionUi = CollectionUi(
        id = j.optString("id"),
        spaceId = j.optString("spaceId"),
        typeId = j.optNullableString("typeId"),
        name = j.optString("name"),
        icon = j.optString("icon", "📁"),
        color = j.optString("color", "teal"),
        objectCount = j.optLong("objectCount", 0L),
    )

    fun parseFileAsset(j: JSONObject): FileAssetUi = FileAssetUi(
        id = j.optString("id"),
        spaceId = j.optString("spaceId"),
        protection = j.optInt("protection", 0),
        displayName = j.optString("displayName", "file"),
        originalExt = j.optString("originalExt"),
        mimeHint = j.optString("mimeHint"),
        sizeBytes = j.optLong("sizeBytes", 0L),
        diskBytes = j.optLong("diskBytes", 0L),
        previewKind = j.optString("previewKind", "card"),
        previewReason = j.optNullableString("previewReason"),
        isExecutable = j.optBoolean("isExecutable", false),
        storeAvailable = j.optBoolean("storeAvailable", true),
    )

    fun parseBlock(j: JSONObject): BlockUi {
        val rawProps = j.opt("props") ?: JSONObject()
        val props = rawProps as? JSONObject ?: JSONObject()
        return BlockUi(
            id = j.optString("id"),
            objectId = j.optString("objectId"),
            position = j.optLong("position", 0L),
            sortKey = j.optString("sortKey"),
            blockType = j.optString("blockType", "paragraph"),
            content = j.optString("content"),
            checked = props.optBoolean("checked", false),
            mediaId = props.optNullableString("mediaId"),
            assetId = props.optNullableString("assetId") ?: props.optNullableString("fileAssetId"),
            calloutIcon = props.optNullableString("icon"),
            codeLanguage = props.optNullableString("language"),
            rawPropsJson = if (rawProps is String) JSONObject.quote(rawProps) else rawProps.toString(),
        )
    }

    fun parseObjectSummary(j: JSONObject): ObjectSummaryUi {
        val propsObj = j.optJSONObject("properties") ?: JSONObject()
        val propsMap = LinkedHashMap<String, String>()
        val keys = propsObj.keys()
        while (keys.hasNext()) {
            val k = keys.next()
            if (!propsObj.isNull(k)) {
                propsMap[k] = propsObj.opt(k)?.toString().orEmpty()
            }
        }
        return ObjectSummaryUi(
            id = j.optString("id"),
            spaceId = j.optString("spaceId"),
            typeId = j.optString("typeId"),
            typeSlug = j.optString("typeSlug"),
            typeName = j.optString("typeName", "Page"),
            typeIcon = j.optString("typeIcon", "📄"),
            typeColor = j.optString("typeColor", "blue"),
            title = j.optString("title"),
            subtitle = j.optString("subtitle"),
            icon = j.optNullableString("icon"),
            coverColor = j.optNullableString("coverColor"),
            dailyDate = j.optNullableString("dailyDate"),
            excerpt = j.optString("excerpt"),
            pinned = j.optBoolean("pinned", false),
            isConfidential = j.optBoolean("isConfidential", false),
            isDeleted = j.optBoolean("isDeleted", false),
            wordCount = j.optLong("wordCount", 0L),
            backlinkCount = j.optLong("backlinkCount", 0L),
            revision = j.optLong("revision", 1L),
            tagIds = j.optJSONArray("tagIds").toStringList(),
            collectionIds = j.optJSONArray("collectionIds").toStringList(),
            propertiesMap = propsMap,
            rawPropertiesJson = propsObj.toString(),
            updatedAt = j.optString("updatedAt"),
            coverMediaId = j.optNullableString("coverMediaId"),
            wideMode = j.optBoolean("wideMode", false),
            deletedAt = j.optNullableString("deletedAt"),
        )
    }

    fun parseObjectSummaryList(arr: JSONArray): List<ObjectSummaryUi> =
        List(arr.length()) { i -> parseObjectSummary(arr.getJSONObject(i)) }

    fun parseObjectDetail(j: JSONObject): ObjectDetailUi {
        val blocksArr = j.optJSONArray("blocks") ?: JSONArray()
        val backlinksArr = j.optJSONArray("backlinks") ?: JSONArray()
        val outgoingArr = j.optJSONArray("outgoingLinks") ?: JSONArray()
        val assetsObj = j.optJSONObject("assetRefs") ?: JSONObject()
        val assetMap = LinkedHashMap<String, FileAssetUi>()
        val aKeys = assetsObj.keys()
        while (aKeys.hasNext()) {
            val k = aKeys.next()
            assetsObj.optJSONObject(k)?.let { assetMap[k] = parseFileAsset(it) }
        }
        return ObjectDetailUi(
            objectSummary = parseObjectSummary(j.getJSONObject("object")),
            blocks = List(blocksArr.length()) { i -> parseBlock(blocksArr.getJSONObject(i)) },
            backlinks = List(backlinksArr.length()) { i ->
                val b = backlinksArr.getJSONObject(i)
                BacklinkUi(
                    sourceObjectId = b.optString("sourceObjectId"),
                    sourceTitle = b.optString("sourceTitle"),
                    sourceTypeName = b.optString("sourceTypeName"),
                    sourceTypeIcon = b.optString("sourceTypeIcon", "📄"),
                    sourceTypeColor = b.optString("sourceTypeColor", "blue"),
                    contextSnippet = b.optString("contextSnippet"),
                    updatedAt = b.optString("updatedAt"),
                )
            },
            outgoingLinks = parseObjectSummaryList(outgoingArr),
            assetRefs = assetMap,
            hasConflictBackups = j.optBoolean("hasConflictBackups", false),
        )
    }

    fun parseSpaceBootstrap(j: JSONObject): SpaceBootstrapUi {
        val spacesArr = j.optJSONArray("spaces") ?: JSONArray()
        val typesArr = j.optJSONArray("objectTypes") ?: JSONArray()
        val tagsArr = j.optJSONArray("tags") ?: JSONArray()
        val colsArr = j.optJSONArray("collections") ?: JSONArray()
        val pinnedArr = j.optJSONArray("pinnedObjects") ?: JSONArray()
        val recentArr = j.optJSONArray("recentObjects") ?: JSONArray()
        return SpaceBootstrapUi(
            spaces = List(spacesArr.length()) { i -> parseSpace(spacesArr.getJSONObject(i)) },
            activeSpace = parseSpace(j.getJSONObject("activeSpace")),
            objectTypes = List(typesArr.length()) { i -> parseObjectType(typesArr.getJSONObject(i)) },
            tags = List(tagsArr.length()) { i -> parseTag(tagsArr.getJSONObject(i)) },
            collections = List(colsArr.length()) { i -> parseCollection(colsArr.getJSONObject(i)) },
            pinnedObjects = parseObjectSummaryList(pinnedArr),
            recentObjects = parseObjectSummaryList(recentArr),
            trashCount = j.optLong("trashCount", 0L),
        )
    }

    fun parseTaskList(arr: JSONArray): List<TaskItemUi> =
        List(arr.length()) { i ->
            val t = arr.getJSONObject(i)
            TaskItemUi(
                id = t.optString("id"),
                source = t.optString("source", "block"),
                objectId = t.optString("objectId"),
                objectTitle = t.optString("objectTitle"),
                objectTypeName = t.optString("objectTypeName"),
                objectTypeIcon = t.optString("objectTypeIcon", "📄"),
                objectTypeColor = t.optString("objectTypeColor", "blue"),
                dailyDate = t.optNullableString("dailyDate"),
                blockId = t.optNullableString("blockId"),
                text = t.optString("text"),
                completed = t.optBoolean("completed", false),
                dueDate = t.optNullableString("dueDate"),
                priority = t.optString("priority", "medium"),
            )
        }

    fun parseSearchHits(arr: JSONArray): List<SearchHitUi> =
        List(arr.length()) { i ->
            val h = arr.getJSONObject(i)
            SearchHitUi(
                objectId = h.optString("objectId"),
                title = h.optString("title"),
                subtitle = h.optString("subtitle"),
                typeId = h.optString("typeId"),
                typeName = h.optString("typeName"),
                typeIcon = h.optString("typeIcon", "📄"),
                typeColor = h.optString("typeColor", "blue"),
                dailyDate = h.optNullableString("dailyDate"),
                snippet = h.optString("snippet"),
                updatedAt = h.optString("updatedAt"),
            )
        }

    fun parseCalendarRange(arr: JSONArray): List<CalendarDaySummaryUi> =
        List(arr.length()) { i ->
            val d = arr.getJSONObject(i)
            CalendarDaySummaryUi(
                date = d.optString("date"),
                dailyNoteId = d.optNullableString("dailyNoteId"),
                hasDailyContent = d.optBoolean("hasDailyContent", false),
                createdCount = d.optLong("createdCount", 0L),
                referenceCount = d.optLong("referenceCount", 0L),
                openTaskCount = d.optLong("openTaskCount", 0L),
            )
        }

    fun parseCalendarDayDetail(j: JSONObject): CalendarDayDetailUi = CalendarDayDetailUi(
        date = j.optString("date"),
        dailyNote = j.optJSONObject("dailyNote")?.let(::parseObjectDetail),
        createdToday = parseObjectSummaryList(j.optJSONArray("createdToday") ?: JSONArray()),
        dateReferences = parseObjectSummaryList(j.optJSONArray("dateReferences") ?: JSONArray()),
    )

    fun parseRevisions(arr: JSONArray): List<ObjectRevisionUi> =
        List(arr.length()) { i ->
            val r = arr.getJSONObject(i)
            ObjectRevisionUi(
                id = r.optString("id"),
                objectId = r.optString("objectId"),
                revision = r.optLong("revision", 1L),
                title = r.optString("title"),
                summary = r.optString("summary"),
                blockCount = r.optInt("blockCount", 0),
                isConflictBackup = r.optBoolean("isConflictBackup", false),
                createdAt = r.optString("createdAt"),
            )
        }

    fun parseSyncStatus(j: JSONObject): SyncStatusUi {
        val memArr = j.optJSONArray("members") ?: JSONArray()
        return SyncStatusUi(
            initialized = j.optBoolean("initialized", false),
            syncVaultIdHex = j.optNullableString("syncVaultIdHex"),
            localDeviceId = j.optString("localDeviceId"),
            currentKeyEpoch = j.optLong("currentKeyEpoch", 0L),
            recoveryEpoch = j.optLong("recoveryEpoch", 0L),
            lastVerifiedHeadSeq = j.optLong("lastVerifiedHeadSeq", 0L),
            pendingOutboxOps = j.optLong("pendingOutboxOps", 0L),
            pendingConfidentialInboxPacks = j.optLong("pendingConfidentialInboxPacks", 0L),
            remoteOnlyBlobCount = j.optLong("remoteOnlyBlobCount", 0L),
            quarantinedReason = j.optNullableString("quarantinedReason"),
            workerEndpoint = j.optString("workerEndpoint"),
            members = List(memArr.length()) { i ->
                val m = memArr.getJSONObject(i)
                MemberPublicUi(
                    deviceId = m.optString("deviceId"),
                    displayName = m.optString("displayName"),
                    platform = m.optString("platform", "android"),
                    writerOrd = m.optInt("writerOrd", 0),
                    status = m.optString("status", "active"),
                    addedAtSeq = m.optLong("addedAtSeq", 0L),
                )
            },
            hasPendingInvite = j.optBoolean("hasPendingInvite", false),
            hasPendingJoin = j.optBoolean("hasPendingJoin", false),
            pendingJoinSas = j.optNullableString("pendingJoinSas"),
            quotaPausedReason = j.optNullableString("quotaPausedReason"),
        )
    }

    fun parseSyncCycleReport(j: JSONObject): SyncCycleReportUi = SyncCycleReportUi(
        pulledCommits = j.optInt("pulledCommits", 0),
        appliedNormalOps = j.optInt("appliedNormalOps", 0),
        appliedConfidentialOps = j.optInt("appliedConfidentialOps", 0),
        deferredConfidentialPacks = j.optInt("deferredConfidentialPacks", 0),
        pushedCommitSeq = if (j.isNull("pushedCommitSeq")) null else j.optLong("pushedCommitSeq"),
        rescuedObjects = j.optInt("rescuedObjects", 0),
        conflictBackupsCreated = j.optInt("conflictBackupsCreated", 0),
        headSeq = j.optLong("headSeq", 0L),
        quotaPausedReason = j.optNullableString("quotaPausedReason"),
    )

    fun parseCloudflareMonitorConfig(j: JSONObject): CloudflareMonitorConfigUi =
        CloudflareMonitorConfigUi(
            accountId = j.optString("accountId"),
            hasApiToken = j.optBoolean("hasApiToken", false),
            billableEnabled = j.optBoolean("billableEnabled", false),
            hardBrakeEnabled = j.optBoolean("hardBrakeEnabled", true),
            hardBrakePct = j.optInt("hardBrakePct", 90),
        )

    fun parseCloudflareUsageReport(j: JSONObject): CloudflareUsageReportUi {
        val ov = j.optJSONObject("overview") ?: JSONObject()
        val detArr = ov.optJSONArray("details") ?: JSONArray()
        val details = ArrayList<Pair<String, String>>(detArr.length())
        for (i in 0 until detArr.length()) {
            val pair = detArr.optJSONArray(i) ?: continue
            if (pair.length() >= 2) {
                details += pair.optString(0) to pair.optString(1)
            }
        }
        val overview = QuotaOverviewUi(
            level = ov.optString("level", "unknown"),
            compact = ov.optString("compact", "R2 —"),
            message = ov.optString("message", ""),
            r2StorageBytes = if (ov.isNull("r2StorageBytes")) null else ov.optLong("r2StorageBytes"),
            r2StorageLimitBytes = ov.optLong("r2StorageLimitBytes", 10_000_000_000L),
            r2ClassAOps = if (ov.isNull("r2ClassAOps")) null else ov.optLong("r2ClassAOps"),
            r2ClassALimitOps = ov.optLong("r2ClassALimitOps", 1_000_000L),
            workersRequestsToday = if (ov.isNull("workersRequestsToday")) null else ov.optLong("workersRequestsToday"),
            workersRequestsLimit = ov.optLong("workersRequestsLimit", 100_000L),
            isEstimatedStorage = ov.optBoolean("isEstimatedStorage", false),
            hardBrakeActive = ov.optBoolean("hardBrakeActive", false),
            hardBrakeReason = ov.optNullableString("hardBrakeReason"),
            expiresAt = if (ov.isNull("expiresAt")) null else ov.optLong("expiresAt"),
            details = details,
        )

        val mArr = j.optJSONArray("metrics") ?: JSONArray()
        val metrics = List(mArr.length()) { i ->
            val m = mArr.getJSONObject(i)
            CloudflareQuotaMetricUi(
                id = m.optString("id"),
                service = m.optString("service"),
                label = m.optString("label"),
                unit = m.optString("unit"),
                resetCycle = m.optString("resetCycle"),
                used = m.optLong("used", 0L),
                freeLimit = m.optLong("freeLimit", 1L),
                usagePct = m.optDouble("usagePct", 0.0),
                isEstimated = m.optBoolean("isEstimated", false),
                projectedEndPct = if (m.isNull("projectedEndPct")) null else m.optDouble("projectedEndPct"),
                overagePolicy = m.optString("overagePolicy", "payg_guarded"),
                status = m.optString("status", "ok"),
            )
        }

        val cpu = j.optJSONObject("workersCpu")
            ?.optJSONObject("profile")
            ?.optJSONObject("http")
            ?.let { w ->
                String.format(
                    java.util.Locale.JAPAN,
                    "P50 %.2f / P95 %.2f / P99 %.2f ms (超過 %d件)",
                    w.optDouble("p50Ms", 0.0),
                    w.optDouble("p95Ms", 0.0),
                    w.optDouble("p99Ms", 0.0),
                    w.optLong("exceeded", 0L),
                )
            }
        val billUsd = j.optJSONObject("billable")?.optDouble("currentPeriodUsd")
        val ledger = j.optJSONObject("vaultLedger") ?: JSONObject()
        val warnArr = j.optJSONArray("warnings") ?: JSONArray()
        val warnings = List(warnArr.length()) { i -> warnArr.optString(i) }.filter { it.isNotBlank() }

        return CloudflareUsageReportUi(
            overview = overview,
            source = j.optString("source", "unconfigured"),
            configured = j.optBoolean("configured", false),
            accountIdMasked = j.optNullableString("accountIdMasked"),
            fetchedAt = if (j.isNull("fetchedAt")) null else j.optLong("fetchedAt"),
            overallStatus = j.optString("overallStatus", "unknown"),
            hardBrakeEnabled = j.optBoolean("hardBrakeEnabled", true),
            hardBrakePct = j.optInt("hardBrakePct", 90),
            metrics = metrics,
            cpuSummaryText = cpu,
            billableUsd = billUsd,
            estimatedVaultR2Bytes = ledger.optLong("estimatedTotalR2Bytes", 0L),
            vaultBlobsBytes = ledger.optLong("blobsBytes", 0L),
            vaultBlobCount = ledger.optLong("blobCount", 0L),
            vaultCommitCount = ledger.optLong("commitCount", 0L),
            warnings = warnings,
        )
    }

    fun parseVaultHealth(j: JSONObject): VaultHealthUi = VaultHealthUi(
        integrityOk = j.optBoolean("integrityOk", false),
        integrityDetails = j.optString("integrityDetails"),
        foreignKeysOk = j.optBoolean("foreignKeysOk", false),
        dbSizeBytes = j.optLong("dbSizeBytes", 0L),
        activeBlobBytes = j.optLong("activeBlobBytes", 0L),
        totalObjects = j.optLong("totalObjects", 0L),
        totalBlocks = j.optLong("totalBlocks", 0L),
    )
}
