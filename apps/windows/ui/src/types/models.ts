export type PageLayout = "standard" | "index_card" | "profile" | "encyclopedia";
export type DataViewMode = "list" | "gallery" | "wall" | "table" | "kanban";
export type BlockType =
  | "paragraph"
  | "heading1"
  | "heading2"
  | "heading3"
  | "heading4"
  | "todo"
  | "bullet"
  | "numbered"
  | "toggle"
  | "quote"
  | "callout"
  | "code"
  | "table"
  | "divider"
  | "group"
  | "object_ref"
  | "image"
  | "attachment";

export interface Space {
  id: string;
  name: string;
  icon: string;
  color: string;
  description: string;
  createdAt: string;
  updatedAt: string;
}

export interface SpaceDeletionSummary {
  spaceId: string;
  spaceName: string;
  totalSpaces: number;
  canDelete: boolean;
  objectCount: number;
  trashCount: number;
  customTypeCount: number;
  tagCount: number;
  collectionCount: number;
  templateCount: number;
  fileAssetCount: number;
  blobDiskBytes: number;
}

export interface DeleteSpaceResult {
  deletedSpaceId: string;
  nextSpaceId: string;
  removedObjects: number;
  removedFileAssets: number;
  reclaimedBlobs: number;
}

export interface PropertyDefinition {
  key: string;
  label: string;
  propType: "text" | "number" | "date" | "select" | "multi_select" | "checkbox" | "url" | "rating";
  options: string[];
  showInCard: boolean;
}

export interface ObjectType {
  id: string;
  spaceId: string;
  slug: string;
  name: string;
  pluralName: string;
  description: string;
  icon: string;
  color: string;
  layout: PageLayout;
  isBuiltin: boolean;
  sortOrder: number;
  propertiesSchema: PropertyDefinition[];
  uiConfig: Record<string, unknown>;
  defaultTemplateId?: string | null;
  objectCount: number;
  createdAt?: string;
}

export interface Block {
  id: string;
  objectId: string;
  position: number;
  sortKey?: string;
  blockType: BlockType;
  content: string;
  props: Record<string, unknown>;
  createdAt: string;
  updatedAt: string;
}

export interface BlockInput {
  id?: string | null;
  sortKey?: string | null;
  blockType: BlockType;
  content: string;
  props: Record<string, unknown>;
}

export interface Tag {
  id: string;
  spaceId: string;
  name: string;
  color: string;
  description: string;
  pinned: boolean;
  objectCount: number;
  createdAt: string;
}

export interface Collection {
  id: string;
  spaceId: string;
  typeId: string | null;
  name: string;
  description: string;
  icon: string;
  color: string;
  objectCount: number;
  createdAt: string;
  updatedAt: string;
}

export interface ObjectSummary {
  id: string;
  spaceId: string;
  typeId: string;
  typeSlug: string;
  typeName: string;
  typeIcon: string;
  typeColor: string;
  title: string;
  subtitle: string;
  icon: string | null;
  coverColor: string | null;
  coverMediaId: string | null;
  wideMode: boolean;
  dailyDate: string | null;
  properties: Record<string, unknown>;
  excerpt: string;
  pinned: boolean;
  isConfidential: boolean;
  isDeleted: boolean;
  deletedAt: string | null;
  wordCount: number;
  backlinkCount: number;
  revision: number;
  createdDay: string;
  tagIds: string[];
  collectionIds: string[];
  createdAt: string;
  updatedAt: string;
}

export interface BacklinkItem {
  sourceObjectId: string;
  sourceTitle: string;
  sourceTypeSlug?: string;
  sourceTypeName: string;
  sourceTypeIcon: string;
  sourceTypeColor: string;
  sourceDailyDate: string | null;
  sourceBlockId: string | null;
  linkKind: string;
  contextSnippet: string;
  sourceHighlightColor?: string | null;
  updatedAt: string;
}

export interface BrowserRegistrationItem {
  browser: string;
  label: string;
  registered: boolean;
  registryValue: string | null;
}

export interface BrowserExtensionStatus {
  hostName: string;
  detectedExtensionId: string | null;
  manifestPath: string;
  manifestExists: boolean;
  executablePath: string;
  pipeName: string;
  allowedExtensionIds: string[];
  browsers: BrowserRegistrationItem[];
  extensionDirHint: string | null;
}

export interface FileAssetSummary {
  id: string;
  spaceId: string;
  protection: number;
  displayName: string;
  originalExt: string;
  mimeHint: string;
  sizeBytes: number;
  diskBytes: number;
  previewKind: "image" | "text" | "card" | string;
  previewReason: string | null;
  originZone: number;
  isExecutable: boolean;
  storeAvailable: boolean;
  createdAt: string;
  updatedAt: string;
}

export interface AssetOwnerScope {
  spaceId: string;
  ownerKind: "object" | "revision" | "template" | "picker";
  ownerId: string | null;
  assetId: string;
}

export interface TextPreviewPayload {
  assetId: string;
  displayName: string;
  originalExt: string;
  sizeBytes: number;
  totalLines: number;
  text: string;
  previewable: boolean;
  fallbackReason: string | null;
}

export interface IngestedFileResult {
  asset: FileAssetSummary;
  createdObject: ObjectDetail | null;
}

export interface FileDropTicketPayload {
  ticketId: string;
  fileNames: string[];
  logicalX: number;
  logicalY: number;
}

export interface ExportFileOutcome {
  status: "saved" | "cancelled" | "needs_confirm" | string;
  savedPath: string | null;
  confirmReason: string | null;
  suggestedPath: string | null;
}

export interface ObjectDetail {
  object: ObjectSummary;
  blocks: Block[];
  backlinks: BacklinkItem[];
  outgoingLinks: ObjectSummary[];
  assetRefs?: Record<string, FileAssetSummary>;
  hasConflictBackups?: boolean;
}

export interface SearchHit {
  objectId: string;
  title: string;
  subtitle: string;
  typeId: string;
  typeName: string;
  typeIcon: string;
  typeColor: string;
  dailyDate: string | null;
  snippet: string;
  score: number;
  updatedAt: string;
}

export interface CalendarDaySummary {
  date: string;
  dailyNoteId: string | null;
  hasDailyContent: boolean;
  createdCount: number;
  referenceCount: number;
  openTaskCount: number;
}

export interface CalendarDayDetail {
  date: string;
  dailyNote: ObjectDetail | null;
  createdToday: ObjectSummary[];
  dateReferences: ObjectSummary[];
}

export interface AggregatedTask {
  id: string;
  source: "block" | "task_object";
  objectId: string;
  objectTitle: string;
  objectTypeName: string;
  objectTypeIcon: string;
  objectTypeColor: string;
  dailyDate: string | null;
  blockId: string | null;
  text: string;
  completed: boolean;
  dueDate: string | null;
  priority: "low" | "medium" | "high" | string;
  updatedAt: string;
}

export interface SavedQueryFilterRule {
  id: string;
  field: string;
  op: "is" | "is_not" | "contains" | "is_empty" | "is_not_empty";
  value: string;
}

export interface SavedQuery {
  id: string;
  spaceId: string;
  name: string;
  description: string;
  icon: string;
  viewMode: DataViewMode;
  filterJson: {
    typeId?: string;
    tagId?: string;
    collectionId?: string;
    search?: string;
    pinnedOnly?: boolean;
    confidentialOnly?: boolean;
    sortBy?: string;
    sortDir?: "asc" | "desc";
    groupBy?: string;
    filters?: SavedQueryFilterRule[];
  };
  createdAt: string;
  updatedAt: string;
}

export interface ObjectRevision {
  id: string;
  objectId: string;
  revision: number;
  title: string;
  subtitle: string;
  summary: string;
  blockCount: number;
  isConflictBackup?: boolean;
  createdAt: string;
}

export interface ObjectTemplateSummary {
  id: string;
  spaceId: string;
  typeId: string;
  name: string;
  description: string;
  icon: string;
  defaultTitle: string;
  subtitle: string;
  coverColor: string | null;
  hasCoverMedia: boolean;
  wideMode: boolean;
  blockCount: number;
  tagIds: string[];
  collectionIds: string[];
  sortOrder: number;
  createdAt: string;
  updatedAt: string;
}

export interface ObjectTemplate {
  id: string;
  spaceId: string;
  typeId: string;
  name: string;
  description: string;
  icon: string;
  defaultTitle: string;
  subtitle: string;
  coverColor: string | null;
  coverMediaId: string | null;
  wideMode: boolean;
  properties: Record<string, unknown>;
  tagIds: string[];
  collectionIds: string[];
  blocks: BlockInput[];
  sortOrder: number;
  assetRefs?: Record<string, FileAssetSummary>;
  createdAt: string;
  updatedAt: string;
}

export interface ExpandTemplateBlocksResult {
  blocks: BlockInput[];
  assetRefs: Record<string, FileAssetSummary>;
  tagIds: string[];
}

export interface ObjectDraftPreview {
  detail: ObjectDetail;
  sourceTemplateId: string | null;
}

export interface ImportBundleReport {
  importedObjects: number;
  importedMedia: number;
  skipped: number;
  warnings: string[];
  createdTypes?: number;
  createdTags?: number;
  resolvedLinks?: number;
  targetSpaceId?: string | null;
  importedWeblinkIds?: string[];
  weblinkEnrichJobId?: string | null;
  weblinkEnrichQueued?: number;
}

export interface CapacitiesImportOptions {
  spaceId?: string | null;
  createNewSpace?: boolean;
  newSpaceName?: string | null;
  sourceKind?: "zip" | "folder";
  skipBoilerplateAndEmptyLogs?: boolean;
  mergeWeblinkPreviewImages?: boolean;
  fetchWeblinkMetadata?: boolean;
}

export interface WeblinkEnrichStartResult {
  jobId: string | null;
  queued: number;
}

export interface WeblinkEnrichProgressEvent {
  jobId: string;
  spaceId: string;
  total: number;
  completed: number;
  enriched: number;
  failed: number;
  done: boolean;
  cancelled: boolean;
  updatedObject?: ObjectDetail | null;
}

export interface GraphNode {
  id: string;
  label: string;
  kind: "object" | "tag" | "collection";
  typeId: string;
  typeName: string;
  color: string;
  degree: number;
  createdAt: string;
  dailyDate: string | null;
}

export interface GraphEdge {
  source: string;
  target: string;
  kind: string;
}

export interface GraphPayload {
  nodes: GraphNode[];
  edges: GraphEdge[];
}

export interface SpaceBootstrap {
  spaces: Space[];
  activeSpace: Space;
  objectTypes: ObjectType[];
  templates: ObjectTemplateSummary[];
  tags: Tag[];
  collections: Collection[];
  pinnedObjects: ObjectSummary[];
  recentObjects: ObjectSummary[];
  savedQueries: SavedQuery[];
  appSettings: Record<string, unknown>;
  trashCount: number;
}

export interface DashboardActivityDay {
  date: string;
  createdCount: number;
  updatedCount: number;
  hasDailyNote: boolean;
  dailyHasContent: boolean;
  totalScore: number;
}

export interface TypeWeeklyCount {
  typeId: string;
  createdThisWeek: number;
}

export interface TypeLastActivity {
  typeId: string;
  lastCreatedAt: string | null;
  lastUpdatedAt: string | null;
}

export interface OnThisDayItem {
  labelKind: "years_ago" | "one_month_ago";
  yearsAgo: number;
  object: ObjectSummary;
}

export interface SpaceDashboard {
  spaceId: string;
  today: string;
  totalObjects: number;
  totalWords: number;
  totalLinks: number;
  openTaskCount: number;
  dueTodayTaskCount: number;
  createdThisWeek: number;
  createdLastWeek: number;
  createdThisMonth: number;
  activeDaysLastYear: number;
  currentStreak: number;
  longestStreak: number;
  activeToday: boolean;
  todayDailyNoteId: string | null;
  todayDailyHasContent: boolean;
  availableYears: number[];
  activityDays: DashboardActivityDay[];
  typeWeeklyCounts: TypeWeeklyCount[];
  typeLastActivities?: TypeLastActivity[];
  recentCreated: ObjectSummary[];
  recentUpdated: ObjectSummary[];
  pinnedObjects: ObjectSummary[];
  onThisDay: OnThisDayItem[];
  rediscover: ObjectSummary | null;
  openTasks: AggregatedTask[];
}

export interface WorkspaceBootPayload {
  security: SecurityStatus;
  bootstrap: SpaceBootstrap | null;
  initialObject: ObjectDetail | null;
  pendingInitialSync: boolean;
}

export type ProtectionMode = "dpapi" | "passphrase" | "two_factor";

export interface SecurityStatus {
  passphraseEnabled: boolean;
  isLocked: boolean;
  autoLockMinutes: number;
  failedAttempts: number;
  confidentialObjectCount: number;
  walMode: string;
  synchronousMode: string;
  secureDelete: boolean;
  protectionMode: ProtectionMode;
  dbEncryptionCipher: string;
  hasRecoveryKey: boolean;
  recoveryMode: boolean;
  recoveryError: string | null;
}

export interface BackupSnapshotInfo {
  filename: string;
  createdAt: string;
  sizeBytes: number;
  sha256: string;
  verified: boolean;
  kind: string;
}

export interface VaultHealthReport {
  integrityOk: boolean;
  integrityDetails: string;
  foreignKeysOk: boolean;
  dbSizeBytes: number;
  walSizeBytes: number;
  mediaSizeBytes: number;
  activeBlobBytes?: number;
  snapshotOnlyBlobBytes?: number;
  thumbCacheBytes?: number;
  totalFileAssets?: number;
  totalSpaces: number;
  totalObjects: number;
  totalBlocks: number;
  totalLinks: number;
  vaultDirectory: string;
  lastBackupAt: string | null;
}

export interface MediaAssetPayload {
  id: string;
  filename: string;
  mimeType: string;
  sizeBytes: number;
  sha256: string;
}

export interface CachedMediaAsset extends MediaAssetPayload {
  objectUrl: string;
  width?: number;
  height?: number;
  isAnimatedSource?: boolean;
}

export interface WeblinkMetadata {
  url: string;
  canonicalUrl: string;
  title: string;
  description: string;
  siteName: string;
  author: string | null;
  imageUrl: string | null;
  faviconUrl: string | null;
  thumbnailMime: string | null;
  thumbnailBase64: string | null;
  thumbnailFilename: string | null;
  faviconDataUrl: string | null;
  fetched: boolean;
  errorHint: string | null;
}

// ---------- UI Navigation & Tabs ----------

export type AppRoute =
  | { kind: "home" }
  | {
      kind: "calendar";
      date?: string;
      view?: "day" | "three_days" | "week" | "month";
      subTab?: "daily_note" | "date_references" | "created_today";
    }
  | { kind: "object"; objectId: string; sessionKey?: string }
  | {
      kind: "draft_object";
      draftId: string;
      typeId: string;
      templateId?: string;
      skipDefaultTemplate?: boolean;
      titleOverride?: string;
    }
  | { kind: "object_type"; typeId: string }
  | { kind: "template"; templateId: string }
  | { kind: "tags" }
  | { kind: "tag"; tagId: string }
  | { kind: "collection"; collectionId: string }
  | { kind: "tasks" }
  | { kind: "graph"; centerObjectId?: string }
  | { kind: "queries"; queryId?: string }
  | { kind: "trash" };

export interface WorkspaceTab {
  id: string;
  title: string;
  icon: string;
  color?: string;
  history: AppRoute[];
  historyIndex: number;
}

export type SidePanelItem =
  | { id: string; kind: "object"; objectId: string }
  | { id: string; kind: "inspector" }
  | { id: string; kind: "local_graph"; objectId: string };

// ---------- Cloudflare R2 Post-Quantum E2EE Sync ----------

export interface SyncMember {
  deviceId: string;
  displayName: string;
  platform: string;
  writerOrd: number;
  signPubkeyB64: string;
  adminPubkeyB64: string;
  kemPubkeyB64: string;
  status: "active" | "revoked" | string;
  addedAtSeq: number;
  revokedAtSeq: number | null;
}

export interface SyncStatusSummary {
  initialized: boolean;
  syncVaultIdHex: string | null;
  localDeviceId: string;
  currentKeyEpoch: number;
  recoveryEpoch: number;
  lastVerifiedHeadSeq: number;
  pendingOutboxOps: number;
  pendingConfidentialInboxPacks: number;
  remoteOnlyBlobCount: number;
  quarantinedReason: string | null;
  workerEndpoint: string;
  members: SyncMember[];
  hasPendingInvite: boolean;
  hasPendingJoin: boolean;
  pendingJoinSas: string | null;
  quotaPausedReason?: string | null;
}

export interface SyncCycleReport {
  pulledCommits: number;
  appliedNormalOps: number;
  appliedConfidentialOps: number;
  deferredConfidentialPacks: number;
  pushedCommitSeq: number | null;
  rescuedObjects: number;
  conflictBackupsCreated: number;
  headSeq: number;
  quotaPausedReason?: string | null;
}

export interface WorkerPingStatus {
  ok: boolean;
  service: string;
  version: number;
  bootstrapProtected: boolean;
  vaultAllowlistActive: boolean;
  latencyMs: number;
}

export interface PairingInviteToken {
  version: number;
  inviteId?: string | null;
  syncVaultIdHex: string;
  rootTrustPubkeyB64: string;
  workerEndpoint: string;
  pairingPskB64: string;
  expiresAtEpoch: number;
}

export interface PairingInviteBundle {
  invite: PairingInviteToken;
  compactCode: string;
  relayRegistered: boolean;
}

export interface PairingJoinRequest {
  syncVaultIdHex: string;
  deviceId: string;
  displayName: string;
  platform: string;
  signPubkeyB64: string;
  adminPubkeyB64: string;
  kemPubkeyB64: string;
  pskMacHex: string;
  signatureB64: string;
}

export interface PairingJoinPrepared {
  request: PairingJoinRequest;
  sasCode: string;
  relaySubmitted: boolean;
  relayError?: string | null;
  workerEndpoint: string;
}

export interface PendingJoinCandidate {
  request: PairingJoinRequest;
  sasCode: string;
}

export interface SyncStateEventPayload {
  phase: "syncing" | "synced" | "offline" | "quarantined";
  headSeq?: number;
  pendingOps?: number;
  pulledCommits?: number;
  contentChanged?: boolean;
  conflictBackupsCreated?: number;
  quotaPausedReason?: string | null;
  error?: string;
  missingAttachment?: string | null;
}

// ---------- Cloudflare R2 & Workers Free Tier Monitor ----------

export type CfQuotaStatusLevel = "ok" | "notice" | "warning" | "critical" | "unknown";

export interface CloudflareMonitorConfig {
  accountId: string;
  hasApiToken: boolean;
  billableEnabled: boolean;
  hardBrakeEnabled: boolean;
  hardBrakePct: number;
}

export interface SaveCloudflareMonitorConfigInput {
  accountId: string;
  apiToken?: string | null;
  billableEnabled: boolean;
  hardBrakeEnabled: boolean;
  hardBrakePct: number;
}

export interface VaultR2LedgerSummary {
  syncInitialized: boolean;
  headSeq: number;
  headBytes: number;
  commitCount: number;
  commitsBytes: number;
  packCount: number;
  packsBytes: number;
  blobCount: number;
  blobsBytes: number;
  estimatedTotalR2Bytes: number;
  pendingUploadBytes: number;
  thisDeviceMonthClassA: number;
  thisDeviceMonthClassB: number;
  thisDeviceTodayWorkerRequests: number;
  updatedAtMs: number | null;
}

export interface CloudflareQuotaMetric {
  id: string;
  service: "R2" | "Workers" | string;
  label: string;
  unit: "bytes" | "ops" | "requests" | string;
  resetCycle: "daily_utc" | "monthly_utc" | string;
  used: number;
  freeLimit: number;
  usagePct: number;
  isEstimated: boolean;
  projectedEndUsed?: number | null;
  projectedEndPct?: number | null;
  estimatedHoursToLimit?: number | null;
  overagePolicy: "payg_guarded" | "hard_stop" | string;
  estimatedOverageUsd: number;
  status: CfQuotaStatusLevel | string;
}

export interface CpuWindow {
  requests: number;
  p50Ms: number;
  p95Ms: number;
  p99Ms: number;
  exceeded: number;
}

export interface CpuProfile {
  http?: CpuWindow | null;
}

export interface CfWorkersCpuMetric {
  scriptName: string | null;
  cpuP50Ms: number;
  cpuP95Ms?: number | null;
  cpuP99Ms: number;
  profile?: CpuProfile | null;
  cpuLimitMs: number;
  errorsToday: number;
  subrequestsToday: number;
  status: CfQuotaStatusLevel | string;
}

export interface CfDailyUsagePoint {
  date: string;
  r2StorageBytes: number;
  r2ClassAOps: number;
  r2ClassBOps: number;
}

export interface CfBillableSummary {
  fetchedAt: number;
  currentPeriodUsd: number;
  itemCount: number;
  periodStart?: string | null;
  periodEnd?: string | null;
}

export interface CfQuotaAlert {
  level: CfQuotaStatusLevel | string;
  metricId: string;
  title: string;
  message: string;
}

export interface QuotaOverview {
  level: CfQuotaStatusLevel | string;
  compact: string;
  message: string;
  r2StorageBytes: number | null;
  r2StorageLimitBytes: number;
  r2ClassAOps: number | null;
  r2ClassALimitOps: number;
  r2ClassBOps: number | null;
  r2ClassBLimitOps: number;
  workersRequestsToday: number | null;
  workersRequestsLimit: number;
  isEstimatedStorage: boolean;
  hardBrakeActive: boolean;
  hardBrakeReason: string | null;
  measuredAt: number | null;
  expiresAt: number | null;
  details: [string, string][];
}

export interface CloudflareUsageReport {
  overview: QuotaOverview;
  source: "graphql" | "local_vault_ledger" | "unconfigured" | string;
  configured: boolean;
  accountIdMasked?: string | null;
  fetchedAt?: number | null;
  isCached: boolean;
  overallStatus: CfQuotaStatusLevel | string;
  nextDailyResetAt: number;
  nextMonthlyResetAt: number;
  hardBrakeEnabled: boolean;
  hardBrakePct: number;
  metrics: CloudflareQuotaMetric[];
  workersCpu?: CfWorkersCpuMetric | null;
  dailyHistory30d: CfDailyUsagePoint[];
  billable?: CfBillableSummary | null;
  vaultLedger: VaultR2LedgerSummary;
  alerts: CfQuotaAlert[];
  warnings: string[];
}
