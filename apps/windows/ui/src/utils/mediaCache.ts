import { api } from "../api/client";
import type { AssetOwnerScope, CachedMediaAsset } from "../types/models";

const MAX_CACHE_ENTRIES = 120;
const MAX_CACHE_BYTES = 64 * 1024 * 1024; // 64 MiB strict byte budget
const textDecoder = new TextDecoder("utf-8");

const assetCache = new Map<string, CachedMediaAsset>();
const inflight = new Map<string, Promise<CachedMediaAsset>>();
let totalCachedBytes = 0;

function revokeAssetUrl(url: string): void {
  if (url.startsWith("blob:") && typeof URL !== "undefined" && typeof URL.revokeObjectURL === "function") {
    try {
      URL.revokeObjectURL(url);
    } catch {
      // ignore
    }
  }
}

function evictIfNeeded(): void {
  while (
    assetCache.size > 0 &&
    (assetCache.size > MAX_CACHE_ENTRIES || totalCachedBytes > MAX_CACHE_BYTES)
  ) {
    const oldest = assetCache.entries().next().value;
    if (!oldest) break;
    const [oldestKey, oldestVal] = oldest;
    assetCache.delete(oldestKey);
    totalCachedBytes = Math.max(0, totalCachedBytes - Math.max(0, oldestVal.sizeBytes));
    revokeAssetUrl(oldestVal.objectUrl);
  }
}

export function buildScopedImageCacheKey(
  scope: AssetOwnerScope,
  sizeClass: "thumb384" | "view2048" = "thumb384",
): string {
  return JSON.stringify([scope.spaceId, scope.ownerKind, scope.ownerId, scope.assetId, sizeClass]);
}

function getByCacheKey(cacheKey: string): CachedMediaAsset | undefined {
  const cached = assetCache.get(cacheKey);
  if (cached) {
    // Promote to most-recently-used (O(1) LRU via Map insertion order)
    assetCache.delete(cacheKey);
    assetCache.set(cacheKey, cached);
  }
  return cached;
}

function putByCacheKey(cacheKey: string, asset: CachedMediaAsset): void {
  const prev = assetCache.get(cacheKey);
  if (prev) {
    assetCache.delete(cacheKey);
    totalCachedBytes = Math.max(0, totalCachedBytes - Math.max(0, prev.sizeBytes));
    if (prev.objectUrl !== asset.objectUrl) {
      revokeAssetUrl(prev.objectUrl);
    }
  }
  assetCache.set(cacheKey, asset);
  totalCachedBytes += Math.max(0, asset.sizeBytes);
  evictIfNeeded();
}

export function getCachedImageAsset(mediaId: string): CachedMediaAsset | undefined {
  return getByCacheKey(`asset:${mediaId}`);
}

export function getCachedScopedImage(
  scope: AssetOwnerScope,
  sizeClass: "thumb384" | "view2048" = "thumb384",
): CachedMediaAsset | undefined {
  return getByCacheKey(buildScopedImageCacheKey(scope, sizeClass));
}

/** Wipe all cached image Blob URLs immediately on vault lock, space switch, or backup restore (zero decrypted image residue). */
export function clearImageAssetCache(): void {
  for (const entry of assetCache.values()) {
    revokeAssetUrl(entry.objectUrl);
  }
  assetCache.clear();
  inflight.clear();
  totalCachedBytes = 0;
}

interface RawPacketHeader {
  id: string;
  filename?: string;
  displayName?: string;
  mimeType?: string;
  sha256?: string;
  width?: number;
  height?: number;
  isAnimatedSource?: boolean;
}

function decodeBinaryPacket(buffer: ArrayBuffer, expectedId: string): CachedMediaAsset {
  if (buffer.byteLength < 4) {
    throw new Error("Truncated binary media packet");
  }
  const view = new DataView(buffer);
  const metaLen = view.getUint32(0, false);
  if (4 + metaLen > buffer.byteLength) {
    throw new Error("Invalid binary media metadata header");
  }
  const metaSlice = new Uint8Array(buffer, 4, metaLen);
  const meta = JSON.parse(textDecoder.decode(metaSlice)) as RawPacketHeader;
  if (meta.id !== expectedId) throw new Error("Unexpected media asset ID");
  const rawBytes = new Uint8Array(buffer, 4 + metaLen);
  if (rawBytes.length === 0 || rawBytes.length > MAX_CACHE_BYTES) {
    throw new Error("Invalid image size");
  }
  const mimeType = meta.mimeType || "image/png";
  const blob = new Blob([rawBytes], { type: mimeType });
  const objectUrl = URL.createObjectURL(blob);
  return {
    id: meta.id,
    filename: meta.displayName || meta.filename || "image.png",
    mimeType,
    sizeBytes: rawBytes.byteLength,
    sha256: meta.sha256 || meta.id,
    objectUrl,
    width: meta.width,
    height: meta.height,
    isAnimatedSource: Boolean(meta.isAnimatedSource),
  };
}

async function loadCached(
  cacheKey: string,
  assetId: string,
  fetchPacket: () => Promise<ArrayBuffer>,
): Promise<CachedMediaAsset> {
  const cached = getByCacheKey(cacheKey);
  if (cached) return cached;

  const existing = inflight.get(cacheKey);
  if (existing) return existing;

  const request = fetchPacket().then((buffer) => {
    // A lock or space switch can invalidate this request and start another for the same key.
    if (inflight.get(cacheKey) !== request) throw new Error("Media cache invalidated");
    const asset = decodeBinaryPacket(buffer, assetId);
    putByCacheKey(cacheKey, asset);
    return asset;
  });
  inflight.set(cacheKey, request);
  try {
    return await request;
  } finally {
    if (inflight.get(cacheKey) === request) inflight.delete(cacheKey);
  }
}

export function loadScopedImageCached(
  scope: AssetOwnerScope,
  sizeClass: "thumb384" | "view2048" = "thumb384",
): Promise<CachedMediaAsset> {
  return loadCached(buildScopedImageCacheKey(scope, sizeClass), scope.assetId, () =>
    api.getScopedImageBinary(scope, sizeClass),
  );
}

export function loadImageAssetCached(mediaId: string): Promise<CachedMediaAsset> {
  return loadCached(`asset:${mediaId}`, mediaId, () => api.getImageBinary(mediaId));
}
