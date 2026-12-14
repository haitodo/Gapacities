export type ClipperMode = "weblink" | "highlight" | "image";
export type HighlightColor = "Yellow" | "Green" | "Blue" | "Pink" | "Gray";
export type ReadStatus = "Unread" | "Reading" | "Read";

export interface PendingContextAction {
  mode: ClipperMode;
  tabId: number;
  url: string;
  selectionText?: string;
  imageUrl?: string;
  createdAt: number;
}

export interface PageImageCandidate {
  url: string;
  label: string;
  width?: number;
  height?: number;
}

export interface PageSnapshot {
  url: string;
  title: string;
  description: string;
  siteName: string;
  selectionText: string;
  faviconUrl: string | null;
  imageCandidates: PageImageCandidate[];
  supported: boolean;
}

export interface ClipperSpace {
  id: string;
  name: string;
  icon: string;
  color: string;
}

export interface ClipperCollection {
  id: string;
  name: string;
  icon: string;
  color: string;
  scope: "all" | "weblink" | "highlight" | "file";
  objectCount: number;
}

export interface ClipperTag {
  id: string;
  name: string;
  color: string;
  pinned: boolean;
  objectCount: number;
}

export interface ExistingWeblinkSummary {
  id: string;
  title: string;
  subtitle: string;
  url: string;
  source: string;
  readStatus: ReadStatus;
  pinned: boolean;
  hasCover: boolean;
  tagIds: string[];
  collectionIds: string[];
  relatedObjectIds: string[];
  faviconDataUrl: string | null;
  createdAt: string;
  updatedAt: string;
}

export interface ExistingHighlightSummary {
  id: string;
  typeSlug: string;
  title: string;
  excerpt: string;
  highlightColor: HighlightColor | null;
  createdAt: string;
}

export interface LinkTargetItem {
  id: string;
  title: string;
  typeSlug?: string;
  typeName: string;
  typeIcon: string;
  typeColor: string;
}

export interface PageContextResponse {
  theme: "light" | "light-dimmed" | "dark-dimmed" | "dark";
  language: "ja" | "en";
  todayDailyDate: string;
  activeSpaceId: string;
  spaces: ClipperSpace[];
  collections: ClipperCollection[];
  tags: ClipperTag[];
  existingWeblinks: ExistingWeblinkSummary[];
  existingHighlights: ExistingHighlightSummary[];
  relatedObjectsMeta: LinkTargetItem[];
  recentObjects: LinkTargetItem[];
}

export interface PingResponse {
  running: boolean;
  locked: boolean;
  recoveryMode: boolean;
  activeSpaceId?: string | null;
  theme?: string;
  language?: string;
  protocolVersion?: number;
}

export interface NativeWireResponse<T = unknown> {
  ok: boolean;
  data?: T;
  error?: string;
  errorCode?: string;
}

export interface DraftSessionState {
  url: string;
  mode: ClipperMode;
  spaceId: string;
  title: string;
  description: string;
  quoteText: string;
  note: string;
  highlightColor: HighlightColor;
  readStatus: ReadStatus;
  pinned: boolean;
  collectionId: string;
  tagIds: string[];
  relatedObjects: LinkTargetItem[];
  linkToTodayDaily: boolean;
  savedAt: number;
}
