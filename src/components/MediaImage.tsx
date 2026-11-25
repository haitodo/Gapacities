import React, { useEffect, useMemo, useRef, useState } from "react";
import type { AssetOwnerScope } from "../types/models";
import {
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

export const MediaImage: React.FC<MediaImageProps> = React.memo(({
  mediaId,
  scope,
  sizeClass = "thumb384",
  alt = "",
  className,
  style,
  fallback = null,
}) => {
  const effectiveId = scope?.assetId ?? mediaId ?? null;
  const scopeKey = useMemo(
    () =>
      scope
        ? `${scope.spaceId}:${scope.ownerKind}:${scope.ownerId ?? ""}:${scope.assetId}:${sizeClass}`
        : effectiveId ?? "",
    [scope, sizeClass, effectiveId],
  );

  const lookupCached = () => {
    if (!effectiveId) return undefined;
    return scope ? getCachedScopedImage(scope, sizeClass) : getCachedImageAsset(effectiveId);
  };

  const [objectUrl, setObjectUrl] = useState<string | null>(() => lookupCached()?.objectUrl ?? null);
  const [inView, setInView] = useState<boolean>(
    () => Boolean(lookupCached()) || typeof IntersectionObserver === "undefined",
  );
  const sentinelRef = useRef<HTMLSpanElement | null>(null);

  useEffect(() => {
    if (!effectiveId) {
      setObjectUrl(null);
      setInView(false);
      return;
    }
    const cached = lookupCached();
    if (cached) {
      setObjectUrl(cached.objectUrl);
      setInView(true);
      return;
    }
    setObjectUrl(null);
    if (typeof IntersectionObserver === "undefined") {
      setInView(true);
      return;
    }
    const el = sentinelRef.current;
    if (!el) {
      setInView(true);
      return;
    }
    let observed = true;
    const observer = new IntersectionObserver(
      (entries) => {
        if (observed && entries.some((e) => e.isIntersecting)) {
          setInView(true);
          observer.disconnect();
        }
      },
      { rootMargin: "220px" },
    );
    observer.observe(el);
    return () => {
      observed = false;
      observer.disconnect();
    };
  }, [scopeKey, effectiveId]);

  useEffect(() => {
    if (!effectiveId || !inView) return;
    const cached = lookupCached();
    if (cached) {
      setObjectUrl(cached.objectUrl);
      return;
    }
    let alive = true;
    const loader = scope ? loadScopedImageCached(scope, sizeClass) : loadImageAssetCached(effectiveId);
    loader
      .then((asset) => {
        if (alive) setObjectUrl(asset.objectUrl);
      })
      .catch(() => {
        if (alive) setObjectUrl(null);
      });
    return () => {
      alive = false;
    };
  }, [scopeKey, effectiveId, inView]);

  if (!effectiveId) {
    return <>{fallback}</>;
  }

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
});
