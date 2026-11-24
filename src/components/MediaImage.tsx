import React, { useEffect, useRef, useState } from "react";
import { getCachedImageAsset, loadImageAssetCached } from "../utils/mediaCache";

interface MediaImageProps {
  mediaId: string | null | undefined;
  alt?: string;
  className?: string;
  style?: React.CSSProperties;
  fallback?: React.ReactNode;
}

export const MediaImage: React.FC<MediaImageProps> = React.memo(({
  mediaId,
  alt = "",
  className,
  style,
  fallback = null,
}) => {
  const [objectUrl, setObjectUrl] = useState<string | null>(() => {
    if (!mediaId) return null;
    return getCachedImageAsset(mediaId)?.objectUrl ?? null;
  });
  const [inView, setInView] = useState<boolean>(() => {
    if (!mediaId) return false;
    return Boolean(getCachedImageAsset(mediaId)) || typeof IntersectionObserver === "undefined";
  });
  const sentinelRef = useRef<HTMLSpanElement | null>(null);

  useEffect(() => {
    if (!mediaId) {
      setObjectUrl(null);
      setInView(false);
      return;
    }
    const cached = getCachedImageAsset(mediaId);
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
  }, [mediaId]);

  useEffect(() => {
    if (!mediaId || !inView) return;
    const cached = getCachedImageAsset(mediaId);
    if (cached) {
      setObjectUrl(cached.objectUrl);
      return;
    }
    let alive = true;
    loadImageAssetCached(mediaId)
      .then((asset) => {
        if (alive) setObjectUrl(asset.objectUrl);
      })
      .catch(() => {
        if (alive) setObjectUrl(null);
      });
    return () => {
      alive = false;
    };
  }, [mediaId, inView]);

  if (!mediaId) {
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
