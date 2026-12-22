import { invoke } from "@tauri-apps/api/core";
import { loadLanguage, translate, type Language } from "../i18n";
import type {
  AggregatedTask,
  AssetOwnerScope,
  BackupSnapshotInfo,
  BlockInput,
  BrowserExtensionStatus,
  CalendarDayDetail,
  CalendarDaySummary,
  CapacitiesImportOptions,
  CloudflareMonitorConfig,
  CloudflareUsageReport,
  Collection,
  DeleteSpaceResult,
  ExpandTemplateBlocksResult,
  ExportFileOutcome,
  FileAssetSummary,
  GraphPayload,
  ImportBundleReport,
  IngestedFileResult,
  MediaAssetPayload,
  ObjectDetail,
  ObjectDraftPreview,
  ObjectRevision,
  ObjectSummary,
  ObjectTemplate,
  ObjectType,
  PageLayout,
  PairingInviteBundle,
  PairingJoinPrepared,
  PairingJoinRequest,
  PendingJoinCandidate,
  PropertyDefinition,
  SaveCloudflareMonitorConfigInput,
  SavedQuery,
  SearchHit,
  SecurityStatus,
  Space,
  SpaceBootstrap,
  SpaceDashboard,
  SpaceDeletionSummary,
  SyncCycleReport,
  SyncStatusSummary,
  Tag,
  TextPreviewPayload,
  VaultHealthReport,
  WeblinkEnrichStartResult,
  WeblinkMetadata,
  WorkerPingStatus,
  WorkspaceBootPayload,
} from "../types/models";

export interface ApiErrorShape {
  code?: string;
  message: string;
  missingAttachment?: string;
}

export function extractErrorCode(err: unknown): string | undefined {
  if (err && typeof err === "object" && "code" in err) {
    return String((err as ApiErrorShape).code);
  }
  return undefined;
}

export function extractErrorMessage(err: unknown, lang?: Language): string {
  if (typeof err === "string") return err;
  if (err && typeof err === "object" && "message" in err) {
    const error = err as ApiErrorShape;
    if (error.code === "MISSING_SYNC_ATTACHMENT" && error.missingAttachment) {
      return translate(lang ?? loadLanguage(), "settings.sync.missingAttachment", {
        file: error.missingAttachment,
      });
    }
    return String(error.message);
  }
  return translate(lang ?? loadLanguage(), "common.unexpectedError");
}

export const api = {
  // Startup Presentation, Theme & Single-Roundtrip Boot
  presentWindow: () => invoke<void>("present_window"),
  setWindowTheme: (theme: string) => invoke<void>("set_window_theme", { theme }),
  bootWorkspace: (spaceId?: string | null) =>
    invoke<WorkspaceBootPayload>("boot_workspace", { spaceId: spaceId ?? null }),

  // Security & Session
  getSecurityStatus: () => invoke<SecurityStatus>("get_security_status"),
  enablePassphrase: (
    passphrase: string,
    autoLockMinutes: number,
    protectionMode: "passphrase" | "two_factor" = "passphrase",
  ) =>
    invoke<SecurityStatus>("enable_passphrase", {
      passphrase,
      autoLockMinutes,
      protectionMode,
    }),
  unlockVault: (passphrase: string) => invoke<SecurityStatus>("unlock_vault", { passphrase }),
  lockVault: () => invoke<SecurityStatus>("lock_vault"),
  disablePassphrase: (currentPassphrase: string, confirmDeclassify = false) =>
    invoke<SecurityStatus>("disable_passphrase", { currentPassphrase, confirmDeclassify }),
  updateAutoLockMinutes: (minutes: number) =>
    invoke<SecurityStatus>("update_auto_lock_minutes", { minutes }),
  changePassphrase: (
    currentPassphrase: string,
    newPassphrase: string,
    autoLockMinutes: number,
    protectionMode: "passphrase" | "two_factor" = "two_factor",
  ) =>
    invoke<SecurityStatus>("change_passphrase", {
      currentPassphrase,
      newPassphrase,
      autoLockMinutes,
      protectionMode,
    }),
  generateRecoveryKey: () => invoke<string>("generate_recovery_key"),
  recoverVaultWithKey: (
    recoveryKey: string,
    newPassphrase?: string | null,
    protectionMode?: "passphrase" | "two_factor" | null,
  ) =>
    invoke<SecurityStatus>("recover_vault_with_key", {
      recoveryKey,
      newPassphrase: newPassphrase ?? null,
      protectionMode: protectionMode ?? null,
    }),

  // Encrypted DB-Backed App Settings & Per-Type UI Config
  setAppSetting: (key: string, value: unknown) =>
    invoke<void>("set_app_setting", { key, value }),
  updateObjectTypeUiConfig: (typeId: string, uiConfig: Record<string, unknown>) =>
    invoke<void>("update_object_type_ui_config", { typeId, uiConfig }),
  updateObjectTypeLayout: (typeId: string, layout: PageLayout) =>
    invoke<void>("update_object_type_layout", { typeId, layout }),

  // Bootstrap & Spaces
  getBootstrap: (spaceId?: string | null) =>
    invoke<SpaceBootstrap>("get_bootstrap", { spaceId: spaceId ?? null }),
  getSpaceDashboard: (spaceId: string, todayOverride?: string | null) =>
    invoke<SpaceDashboard>("get_space_dashboard", {
      spaceId,
      todayOverride: todayOverride ?? null,
    }),
  createSpace: (input: { name: string; icon: string; color: string; description: string }) =>
    invoke<Space>("create_space", { input }),
  updateSpace: (input: { id: string; name: string; icon: string; color: string; description: string }) =>
    invoke<Space>("update_space", { input }),
  getSpaceDeletionSummary: (spaceId: string) =>
    invoke<SpaceDeletionSummary>("get_space_deletion_summary", { spaceId }),
  deleteSpace: (input: { spaceId: string; confirmName: string }) =>
    invoke<DeleteSpaceResult>("delete_space", { input }),

  // Object Types
  upsertObjectType: (input: {
    id?: string | null;
    spaceId: string;
    name: string;
    pluralName: string;
    description: string;
    icon: string;
    color: string;
    layout: PageLayout;
    propertiesSchema: PropertyDefinition[];
    uiConfig?: Record<string, unknown> | null;
    defaultTemplateId?: string | null;
  }) => invoke<ObjectType>("upsert_object_type", { input }),
  deleteObjectType: (spaceId: string, typeId: string) =>
    invoke<void>("delete_object_type", { spaceId, typeId }),
  reorderObjectTypes: (spaceId: string, orderedTypeIds: string[]) =>
    invoke<ObjectType[]>("reorder_object_types", { spaceId, orderedTypeIds }),

  // Objects & Blocks
  listObjects: (filter: {
    spaceId: string;
    typeId?: string | null;
    tagId?: string | null;
    collectionId?: string | null;
    search?: string | null;
    pinnedOnly?: boolean;
    confidentialOnly?: boolean;
    includeDeleted?: boolean;
    sortBy?: string;
    sortDir?: string;
    limit?: number;
    offset?: number;
  }) => invoke<ObjectSummary[]>("list_objects", { filter }),

  getObjectDetail: (objectId: string) =>
    invoke<ObjectDetail>("get_object_detail", { objectId }),

  createObject: (
    input: {
      spaceId: string;
      typeId: string;
      title: string;
      subtitle?: string;
      icon?: string;
      coverColor?: string;
      coverMediaId?: string;
      dailyDate?: string;
      properties?: Record<string, unknown>;
      tagIds?: string[];
      collectionIds?: string[];
      initialBlocks?: BlockInput[];
    },
    options?: { skipDefaultTemplate?: boolean; wideMode?: boolean; pinned?: boolean },
  ) =>
    invoke<ObjectDetail>("create_object", {
      input,
      skipDefaultTemplate: options?.skipDefaultTemplate ?? null,
      wideMode: options?.wideMode ?? null,
      pinned: options?.pinned ?? null,
    }),

  previewObjectDraft: (input: {
    spaceId: string;
    typeId?: string | null;
    templateId?: string | null;
    dailyDate?: string | null;
    skipDefaultTemplate?: boolean;
    titleOverride?: string | null;
  }) => invoke<ObjectDraftPreview>("preview_object_draft", { input }),

  updateObjectMeta: (input: {
    id: string;
    expectedRevision?: number;
    typeId?: string;
    title?: string;
    subtitle?: string;
    icon?: string | null;
    coverColor?: string | null;
    coverMediaId?: string | null;
    wideMode?: boolean;
    properties?: Record<string, unknown>;
    pinned?: boolean;
    tagIds?: string[];
    collectionIds?: string[];
  }) => invoke<ObjectDetail>("update_object_meta", { input }),

  duplicateObject: (objectId: string) =>
    invoke<ObjectDetail>("duplicate_object", { objectId }),

  saveObjectBlocks: (objectId: string, blocks: BlockInput[], expectedRevision?: number) =>
    invoke<ObjectDetail>("save_object_blocks", {
      objectId,
      blocks,
      expectedRevision: expectedRevision ?? null,
    }),

  setObjectConfidential: (objectId: string, confidential: boolean) =>
    invoke<ObjectDetail>("set_object_confidential", { objectId, confidential }),

  softDeleteObject: (objectId: string) => invoke<void>("soft_delete_object", { objectId }),
  restoreObject: (objectId: string) => invoke<void>("restore_object", { objectId }),
  purgeObject: (objectId: string) => invoke<void>("purge_object", { objectId }),

  // Object Revisions & Templates
  listObjectRevisions: (objectId: string) =>
    invoke<ObjectRevision[]>("list_object_revisions", { objectId }),
  restoreObjectRevision: (objectId: string, revisionId: string) =>
    invoke<ObjectDetail>("restore_object_revision", { objectId, revisionId }),
  dismissConflictRevisions: (objectId: string) =>
    invoke<void>("dismiss_conflict_revisions", { objectId }),
  listTemplates: (spaceId: string, typeId?: string | null) =>
    invoke<ObjectTemplate[]>("list_templates", { spaceId, typeId: typeId ?? null }),
  getTemplate: (templateId: string) =>
    invoke<ObjectTemplate>("get_template", { templateId }),
  upsertTemplate: (input: {
    id?: string | null;
    spaceId: string;
    typeId: string;
    name: string;
    description: string;
    icon: string;
    defaultTitle: string;
    subtitle: string;
    coverColor?: string | null;
    coverMediaId?: string | null;
    wideMode?: boolean;
    properties: Record<string, unknown>;
    tagIds?: string[];
    collectionIds?: string[];
    blocks: BlockInput[];
    sortOrder?: number;
    setAsDefault?: boolean;
  }) => invoke<ObjectTemplate>("upsert_template", { input }),
  updateTemplateMeta: (input: {
    id: string;
    typeId?: string;
    name?: string;
    description?: string;
    icon?: string;
    defaultTitle?: string;
    subtitle?: string;
    coverColor?: string | null;
    coverMediaId?: string | null;
    wideMode?: boolean;
    properties?: Record<string, unknown>;
    tagIds?: string[];
    collectionIds?: string[];
    sortOrder?: number;
  }) => invoke<ObjectTemplate>("update_template_meta", { input }),
  saveTemplateBlocks: (templateId: string, blocks: BlockInput[]) =>
    invoke<ObjectTemplate>("save_template_blocks", { templateId, blocks }),
  duplicateTemplate: (templateId: string) =>
    invoke<ObjectTemplate>("duplicate_template", { templateId }),
  setDefaultTemplate: (spaceId: string, typeId: string, templateId: string | null) =>
    invoke<ObjectType>("set_default_template", { spaceId, typeId, templateId }),
  deleteTemplate: (templateId: string) =>
    invoke<void>("delete_template", { templateId }),
  saveObjectAsTemplate: (input: {
    objectId: string;
    name: string;
    description: string;
    defaultTitle?: string | null;
    includeProperties: boolean;
    includeTags: boolean;
    includeCollections: boolean;
    includeCover: boolean;
    setAsDefault: boolean;
    allowDeclassifyConfidential: boolean;
  }) => invoke<ObjectTemplate>("save_object_as_template", { input }),
  createObjectFromTemplate: (
    templateId: string,
    titleOverride?: string | null,
    dailyDate?: string | null,
  ) =>
    invoke<ObjectDetail>("create_object_from_template", {
      templateId,
      titleOverride: titleOverride ?? null,
      dailyDate: dailyDate ?? null,
    }),
  applyTemplateToObject: (input: {
    objectId: string;
    templateId: string;
    mode?: "auto" | "replace" | "append" | null;
  }) => invoke<ObjectDetail>("apply_template_to_object", { input }),
  expandTemplateForEditor: (templateId: string, objectId?: string | null) =>
    invoke<ExpandTemplateBlocksResult>("expand_template_for_editor", {
      objectId: objectId ?? null,
      templateId,
    }),

  // Search
  searchObjects: (spaceId: string, query: string, limit = 25) =>
    invoke<SearchHit[]>("search_objects", { spaceId, query, limit }),

  // Calendar & Daily Notes
  getOrCreateDailyNote: (spaceId: string, date: string) =>
    invoke<ObjectDetail>("get_or_create_daily_note", { spaceId, date }),
  getCalendarRange: (spaceId: string, startDate: string, endDate: string) =>
    invoke<CalendarDaySummary[]>("get_calendar_range", { spaceId, startDate, endDate }),
  getCalendarDay: (spaceId: string, date: string) =>
    invoke<CalendarDayDetail>("get_calendar_day", { spaceId, date }),

  // Tasks
  listTasks: (spaceId: string) => invoke<AggregatedTask[]>("list_tasks", { spaceId }),
  toggleTask: (
    source: string,
    objectId: string,
    blockId: string | null,
    completed: boolean,
  ) => invoke<void>("toggle_task", { source, objectId, blockId, completed }),

  // Tags, Collections, Queries
  createTag: (input: {
    spaceId: string;
    name: string;
    color: string;
    description: string;
    pinned?: boolean;
  }) => invoke<Tag>("create_tag", { input }),
  updateTag: (input: {
    id: string;
    name?: string;
    color?: string;
    description?: string;
    pinned?: boolean;
  }) => invoke<Tag>("update_tag", { input }),
  mergeTags: (input: { sourceTagId: string; targetTagId: string }) =>
    invoke<Tag>("merge_tags", { input }),
  deleteTag: (tagId: string) => invoke<void>("delete_tag", { tagId }),

  createCollection: (input: {
    spaceId: string;
    typeId?: string | null;
    name: string;
    description: string;
    icon: string;
    color: string;
  }) => invoke<Collection>("create_collection", { input }),
  deleteCollection: (collectionId: string) => invoke<void>("delete_collection", { collectionId }),

  upsertSavedQuery: (input: {
    id?: string | null;
    spaceId: string;
    name: string;
    description: string;
    icon: string;
    viewMode: string;
    filterJson: Record<string, unknown>;
  }) => invoke<SavedQuery>("upsert_saved_query", { input }),
  deleteSavedQuery: (queryId: string) => invoke<void>("delete_saved_query", { queryId }),

  // Graph
  getGraph: (
    spaceId: string,
    centerObjectId: string | null,
    includeTags: boolean,
    includeDaily: boolean,
    includeHighlights = true,
  ) =>
    invoke<GraphPayload>("get_graph", {
      spaceId,
      centerObjectId,
      includeTags,
      includeDaily,
      includeHighlights,
    }),

  findWeblinksByUrl: (spaceId: string, url: string) =>
    invoke<ObjectSummary[]>("find_weblinks_by_url", { spaceId, url }),

  // Browser Clipper Native Messaging Registration
  getBrowserExtensionStatus: () =>
    invoke<BrowserExtensionStatus>("get_browser_extension_status"),
  registerBrowserExtension: (extensionIds: string[], browsers: string[]) =>
    invoke<BrowserExtensionStatus>("register_browser_extension", { extensionIds, browsers }),
  unregisterBrowserExtension: () =>
    invoke<BrowserExtensionStatus>("unregister_browser_extension"),
  openBrowserExtensionFolder: () =>
    invoke<string>("open_browser_extension_folder"),

  // Storage Engine v2: Universal Encrypted File Assets, CDR Image Preview, Strict UTF-8 Preview & Export
  pickAndIngestFiles: (
    spaceId: string,
    ownerObjectId: string | null = null,
    createAsFileObjects = false,
  ) =>
    invoke<IngestedFileResult[]>("pick_and_ingest_files", {
      spaceId,
      ownerObjectId,
      createAsFileObjects,
    }),
  ingestDroppedFiles: (
    ticketId: string,
    spaceId: string,
    ownerObjectId: string | null = null,
    createAsFileObjects = false,
  ) =>
    invoke<IngestedFileResult[]>("ingest_dropped_files", {
      ticketId,
      spaceId,
      ownerObjectId,
      createAsFileObjects,
    }),
  storeClipboardImage: (
    spaceId: string,
    ownerObjectId: string | null,
    bytesBase64: string,
    filename?: string | null,
  ) =>
    invoke<FileAssetSummary>("store_clipboard_image", {
      spaceId,
      ownerObjectId,
      bytesBase64,
      filename: filename ?? null,
    }),
  getScopedImageBinary: (
    scope: AssetOwnerScope,
    sizeClass: "thumb384" | "view2048" = "thumb384",
  ) => invoke<ArrayBuffer>("get_scoped_image_binary", { scope, sizeClass }),
  getTextFilePreview: (scope: AssetOwnerScope) =>
    invoke<TextPreviewPayload>("get_text_file_preview", { scope }),
  exportFileAssetDialog: (
    scope: AssetOwnerScope,
    allowWarned = false,
    confirmToken?: string | null,
  ) =>
    invoke<ExportFileOutcome>("export_file_asset_dialog", {
      scope,
      allowWarned,
      confirmToken: confirmToken ?? null,
    }),
  renameFileAsset: (spaceId: string, assetId: string, newName: string) =>
    invoke<FileAssetSummary>("rename_file_asset", { spaceId, assetId, newName }),
  searchReusableFileAssets: (spaceId: string, query: string, limit = 50) =>
    invoke<FileAssetSummary[]>("search_reusable_file_assets", { spaceId, query, limit }),
  promoteAssetToFileObject: (scope: AssetOwnerScope) =>
    invoke<ObjectDetail>("promote_asset_to_file_object", { scope }),

  // Local Media (Zero-Base64 Binary IPC)
  pickAndStoreImage: (spaceId: string) =>
    invoke<MediaAssetPayload | null>("pick_and_store_image", { spaceId }),
  getImageAsset: (mediaId: string) => invoke<MediaAssetPayload>("get_image_asset", { mediaId }),
  getImageBinary: (mediaId: string) => invoke<ArrayBuffer>("get_image_binary", { mediaId }),
  storeImageBytes: (spaceId: string, filename: string, bytesBase64: string) =>
    invoke<MediaAssetPayload>("store_image_bytes", { spaceId, filename, bytesBase64 }),

  // Weblink Metadata & Safe External URL
  fetchUrlMetadata: (url: string) => invoke<WeblinkMetadata>("fetch_url_metadata", { url }),
  enrichSpaceWeblinks: (spaceId: string, objectIds?: string[] | null) =>
    invoke<WeblinkEnrichStartResult>("enrich_space_weblinks", {
      spaceId,
      objectIds: objectIds ?? null,
    }),
  cancelWeblinkEnrichment: (jobId: string) =>
    invoke<boolean>("cancel_weblink_enrichment", { jobId }),
  openExternalUrl: (url: string) => invoke<void>("open_external_url", { url }),

  // Data Safety & Backups
  getVaultHealth: () => invoke<VaultHealthReport>("get_vault_health"),
  createSnapshot: (tag?: string) => invoke<BackupSnapshotInfo>("create_snapshot", { tag: tag ?? "manual" }),
  listSnapshots: (verifyHashes = false) =>
    invoke<BackupSnapshotInfo[]>("list_snapshots", { verifyHashes }),
  restoreSnapshot: (filename: string) => invoke<void>("restore_snapshot", { filename }),
  purgeOldSnapshotsAndGc: () => invoke<VaultHealthReport>("purge_old_snapshots_and_gc"),
  exportEncryptedBackupDialog: (passphrase: string) =>
    invoke<string | null>("export_encrypted_backup_dialog", { passphrase }),
  importEncryptedBackupDialog: (passphrase: string) =>
    invoke<boolean>("import_encrypted_backup_dialog", { passphrase }),
  exportMarkdownDialog: (spaceId: string, includeAttachments = false) =>
    invoke<number | null>("export_markdown_dialog", { spaceId, includeAttachments }),
  importMarkdownOrJsonDialog: (spaceId: string, mode: "file" | "folder" = "file") =>
    invoke<ImportBundleReport | null>("import_markdown_or_json_dialog", { spaceId, mode }),
  importCapacitiesDialog: (options: CapacitiesImportOptions) =>
    invoke<ImportBundleReport | null>("import_capacities_dialog", { options }),

  // Cloudflare R2 Post-Quantum E2EE Sync
  pingSyncWorker: (workerEndpoint: string) =>
    invoke<WorkerPingStatus>("ping_sync_worker", { workerEndpoint }),
  getSyncStatus: () => invoke<SyncStatusSummary>("get_sync_status"),
  initSyncGenesis: (displayName: string, workerEndpoint: string, bootstrapToken?: string | null) =>
    invoke<string[]>("init_sync_genesis", {
      displayName,
      workerEndpoint,
      bootstrapToken: bootstrapToken ?? null,
    }),
  createSyncPairingInvite: () => invoke<PairingInviteBundle>("create_sync_pairing_invite"),
  pollSyncPairingJoin: () => invoke<PendingJoinCandidate | null>("poll_sync_pairing_join"),
  approveSyncPairingJoin: (request: PairingJoinRequest, pairingPskB64?: string | null) =>
    invoke<number>("approve_sync_pairing_join", {
      request,
      pairingPskB64: pairingPskB64 ?? null,
    }),
  prepareSyncPairingJoin: (invite: string | Record<string, unknown>, displayName: string) =>
    invoke<PairingJoinPrepared>("prepare_sync_pairing_join", { invite, displayName }),
  completeSyncPairingJoin: (pairingPskB64?: string | null, workerEndpoint?: string | null) =>
    invoke<SyncCycleReport>("complete_sync_pairing_join", {
      pairingPskB64: pairingPskB64 ?? null,
      workerEndpoint: workerEndpoint ?? null,
    }),
  revokeSyncMember: (targetDeviceId: string) =>
    invoke<number>("revoke_sync_member", { targetDeviceId }),
  recoverSyncFromShamir: (
    shareA: string,
    shareB: string,
    expectedVaultIdHex: string,
    displayName: string,
    workerEndpoint: string,
  ) =>
    invoke<SyncCycleReport>("recover_sync_from_shamir", {
      shareA,
      shareB,
      expectedVaultIdHex,
      displayName,
      workerEndpoint,
    }),
  runSyncNow: () => invoke<SyncCycleReport>("run_sync_now"),

  // Cloudflare R2 & Workers Free Tier Monitor
  getCloudflareMonitorConfig: () =>
    invoke<CloudflareMonitorConfig>("get_cloudflare_monitor_config"),
  saveCloudflareMonitorConfig: (input: SaveCloudflareMonitorConfigInput) =>
    invoke<CloudflareMonitorConfig>("save_cloudflare_monitor_config", { input }),
  getCachedCloudflareUsageReport: () =>
    invoke<CloudflareUsageReport>("get_cached_cloudflare_usage_report"),
  getCloudflareUsageReport: (force = false) =>
    invoke<CloudflareUsageReport>("get_cloudflare_usage_report", { force }),
};
