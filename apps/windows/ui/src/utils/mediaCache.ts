import { api } from "../api/client";
import type { AssetOwnerScope, CachedMediaAsset, MediaAssetPayload } from "../types/models";

const MAX_CACHE_ENTRIES = 120;
const MAX_CACHE_BYTES = 64 * 1024 * 1024; // 64 MiB strict byte budget
const textDecoder = new TextDecoder("utf-8");

const assetCache = new Map<string, CachedMediaAsset>();
const inflight = new Map<string, Promise<CachedMediaAsset>>();
let totalCachedBytes = 0;
let cacheGeneration = 0;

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
  return `scoped:${scope.spaceId}:${scope.ownerKind}:${scope.ownerId ?? ""}:${scope.assetId}:${sizeClass}`;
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
  return getByCacheKey(mediaId);
}

export function getCachedScopedImage(
  scope: AssetOwnerScope,
  sizeClass: "thumb384" | "view2048" = "thumb384",
): CachedMediaAsset | undefined {
  return getByCacheKey(buildScopedImageCacheKey(scope, sizeClass));
}

export function primeImageAssetCache(asset: CachedMediaAsset, cacheKey?: string): void {
  putByCacheKey(cacheKey ?? asset.id, asset);
}

export function primeImageAssetFromBlob(asset: MediaAssetPayload, blob: Blob, cacheKey?: string): CachedMediaAsset {
  const objectUrl = URL.createObjectURL(blob);
  const entry: CachedMediaAsset = { ...asset, sizeBytes: blob.size || asset.sizeBytes, objectUrl };
  primeImageAssetCache(entry, cacheKey);
  return entry;
}

/** Wipe all cached image Blob URLs immediately on vault lock, space switch, or backup restore (zero decrypted image residue). */
export function clearImageAssetCache(): void {
  cacheGeneration += 1;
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
  sizeBytes?: number;
  sha256?: string;
  width?: number;
  height?: number;
  isAnimatedSource?: boolean;
}

function decodeBinaryPacket(buffer: ArrayBuffer): CachedMediaAsset {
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
  const rawBytes = new Uint8Array(buffer, 4 + metaLen);
  const mimeType = meta.mimeType || "image/png";
  const blob = new Blob([rawBytes], { type: mimeType });
  const objectUrl = URL.createObjectURL(blob);
  return {
    id: meta.id,
    filename: meta.displayName || meta.filename || "image.png",
    mimeType,
    sizeBytes: rawBytes.byteLength || meta.sizeBytes || 0,
    sha256: meta.sha256 || meta.id,
    objectUrl,
    width: meta.width,
    height: meta.height,
    isAnimatedSource: Boolean(meta.isAnimatedSource),
  };
}

export async function loadScopedImageCached(
  scope: AssetOwnerScope,
  sizeClass: "thumb384" | "view2048" = "thumb384",
): Promise<CachedMediaAsset> {
  const cacheKey = buildScopedImageCacheKey(scope, sizeClass);
  const cached = getByCacheKey(cacheKey);
  if (cached) return cached;

  const existing = inflight.get(cacheKey);
  if (existing) return existing;

  const genAtStart = cacheGeneration;
  const promise = api
    .getScopedImageBinary(scope, sizeClass)
    .then((buffer) => {
      const asset = decodeBinaryPacket(buffer);
      inflight.delete(cacheKey);
      if (genAtStart !== cacheGeneration) {
        revokeAssetUrl(asset.objectUrl);
        throw new Error("Media cache invalidated");
      }
      putByCacheKey(cacheKey, asset);
      return asset;
    })
    .catch((err) => {
      inflight.delete(cacheKey);
      throw err;
    });

  inflight.set(cacheKey, promise);
  return promise;
}

export async function loadImageAssetCached(mediaId: string): Promise<CachedMediaAsset> {
  const cached = getCachedImageAsset(mediaId);
  if (cached) return cached;

  const existing = inflight.get(mediaId);
  if (existing) return existing;

  const genAtStart = cacheGeneration;
  const promise = api
    .getImageBinary(mediaId)
    .then((buffer) => {
      const asset = decodeBinaryPacket(buffer);
      inflight.delete(mediaId);
      // If vault locked/restored while fetch was in flight, revoke immediately and do not cache!
      if (genAtStart !== cacheGeneration) {
        revokeAssetUrl(asset.objectUrl);
        throw new Error("Media cache invalidated");
      }
      primeImageAssetCache(asset, mediaId);
      return asset;
    })
    .catch((err) => {
      inflight.delete(mediaId);
      throw err;
    });

  inflight.set(mediaId, promise);
  return promise;
}
