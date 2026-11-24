import { api } from "../api/client";
import type { CachedMediaAsset, MediaAssetPayload } from "../types/models";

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

export function getCachedImageAsset(mediaId: string): CachedMediaAsset | undefined {
  const cached = assetCache.get(mediaId);
  if (cached) {
    // Promote to most-recently-used (O(1) LRU via Map insertion order)
    assetCache.delete(mediaId);
    assetCache.set(mediaId, cached);
  }
  return cached;
}

export function primeImageAssetCache(asset: CachedMediaAsset): void {
  const prev = assetCache.get(asset.id);
  if (prev) {
    assetCache.delete(asset.id);
    totalCachedBytes = Math.max(0, totalCachedBytes - Math.max(0, prev.sizeBytes));
    if (prev.objectUrl !== asset.objectUrl) {
      revokeAssetUrl(prev.objectUrl);
    }
  }
  assetCache.set(asset.id, asset);
  totalCachedBytes += Math.max(0, asset.sizeBytes);
  evictIfNeeded();
}

export function primeImageAssetFromBlob(asset: MediaAssetPayload, blob: Blob): CachedMediaAsset {
  const objectUrl = URL.createObjectURL(blob);
  const entry: CachedMediaAsset = { ...asset, objectUrl };
  primeImageAssetCache(entry);
  return entry;
}

/** Wipe all cached image Blob URLs immediately on vault lock or backup restore (zero decrypted image residue). */
export function clearImageAssetCache(): void {
  cacheGeneration += 1;
  for (const entry of assetCache.values()) {
    revokeAssetUrl(entry.objectUrl);
  }
  assetCache.clear();
  inflight.clear();
  totalCachedBytes = 0;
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
  const meta = JSON.parse(textDecoder.decode(metaSlice)) as MediaAssetPayload;
  const rawBytes = new Uint8Array(buffer, 4 + metaLen);
  const blob = new Blob([rawBytes], { type: meta.mimeType || "application/octet-stream" });
  const objectUrl = URL.createObjectURL(blob);
  return { ...meta, objectUrl };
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
      primeImageAssetCache(asset);
      return asset;
    })
    .catch((err) => {
      inflight.delete(mediaId);
      throw err;
    });

  inflight.set(mediaId, promise);
  return promise;
}
