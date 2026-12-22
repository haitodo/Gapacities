import { afterEach, describe, expect, it, vi } from "vitest";
import { api } from "../../api/client";
import {
  clearImageAssetCache,
  getCachedImageAsset,
  getCachedScopedImage,
  loadImageAssetCached,
  loadScopedImageCached,
} from "../mediaCache";

vi.mock("../../api/client", () => ({
  api: { getImageBinary: vi.fn(), getScopedImageBinary: vi.fn() },
}));

const scope = { spaceId: "space", ownerKind: "object", ownerId: "note", assetId: "image" } as const;

function packet(id: string = scope.assetId): ArrayBuffer {
  const header = new TextEncoder().encode(JSON.stringify({ id }));
  const data = new ArrayBuffer(4 + header.length + 1);
  new DataView(data).setUint32(0, header.length);
  new Uint8Array(data, 4).set(header);
  return data;
}

afterEach(() => {
  clearImageAssetCache();
  vi.restoreAllMocks();
  vi.resetAllMocks();
});

describe.each([
  { name: "scoped", load: () => loadScopedImageCached(scope), fetch: vi.mocked(api.getScopedImageBinary) },
  { name: "unscoped", load: () => loadImageAssetCached(scope.assetId), fetch: vi.mocked(api.getImageBinary) },
])("$name image cache", ({ load, fetch }) => {
  it("keeps the replacement request when a pre-lock fetch finishes late", async () => {
    const create = vi.spyOn(URL, "createObjectURL");
    let complete!: (data: ArrayBuffer) => void;
    fetch.mockResolvedValueOnce(packet())
      .mockReturnValueOnce(new Promise((resolve) => { complete = resolve; }))
      .mockResolvedValue(packet());
    const stale = load();
    clearImageAssetCache();
    const fresh = load();
    await expect(stale).rejects.toThrow("invalidated");
    const concurrent = load();
    complete(packet());
    const asset = await fresh;
    expect(await concurrent).toBe(asset);
    expect(fetch).toHaveBeenCalledTimes(2);
    expect(create).toHaveBeenCalledTimes(1);
  });

  it("retries after decoding fails and revokes the resulting URL on clear", async () => {
    const revoke = vi.spyOn(URL, "revokeObjectURL");
    fetch.mockResolvedValueOnce(new ArrayBuffer(1)).mockResolvedValueOnce(packet());
    await expect(load()).rejects.toThrow("Truncated");
    const asset = await load();
    expect(await load()).toBe(asset);
    clearImageAssetCache();
    expect(revoke).toHaveBeenCalledWith(asset.objectUrl);
    expect(getCachedImageAsset(scope.assetId)).toBeUndefined();
    expect(getCachedScopedImage(scope)).toBeUndefined();
  });

  it("does not expose another asset or an empty packet as an image", async () => {
    const create = vi.spyOn(URL, "createObjectURL");
    fetch.mockResolvedValueOnce(packet("different-id")).mockResolvedValueOnce(packet().slice(0, -1));
    await expect(load()).rejects.toThrow("asset ID");
    await expect(load()).rejects.toThrow("image size");
    expect(create).not.toHaveBeenCalled();
  });
});

it("separates images by owner, requested size and access path", async () => {
  vi.mocked(api.getImageBinary).mockResolvedValue(packet());
  vi.mocked(api.getScopedImageBinary).mockResolvedValue(packet());
  const assets = await Promise.all([
    loadImageAssetCached(scope.assetId),
    loadScopedImageCached(scope),
    loadScopedImageCached(scope, "view2048"),
    loadScopedImageCached({ ...scope, ownerId: "other" }),
  ]);
  expect(new Set(assets.map((asset) => asset.objectUrl)).size).toBe(4);
});
