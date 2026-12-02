package io.gapacities.mobile.security;

import android.os.SharedMemory;

interface IImageCdrService {
    /**
     * Sanitizes untrusted image bytes passed via write-sealed `SharedMemory` (`memfd_create` + `F_SEAL_WRITE`)
     * inside an `android:isolatedProcess="true"` sandbox, returning a new read-only `SharedMemory` region
     * containing `[4B width][4B height][1B isAnimated][1B mimeCode][cleanPngBytes]`.
     */
    SharedMemory sanitizeImageMemfd(in SharedMemory untrustedImage, int maxEdge);
}
