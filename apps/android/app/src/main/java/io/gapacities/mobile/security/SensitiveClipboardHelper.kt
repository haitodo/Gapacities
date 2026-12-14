package io.gapacities.mobile.security

import android.content.ClipData
import android.content.ClipDescription
import android.content.ClipboardManager
import android.content.Context
import android.os.Handler
import android.os.Looper
import android.os.PersistableBundle

/**
 * Hardened Clipboard Helper (`SensitiveClipboardHelper`):
 * 1. Marks every copied clip with `ClipDescription.EXTRA_IS_SENSITIVE = true` so Android 13+ masks
 *    system clipboard overlay previews and suppresses cross-device cloud clipboard synchronization.
 * 2. Automatically purges the clipboard after [autoClearDelayMs] (default 45 seconds) if our clip
 *    is still active.
 */
object SensitiveClipboardHelper {
    private const val GAPACITIES_CLIP_LABEL_PREFIX = "gapacities_sensitive:"
    private val mainHandler = Handler(Looper.getMainLooper())
    private var pendingClearRunnable: Runnable? = null

    fun copySensitiveText(
        context: Context,
        userVisibleLabel: String,
        text: String,
        autoClearDelayMs: Long = 45_000L,
    ) {
        val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager ?: return
        val internalLabel = "$GAPACITIES_CLIP_LABEL_PREFIX$userVisibleLabel"
        val clip = ClipData.newPlainText(internalLabel, text)
        clip.description.extras = PersistableBundle().apply {
            putBoolean(ClipDescription.EXTRA_IS_SENSITIVE, true)
        }
        cm.setPrimaryClip(clip)

        pendingClearRunnable?.let { mainHandler.removeCallbacks(it) }
        val clearTask = Runnable {
            runCatching {
                val activeLabel = cm.primaryClipDescription?.label?.toString().orEmpty()
                if (activeLabel.startsWith(GAPACITIES_CLIP_LABEL_PREFIX)) {
                    cm.clearPrimaryClip()
                }
            }
        }
        pendingClearRunnable = clearTask
        mainHandler.postDelayed(clearTask, autoClearDelayMs)
    }

    fun clearImmediatelyIfOwned(context: Context) {
        pendingClearRunnable?.let { mainHandler.removeCallbacks(it) }
        pendingClearRunnable = null
        val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager ?: return
        runCatching {
            val activeLabel = cm.primaryClipDescription?.label?.toString().orEmpty()
            if (activeLabel.startsWith(GAPACITIES_CLIP_LABEL_PREFIX)) {
                cm.clearPrimaryClip()
            }
        }
    }
}
