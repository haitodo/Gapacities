package io.gapacities.mobile.security

import android.app.Service
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.ServiceConnection
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.os.IBinder
import android.os.SharedMemory
import android.system.OsConstants
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeout
import java.nio.ByteBuffer

/**
 * Isolated-process JNI entrypoint (`ImageCdrNative`).
 * Loaded inside `ImageCdrIsolatedService` (`android:isolatedProcess="true"`).
 */
object ImageCdrNative {
    init {
        System.loadLibrary("gapacities_android")
    }

    @JvmStatic
    external fun nativeSanitizeImageBytes(rawBytes: ByteArray, maxEdge: Int): ByteArray?
}

/**
 * Kernel-Sandboxed Image Content Disarm & Reconstruction (CDR) Service.
 *
 * Runs in an ephemeral isolated UID (`u0_i...`) with zero network, zero filesystem, and zero
 * Android Keystore access. Untrusted image bytes arrive via write-sealed `SharedMemory` (`memfd`),
 * are sanitized by `gapacities_core::image_sanitizer::sanitize_image_bytes_in_memory`, and returned
 * via a fresh read-only `SharedMemory` region.
 */
class ImageCdrIsolatedService : Service() {

    private val binder = object : IImageCdrService.Stub() {
        override fun sanitizeImageMemfd(untrustedImage: SharedMemory?, maxEdge: Int): SharedMemory? {
            if (untrustedImage == null) return null
            var inBuf: ByteBuffer? = null
            try {
                val size = untrustedImage.size
                if (size <= 0 || size > 32 * 1024 * 1024) return null
                inBuf = untrustedImage.mapReadOnly()
                val raw = ByteArray(size)
                inBuf.get(raw)

                val framedClean = ImageCdrNative.nativeSanitizeImageBytes(raw, maxEdge) ?: return null
                val outMem = SharedMemory.create("gapacities_cdr_clean", framedClean.size)
                var outBuf: ByteBuffer? = null
                try {
                    outBuf = outMem.mapReadWrite()
                    outBuf.put(framedClean)
                } finally {
                    if (outBuf != null) SharedMemory.unmap(outBuf)
                }
                // Seal output read-only before crossing Binder back to UI process!
                outMem.setProtect(OsConstants.PROT_READ)
                return outMem
            } finally {
                if (inBuf != null) SharedMemory.unmap(inBuf)
                untrustedImage.close()
            }
        }
    }

    override fun onBind(intent: Intent?): IBinder = binder
}

data class SanitizedImageResult(
    val width: Int,
    val height: Int,
    val isAnimatedSource: Boolean,
    val cleanPngBytes: ByteArray,
    val bitmap: Bitmap?,
)

/**
 * Client controller in the main app process managing `ImageCdrIsolatedService` with a strict
 * `3_000 ms` watchdog timeout and immediate `unbindService` kernel teardown on Vault Lock!
 */
class IsolatedCdrClient(private val appContext: Context) {
    private val mutex = Mutex()
    private var service: IImageCdrService? = null
    private var connection: ServiceConnection? = null

    private suspend fun ensureBoundLocked(): IImageCdrService {
        service?.let { if (it.asBinder().isBinderAlive) return it }
        unbindLocked()

        val deferred = CompletableDeferred<IImageCdrService>()
        val conn = object : ServiceConnection {
            override fun onServiceConnected(name: ComponentName?, binder: IBinder?) {
                val iface = IImageCdrService.Stub.asInterface(binder)
                if (iface != null && !deferred.isCompleted) {
                    deferred.complete(iface)
                }
            }

            override fun onServiceDisconnected(name: ComponentName?) {
                service = null
            }
        }
        val intent = Intent(appContext, ImageCdrIsolatedService::class.java)
        val ok = appContext.bindService(
            intent,
            conn,
            Context.BIND_AUTO_CREATE or Context.BIND_IMPORTANT
        )
        check(ok) { "Failed to bind ImageCdrIsolatedService" }
        connection = conn
        val bound = withTimeout(2_500L) { deferred.await() }
        service = bound
        return bound
    }

    private fun unbindLocked() {
        connection?.let {
            runCatching { appContext.unbindService(it) }
        }
        connection = null
        service = null
    }

    /**
     * Immediately kills the isolated CDR worker process (invoked on Vault Lock / Space Switch / Timeout).
     */
    suspend fun killSandbox() {
        mutex.withLock {
            unbindLocked()
        }
    }

    suspend fun sanitizeUntrustedImage(
        untrustedBytes: ByteArray,
        maxEdge: Int = 2048,
        decodeBitmap: Boolean = true,
    ): SanitizedImageResult = withContext(Dispatchers.IO) {
        require(untrustedBytes.isNotEmpty() && untrustedBytes.size <= 32 * 1024 * 1024) {
            "画像サイズが不正か上限（32 MiB）を超えています。"
        }
        mutex.withLock {
            val svc = ensureBoundLocked()
            val inMem = SharedMemory.create("gapacities_cdr_in", untrustedBytes.size)
            var outMem: SharedMemory? = null
            try {
                val mapIn = inMem.mapReadWrite()
                try {
                    mapIn.put(untrustedBytes)
                } finally {
                    SharedMemory.unmap(mapIn)
                }
                inMem.setProtect(OsConstants.PROT_READ)

                outMem = try {
                    withTimeout(3_000L) {
                        svc.sanitizeImageMemfd(inMem, maxEdge)
                    }
                } catch (t: Throwable) {
                    // Kill hung/crashing isolated worker immediately!
                    unbindLocked()
                    throw t
                } ?: error("Image CDR rejected malformed or unsafe image")

                val outSize = outMem.size
                require(outSize > 10) { "Truncated CDR output frame" }
                val mapOut = outMem.mapReadOnly()
                val framed = ByteArray(outSize)
                try {
                    mapOut.get(framed)
                } finally {
                    SharedMemory.unmap(mapOut)
                }
                parseFramedSanitizedOutput(framed, decodeBitmap)
            } finally {
                runCatching { inMem.close() }
                runCatching { outMem?.close() }
            }
        }
    }

    companion object {
        fun parseFramedSanitizedOutput(framed: ByteArray, decodeBitmap: Boolean): SanitizedImageResult {
            require(framed.size > 10) { "Invalid CDR frame header" }
            val width = ((framed[0].toInt() and 0xff) shl 24) or
                ((framed[1].toInt() and 0xff) shl 16) or
                ((framed[2].toInt() and 0xff) shl 8) or
                (framed[3].toInt() and 0xff)
            val height = ((framed[4].toInt() and 0xff) shl 24) or
                ((framed[5].toInt() and 0xff) shl 16) or
                ((framed[6].toInt() and 0xff) shl 8) or
                (framed[7].toInt() and 0xff)
            val isAnim = framed[8].toInt() != 0
            val pngBytes = framed.copyOfRange(10, framed.size)
            val bmp = if (decodeBitmap) {
                BitmapFactory.decodeByteArray(pngBytes, 0, pngBytes.size)
            } else {
                null
            }
            return SanitizedImageResult(
                width = width,
                height = height,
                isAnimatedSource = isAnim,
                cleanPngBytes = pngBytes,
                bitmap = bmp,
            )
        }
    }
}
