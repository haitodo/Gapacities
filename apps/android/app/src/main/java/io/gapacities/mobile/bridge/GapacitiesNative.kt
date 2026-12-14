package io.gapacities.mobile.bridge

import org.json.JSONArray
import org.json.JSONObject

/**
 * Type-safe Kotlin wrapper over `libgapacities_android.so` (`gapacities-android`).
 * Never exposes raw cryptographic keys outside transient `ByteArray` buffers that are zeroed in `finally`.
 */
object GapacitiesNative {
    @Volatile
    private var loaded = false

    @Synchronized
    fun ensureLoaded() {
        if (!loaded) {
            System.loadLibrary("gapacities_android")
            nativeInitProcessHardening()
            loaded = true
        }
    }

    @JvmStatic
    external fun nativeInitProcessHardening(): Boolean

    @JvmStatic
    external fun nativeOpenOrCreateHardwareVault(
        vaultDir: String,
        hardwareSecret: ByteArray,
        wrappedHwBlobB64: String,
        unlockConfidentialInitially: Boolean,
    ): String

    @JvmStatic
    external fun nativeUnlockWithHardwareSecret(
        hardwareSecret: ByteArray,
        unlockConfidential: Boolean,
    ): String

    @JvmStatic
    external fun nativeUnlockHardwareTwoFactor(
        passphrase: String,
        hardwareSecret: ByteArray,
    ): String

    @JvmStatic
    external fun nativeEnableHardwareTwoFactor(
        passphrase: String,
        hardwareSecret: ByteArray,
        wrappedHwBlobB64: String,
        autoLockMinutes: Int,
    ): String

    @JvmStatic
    external fun nativeIngestDetachedSafFd(
        spaceId: String,
        detachedFd: Int,
        displayName: String,
        isConfidential: Boolean,
    ): String

    @JvmStatic
    external fun nativeStoreSanitizedImageBytes(
        spaceId: String,
        displayName: String,
        isConfidential: Boolean,
        sanitizedBytes: ByteArray,
    ): String

    @JvmStatic
    external fun nativeReadAuthorizedRawBlobBytes(
        spaceId: String,
        assetId: String,
    ): ByteArray?

    @JvmStatic
    external fun nativeInvokeRpc(method: String, paramsJson: String): String

    class NativeException(val code: String, override val message: String) : Exception(message)

    fun parseEnvelopeObject(rawJson: String): JSONObject {
        val env = JSONObject(rawJson)
        if (!env.optBoolean("ok", false)) {
            throw NativeException(
                env.optString("code", "UNKNOWN_ERROR"),
                env.optString("message", "Native operation failed")
            )
        }
        return env.optJSONObject("data") ?: JSONObject()
    }

    fun parseEnvelopeArray(rawJson: String): JSONArray {
        val env = JSONObject(rawJson)
        if (!env.optBoolean("ok", false)) {
            throw NativeException(
                env.optString("code", "UNKNOWN_ERROR"),
                env.optString("message", "Native operation failed")
            )
        }
        return env.optJSONArray("data") ?: JSONArray()
    }

    fun rpcObject(method: String, params: JSONObject = JSONObject()): JSONObject {
        ensureLoaded()
        return parseEnvelopeObject(nativeInvokeRpc(method, params.toString()))
    }

    fun rpcArray(method: String, params: JSONObject = JSONObject()): JSONArray {
        ensureLoaded()
        return parseEnvelopeArray(nativeInvokeRpc(method, params.toString()))
    }
}
