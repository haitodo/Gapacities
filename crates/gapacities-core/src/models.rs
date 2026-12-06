use std::collections::HashMap;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

/// Distinguish omitted JSON keys (`None`) from explicit `null` (`Some(None)`) for patch DTOs.
fn deserialize_some<'de, T, D>(deserializer: D) -> Result<Option<T>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Space {
    pub id: String,
    pub name: String,
    pub icon: String,
    pub color: String,
    pub description: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PropertyDefinition {
    pub key: String,
    pub label: String,
    pub prop_type: String, // text | number | date | select | multi_select | checkbox | url | rating
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default)]
    pub show_in_card: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectType {
    pub id: String,
    pub space_id: String,
    pub slug: String,
    pub name: String,
    pub plural_name: String,
    pub description: String,
    pub icon: String,
    pub color: String,
    pub layout: String, // standard | index_card | profile | encyclopedia
    pub is_builtin: bool,
    pub sort_order: i64,
    pub properties_schema: Vec<PropertyDefinition>,
    #[serde(default = "default_json_object")]
    pub ui_config: Value,
    #[serde(default)]
    pub default_template_id: Option<String>,
    pub object_count: i64,
    #[serde(default)]
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Block {
    pub id: String,
    pub object_id: String,
    pub position: i64,
    #[serde(default)]
    pub sort_key: String,
    pub block_type: String, // paragraph | heading1..4 | todo | bullet | numbered | toggle | quote | callout | code | table | divider | group | object_ref | image | attachment
    pub content: String,
    pub props: Value,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlockInput {
    pub id: Option<String>,
    #[serde(default)]
    pub sort_key: Option<String>,
    pub block_type: String,
    pub content: String,
    #[serde(default = "default_json_object")]
    pub props: Value,
}

fn default_json_object() -> Value {
    Value::Object(serde_json::Map::new())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tag {
    pub id: String,
    pub space_id: String,
    pub name: String,
    pub color: String,
    pub description: String,
    pub pinned: bool,
    pub object_count: i64,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Collection {
    pub id: String,
    pub space_id: String,
    pub type_id: Option<String>,
    pub name: String,
    pub description: String,
    pub icon: String,
    pub color: String,
    pub object_count: i64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectSummary {
    pub id: String,
    pub space_id: String,
    pub type_id: String,
    pub type_slug: String,
    pub type_name: String,
    pub type_icon: String,
    pub type_color: String,
    pub title: String,
    pub subtitle: String,
    pub icon: Option<String>,
    pub cover_color: Option<String>,
    pub cover_media_id: Option<String>,
    pub wide_mode: bool,
    pub daily_date: Option<String>,
    pub properties: Value,
    pub excerpt: String,
    pub pinned: bool,
    pub is_confidential: bool,
    pub is_deleted: bool,
    pub deleted_at: Option<String>,
    pub word_count: i64,
    pub backlink_count: i64,
    pub revision: i64,
    pub created_day: String,
    pub tag_ids: Vec<String>,
    pub collection_ids: Vec<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BacklinkItem {
    pub source_object_id: String,
    pub source_title: String,
    #[serde(default)]
    pub source_type_slug: String,
    pub source_type_name: String,
    pub source_type_icon: String,
    pub source_type_color: String,
    pub source_daily_date: Option<String>,
    pub source_block_id: Option<String>,
    pub link_kind: String,
    pub context_snippet: String,
    #[serde(default)]
    pub source_highlight_color: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileAssetSummary {
    pub id: String,
    pub space_id: String,
    pub protection: u8,
    pub display_name: String,
    pub original_ext: String,
    pub mime_hint: String,
    pub size_bytes: i64,
    pub disk_bytes: i64,
    pub preview_kind: String, // "image" | "text" | "card"
    pub preview_reason: Option<String>,
    pub origin_zone: i64,
    pub is_executable: bool,
    pub store_available: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectDetail {
    pub object: ObjectSummary,
    pub blocks: Vec<Block>,
    pub backlinks: Vec<BacklinkItem>,
    pub outgoing_links: Vec<ObjectSummary>,
    #[serde(default)]
    pub asset_refs: HashMap<String, FileAssetSummary>,
    #[serde(default)]
    pub has_conflict_backups: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchHit {
    pub object_id: String,
    pub title: String,
    pub subtitle: String,
    pub type_id: String,
    pub type_name: String,
    pub type_icon: String,
    pub type_color: String,
    pub daily_date: Option<String>,
    pub snippet: String,
    pub score: f64,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CalendarDaySummary {
    pub date: String,
    pub daily_note_id: Option<String>,
    pub has_daily_content: bool,
    pub created_count: i64,
    pub reference_count: i64,
    pub open_task_count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CalendarDayDetail {
    pub date: String,
    pub daily_note: Option<ObjectDetail>,
    pub created_today: Vec<ObjectSummary>,
    pub date_references: Vec<ObjectSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AggregatedTask {
    pub id: String,
    pub source: String, // block | task_object
    pub object_id: String,
    pub object_title: String,
    pub object_type_name: String,
    pub object_type_icon: String,
    pub object_type_color: String,
    pub daily_date: Option<String>,
    pub block_id: Option<String>,
    pub text: String,
    pub completed: bool,
    pub due_date: Option<String>,
    pub priority: String, // low | medium | high
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedQuery {
    pub id: String,
    pub space_id: String,
    pub name: String,
    pub description: String,
    pub icon: String,
    pub view_mode: String, // list | gallery | wall | table | kanban
    pub filter_json: Value,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectRevision {
    pub id: String,
    pub object_id: String,
    pub revision: i64,
    pub title: String,
    pub subtitle: String,
    pub summary: String,
    pub block_count: usize,
    #[serde(default)]
    pub is_conflict_backup: bool,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectTemplateSummary {
    pub id: String,
    pub space_id: String,
    pub type_id: String,
    pub name: String,
    pub description: String,
    pub icon: String,
    pub default_title: String,
    pub subtitle: String,
    pub cover_color: Option<String>,
    pub has_cover_media: bool,
    pub wide_mode: bool,
    pub tag_ids: Vec<String>,
    pub collection_ids: Vec<String>,
    pub block_count: usize,
    pub sort_order: i64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectTemplate {
    pub id: String,
    pub space_id: String,
    pub type_id: String,
    pub name: String,
    pub description: String,
    pub icon: String,
    pub default_title: String,
    pub subtitle: String,
    #[serde(default)]
    pub cover_color: Option<String>,
    #[serde(default)]
    pub cover_media_id: Option<String>,
    #[serde(default)]
    pub wide_mode: bool,
    pub properties: Value,
    #[serde(default)]
    pub tag_ids: Vec<String>,
    #[serde(default)]
    pub collection_ids: Vec<String>,
    pub blocks: Vec<BlockInput>,
    #[serde(default)]
    pub sort_order: i64,
    #[serde(default)]
    pub asset_refs: HashMap<String, FileAssetSummary>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpandTemplateBlocksResult {
    pub blocks: Vec<BlockInput>,
    #[serde(default)]
    pub asset_refs: HashMap<String, FileAssetSummary>,
    #[serde(default)]
    pub tag_ids: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewObjectDraftInput {
    pub space_id: String,
    #[serde(default)]
    pub type_id: Option<String>,
    #[serde(default)]
    pub template_id: Option<String>,
    #[serde(default)]
    pub daily_date: Option<String>,
    #[serde(default)]
    pub skip_default_template: bool,
    #[serde(default)]
    pub title_override: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectDraftPreview {
    pub detail: ObjectDetail,
    pub source_template_id: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportBundleReport {
    pub imported_objects: usize,
    pub imported_media: usize,
    pub skipped: usize,
    pub warnings: Vec<String>,
    #[serde(default)]
    pub created_types: usize,
    #[serde(default)]
    pub created_tags: usize,
    #[serde(default)]
    pub resolved_links: usize,
    #[serde(default)]
    pub target_space_id: Option<String>,
    #[serde(default)]
    pub imported_weblink_ids: Vec<String>,
    #[serde(default)]
    pub weblink_enrich_job_id: Option<String>,
    #[serde(default)]
    pub weblink_enrich_queued: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CapacitiesImportOptions {
    #[serde(default)]
    pub space_id: Option<String>,
    #[serde(default)]
    pub create_new_space: bool,
    #[serde(default)]
    pub new_space_name: Option<String>,
    #[serde(default)]
    pub source_kind: String, // "zip" | "folder"
    #[serde(default = "default_true")]
    pub skip_boilerplate_and_empty_logs: bool,
    #[serde(default = "default_true")]
    pub merge_weblink_preview_images: bool,
    #[serde(default)]
    pub fetch_weblink_metadata: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WeblinkEnrichStartResult {
    pub job_id: Option<String>,
    pub queued: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WeblinkEnrichProgressEvent {
    pub job_id: String,
    pub space_id: String,
    pub total: usize,
    pub completed: usize,
    pub enriched: usize,
    pub failed: usize,
    pub done: bool,
    pub cancelled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_object: Option<ObjectDetail>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphNode {
    pub id: String,
    pub label: String,
    pub kind: String, // object | tag | collection
    pub type_id: String,
    pub type_name: String,
    pub color: String,
    pub degree: usize,
    pub created_at: String,
    pub daily_date: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphEdge {
    pub source: String,
    pub target: String,
    pub kind: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphPayload {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpaceBootstrap {
    pub spaces: Vec<Space>,
    pub active_space: Space,
    pub object_types: Vec<ObjectType>,
    pub tags: Vec<Tag>,
    pub collections: Vec<Collection>,
    #[serde(default)]
    pub templates: Vec<ObjectTemplateSummary>,
    pub pinned_objects: Vec<ObjectSummary>,
    pub recent_objects: Vec<ObjectSummary>,
    pub saved_queries: Vec<SavedQuery>,
    pub trash_count: i64,
    #[serde(default)]
    pub app_settings: HashMap<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardActivityDay {
    pub date: String,
    pub created_count: i64,
    pub updated_count: i64,
    pub has_daily_note: bool,
    pub daily_has_content: bool,
    pub total_score: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TypeWeeklyCount {
    pub type_id: String,
    pub created_this_week: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TypeLastActivity {
    pub type_id: String,
    pub last_created_at: Option<String>,
    pub last_updated_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnThisDayItem {
    pub label_kind: String, // "years_ago" | "one_month_ago"
    pub years_ago: i64,
    pub object: ObjectSummary,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpaceDashboard {
    pub space_id: String,
    pub today: String,
    pub total_objects: i64,
    pub total_words: i64,
    pub total_links: i64,
    pub open_task_count: i64,
    pub due_today_task_count: i64,
    pub created_this_week: i64,
    pub created_last_week: i64,
    pub created_this_month: i64,
    pub active_days_last_year: i64,
    pub current_streak: i64,
    pub longest_streak: i64,
    pub active_today: bool,
    pub today_daily_note_id: Option<String>,
    pub today_daily_has_content: bool,
    pub available_years: Vec<i32>,
    pub activity_days: Vec<DashboardActivityDay>,
    pub type_weekly_counts: Vec<TypeWeeklyCount>,
    pub type_last_activities: Vec<TypeLastActivity>,
    pub recent_created: Vec<ObjectSummary>,
    pub recent_updated: Vec<ObjectSummary>,
    pub pinned_objects: Vec<ObjectSummary>,
    pub on_this_day: Vec<OnThisDayItem>,
    pub rediscover: Option<ObjectSummary>,
    pub open_tasks: Vec<AggregatedTask>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceBootPayload {
    pub security: SecurityStatus,
    pub bootstrap: Option<SpaceBootstrap>,
    pub initial_object: Option<ObjectDetail>,
    #[serde(default)]
    pub pending_initial_sync: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityStatus {
    pub passphrase_enabled: bool,
    pub is_locked: bool,
    pub auto_lock_minutes: u32,
    pub failed_attempts: u32,
    pub confidential_object_count: i64,
    pub wal_mode: String,
    pub synchronous_mode: String,
    pub secure_delete: bool,
    pub protection_mode: String, // dpapi | passphrase | two_factor
    pub db_encryption_cipher: String,
    pub has_recovery_key: bool,
    pub recovery_mode: bool,
    pub recovery_error: Option<String>,
    #[serde(default)]
    pub confidential_locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupSnapshotInfo {
    pub filename: String,
    pub created_at: String,
    pub size_bytes: u64,
    pub sha256: String,
    pub verified: bool,
    pub kind: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultHealthReport {
    pub integrity_ok: bool,
    pub integrity_details: String,
    pub foreign_keys_ok: bool,
    pub db_size_bytes: u64,
    pub wal_size_bytes: u64,
    pub media_size_bytes: u64,
    #[serde(default)]
    pub active_blob_bytes: u64,
    #[serde(default)]
    pub snapshot_only_blob_bytes: u64,
    #[serde(default)]
    pub thumb_cache_bytes: u64,
    #[serde(default)]
    pub total_file_assets: i64,
    pub total_spaces: i64,
    pub total_objects: i64,
    pub total_blocks: i64,
    pub total_links: i64,
    pub vault_directory: String,
    pub last_backup_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaAssetPayload {
    pub id: String,
    pub filename: String,
    pub mime_type: String,
    pub size_bytes: i64,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextPreviewPayload {
    pub asset_id: String,
    pub display_name: String,
    pub original_ext: String,
    pub size_bytes: i64,
    pub total_lines: usize,
    pub text: String,
    pub previewable: bool,
    pub fallback_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IngestedFileResult {
    pub asset: FileAssetSummary,
    pub created_object: Option<ObjectDetail>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileDropTicketPayload {
    pub ticket_id: String,
    pub file_names: Vec<String>,
    pub logical_x: f64,
    pub logical_y: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportFileOutcome {
    pub status: String, // "saved" | "cancelled" | "needs_confirm"
    pub saved_path: Option<String>,
    pub confirm_reason: Option<String>,
    pub suggested_path: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetOwnerScope {
    pub space_id: String,
    pub owner_kind: String, // "object" | "revision" | "template" | "picker"
    pub owner_id: Option<String>,
    pub asset_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WeblinkMetadata {
    pub url: String,
    pub canonical_url: String,
    pub title: String,
    pub description: String,
    pub site_name: String,
    pub author: Option<String>,
    pub image_url: Option<String>,
    pub favicon_url: Option<String>,
    pub thumbnail_mime: Option<String>,
    pub thumbnail_base64: Option<String>,
    pub thumbnail_filename: Option<String>,
    pub favicon_data_url: Option<String>,
    pub fetched: bool,
    pub error_hint: Option<String>,
}

// ---------- Request DTOs ----------

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateSpaceInput {
    pub name: String,
    pub icon: String,
    pub color: String,
    pub description: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateSpaceInput {
    pub id: String,
    pub name: String,
    pub icon: String,
    pub color: String,
    pub description: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpaceDeletionSummary {
    pub space_id: String,
    pub space_name: String,
    pub total_spaces: i64,
    pub can_delete: bool,
    pub object_count: i64,
    pub trash_count: i64,
    pub custom_type_count: i64,
    pub tag_count: i64,
    pub collection_count: i64,
    pub template_count: i64,
    pub file_asset_count: i64,
    pub blob_disk_bytes: i64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteSpaceInput {
    pub space_id: String,
    pub confirm_name: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteSpaceResult {
    pub deleted_space_id: String,
    pub next_space_id: String,
    pub removed_objects: i64,
    pub removed_file_assets: i64,
    pub reclaimed_blobs: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpsertObjectTypeInput {
    pub id: Option<String>,
    pub space_id: String,
    pub name: String,
    pub plural_name: String,
    pub description: String,
    pub icon: String,
    pub color: String,
    pub layout: String,
    pub properties_schema: Vec<PropertyDefinition>,
    #[serde(default)]
    pub ui_config: Option<Value>,
    #[serde(default, deserialize_with = "deserialize_some")]
    pub default_template_id: Option<Option<String>>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateObjectInput {
    pub space_id: String,
    pub type_id: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub icon: Option<String>,
    pub cover_color: Option<String>,
    #[serde(default)]
    pub cover_media_id: Option<String>,
    pub daily_date: Option<String>,
    pub properties: Option<Value>,
    pub tag_ids: Option<Vec<String>>,
    pub collection_ids: Option<Vec<String>>,
    pub initial_blocks: Option<Vec<BlockInput>>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateObjectMetaInput {
    pub id: String,
    #[serde(default)]
    pub expected_revision: Option<i64>,
    #[serde(default)]
    pub type_id: Option<String>,
    pub title: Option<String>,
    pub subtitle: Option<String>,
    #[serde(default, deserialize_with = "deserialize_some")]
    pub icon: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_some")]
    pub cover_color: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_some")]
    pub cover_media_id: Option<Option<String>>,
    pub wide_mode: Option<bool>,
    pub properties: Option<Value>,
    pub pinned: Option<bool>,
    pub tag_ids: Option<Vec<String>>,
    pub collection_ids: Option<Vec<String>>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListObjectsFilter {
    pub space_id: String,
    pub type_id: Option<String>,
    pub tag_id: Option<String>,
    pub collection_id: Option<String>,
    pub search: Option<String>,
    pub pinned_only: Option<bool>,
    pub confidential_only: Option<bool>,
    pub include_deleted: Option<bool>,
    pub sort_by: Option<String>, // updated_at | created_at | title | word_count
    pub sort_dir: Option<String>, // asc | desc
    pub limit: Option<i64>,
    #[serde(default)]
    pub offset: Option<i64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateTagInput {
    pub space_id: String,
    pub name: String,
    pub color: String,
    pub description: String,
    #[serde(default)]
    pub pinned: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateTagInput {
    pub id: String,
    pub name: Option<String>,
    pub color: Option<String>,
    pub description: Option<String>,
    pub pinned: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeTagsInput {
    pub source_tag_id: String,
    pub target_tag_id: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateCollectionInput {
    pub space_id: String,
    pub type_id: Option<String>,
    pub name: String,
    pub description: String,
    pub icon: String,
    pub color: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpsertQueryInput {
    pub id: Option<String>,
    pub space_id: String,
    pub name: String,
    pub description: String,
    pub icon: String,
    pub view_mode: String,
    pub filter_json: Value,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpsertTemplateInput {
    pub id: Option<String>,
    pub space_id: String,
    pub type_id: String,
    pub name: String,
    pub description: String,
    pub icon: String,
    pub default_title: String,
    pub subtitle: String,
    #[serde(default, deserialize_with = "deserialize_some")]
    pub cover_color: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_some")]
    pub cover_media_id: Option<Option<String>>,
    #[serde(default)]
    pub wide_mode: Option<bool>,
    pub properties: Value,
    #[serde(default)]
    pub tag_ids: Option<Vec<String>>,
    #[serde(default)]
    pub collection_ids: Option<Vec<String>>,
    pub blocks: Vec<BlockInput>,
    #[serde(default)]
    pub sort_order: Option<i64>,
    #[serde(default)]
    pub set_as_default: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateTemplateMetaInput {
    pub id: String,
    #[serde(default)]
    pub type_id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub default_title: Option<String>,
    #[serde(default)]
    pub subtitle: Option<String>,
    #[serde(default, deserialize_with = "deserialize_some")]
    pub cover_color: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_some")]
    pub cover_media_id: Option<Option<String>>,
    #[serde(default)]
    pub wide_mode: Option<bool>,
    #[serde(default)]
    pub properties: Option<Value>,
    #[serde(default)]
    pub tag_ids: Option<Vec<String>>,
    #[serde(default)]
    pub collection_ids: Option<Vec<String>>,
    #[serde(default)]
    pub sort_order: Option<i64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveObjectAsTemplateInput {
    pub object_id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub default_title: Option<String>,
    #[serde(default = "default_true")]
    pub include_tags: bool,
    #[serde(default = "default_true")]
    pub include_collections: bool,
    #[serde(default = "default_true")]
    pub include_cover: bool,
    #[serde(default = "default_true")]
    pub include_properties: bool,
    #[serde(default)]
    pub set_as_default: bool,
    #[serde(default)]
    pub allow_declassify_confidential: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyTemplateInput {
    pub object_id: String,
    pub template_id: String,
    #[serde(default)]
    pub mode: Option<String>, // "auto" | "replace" | "append"
}
