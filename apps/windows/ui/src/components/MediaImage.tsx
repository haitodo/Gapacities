import React, { useEffect, useEffectEvent, useRef, useState } from "react";
import type { AssetOwnerScope } from "../types/models";
import {
  buildScopedImageCacheKey,
  getCachedImageAsset,
  getCachedScopedImage,
  loadImageAssetCached,
  loadScopedImageCached,
} from "../utils/mediaCache";

interface MediaImageProps {
  mediaId: string | null | undefined;
  scope?: AssetOwnerScope | null;
  sizeClass?: "thumb384" | "view2048";
  alt?: string;
  className?: string;
  style?: React.CSSProperties;
  fallback?: React.ReactNode;
}

export const MediaImage: React.FC<MediaImageProps> = React.memo((props) => {
  const { scope, sizeClass, fallback } = props;
  const mediaId = scope?.assetId ?? props.mediaId;
  if (!mediaId) return <>{fallback}</>;
  // Reset the URL and visibility observer together when reusing a row for another asset.
  const key = scope ? buildScopedImageCacheKey(scope, sizeClass) : mediaId;
  return <LazyImage key={key} {...props} mediaId={mediaId} />;
});

function LazyImage({
  mediaId,
  scope,
  sizeClass = "thumb384",
  alt = "",
  className,
  style,
  fallback = null,
}: MediaImageProps & { mediaId: string }) {
  const [objectUrl, setObjectUrl] = useState(() => {
    const cached = scope ? getCachedScopedImage(scope, sizeClass) : getCachedImageAsset(mediaId);
    return cached?.objectUrl ?? null;
  });
  const sentinelRef = useRef<HTMLSpanElement>(null);
  const load = useEffectEvent(() =>
    scope ? loadScopedImageCached(scope, sizeClass) : loadImageAssetCached(mediaId),
  );

  useEffect(() => {
    if (objectUrl) return;
    let alive = true;
    const show = () => {
      if (!alive) return;
      load()
        .then((asset) => {
          if (alive) setObjectUrl(asset.objectUrl);
        })
        .catch(() => {}); // Keep the fallback on a missing or invalid image.
    };
    const el = sentinelRef.current;
    let observer: IntersectionObserver | undefined;
    if (el && typeof IntersectionObserver !== "undefined") {
      observer = new IntersectionObserver(
        (entries) => {
          if (!entries.some((entry) => entry.isIntersecting)) return;
          observer?.disconnect();
          show();
        },
        { rootMargin: "220px" },
      );
      observer.observe(el);
    } else {
      show();
    }
    return () => {
      alive = false;
      observer?.disconnect();
    };
  }, [objectUrl]);
  if (!objectUrl) {
    return (
      <span
        ref={sentinelRef}
        className={className}
        style={{ display: "inline-block", ...style }}
        aria-hidden="true"
      >
        {fallback}
      </span>
    );
  }

  return <img src={objectUrl} alt={alt} className={className} style={style} loading="lazy" decoding="async" />;
}
