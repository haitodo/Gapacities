package io.gapacities.mobile.security

import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyInfo
import android.security.keystore.KeyProperties
import android.security.keystore.StrongBoxUnavailableException
import android.util.Base64
import java.io.File
import java.security.KeyFactory
import java.security.KeyPairGenerator
import java.security.KeyStore
import java.security.SecureRandom
import java.security.Signature
import java.security.spec.ECGenParameterSpec
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.SecretKeyFactory
import javax.crypto.spec.GCMParameterSpec

/**
 * Hardware-Backed Android Keystore / StrongBox Manager (`StrongBoxKeyManager`).
 *
 * Enforces:
 * 1. Explicit StrongBox preference (`setIsStrongBoxBacked(true)`) with hardware `KeyInfo.securityLevel`
 *    inspection and safe fallback to TEE (`SECURITY_LEVEL_TRUSTED_ENVIRONMENT`) only when the SoC lacks
 *    a discrete StrongBox chip.
 * 2. Non-exportable `AES-256-GCM` master wrapping key (`gapacities_vault_hw_kek_v3`) sealing a 256-bit
 *    random `hardware_secret` stored on disk (`vault_hw_secret.bin`), with optional Biometric
 *    `CryptoObject` binding (`setUserAuthenticationRequired(true)`, `setInvalidatedByBiometricEnrollment(true)`).
 * 3. Non-exportable `ECDSA P-256` hardware signing key (`gapacities_device_p256_v3`) — supported natively
 *    by both Android StrongBox KeyMint and Windows TPM 2.0 (unlike Curve25519).
 */
class StrongBoxKeyManager(private val context: Context) {

    companion object {
        private const val ANDROID_KEYSTORE = "AndroidKeyStore"
        private const val VAULT_KEK_ALIAS = "gapacities_vault_hw_kek_v3"
        private const val CONF_STEPUP_ALIAS = "gapacities_conf_stepup_v3"
        private const val DEVICE_SIGN_P256_ALIAS = "gapacities_device_p256_v3"
        private const val SEALED_SECRET_FILE = "vault_hw_secret_v3.blob"
        private const val GCM_IV_LEN = 12
        private const val GCM_TAG_BITS = 128
    }

    data class UnsealedHardwareSecret(
        val secret32: ByteArray,
        val wrappedBlobB64: String,
        val isStrongBoxBacked: Boolean,
    ) {
        fun zeroize() {
            secret32.fill(0)
        }
    }

    private val hasStrongBoxFeature: Boolean
        get() = context.packageManager.hasSystemFeature(PackageManager.FEATURE_STRONGBOX_KEYSTORE)

    private fun openKeyStore(): KeyStore =
        KeyStore.getInstance(ANDROID_KEYSTORE).apply { load(null) }

    private fun getOrCreateAesKey(alias: String, requireBiometricAuth: Boolean): SecretKey {
        val ks = openKeyStore()
        (ks.getKey(alias, null) as? SecretKey)?.let { return it }

        fun generate(useStrongBox: Boolean): SecretKey {
            val kg = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, ANDROID_KEYSTORE)
            val specBuilder = KeyGenParameterSpec.Builder(
                alias,
                KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT
            )
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .setRandomizedEncryptionRequired(true)
                .setUnlockedDeviceRequired(true)
                .setIsStrongBoxBacked(useStrongBox)

            if (requireBiometricAuth) {
                specBuilder
                    .setUserAuthenticationRequired(true)
                    .setInvalidatedByBiometricEnrollment(true)
                    .setUserAuthenticationParameters(
                        0, // Every confidential step-up requires fresh biometric/credential!
                        KeyProperties.AUTH_BIOMETRIC_STRONG or KeyProperties.AUTH_DEVICE_CREDENTIAL
                    )
            }
            kg.init(specBuilder.build())
            return kg.generateKey()
        }

        if (hasStrongBoxFeature) {
            try {
                return generate(useStrongBox = true)
            } catch (_: StrongBoxUnavailableException) {
                // Fall back strictly to hardware TEE
            } catch (_: Exception) {
                // Some OEMs throw ProviderException when StrongBox slots are full
            }
        }
        return generate(useStrongBox = false)
    }

    fun isKeyStrongBoxBacked(key: SecretKey): Boolean {
        return try {
            val factory = SecretKeyFactory.getInstance(key.algorithm, ANDROID_KEYSTORE)
            val info = factory.getKeySpec(key, KeyInfo::class.java) as KeyInfo
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                info.securityLevel == KeyProperties.SECURITY_LEVEL_STRONGBOX
            } else {
                @Suppress("DEPRECATION")
                info.isInsideSecureHardware
            }
        } catch (_: Exception) {
            false
        }
    }

    /**
     * Unseals (or mints & seals on first boot) the 32-byte hardware secret inside StrongBox/TEE.
     * Caller MUST invoke `unsealed.zeroize()` in a `finally` block immediately after passing to Rust JNI!
     */
    fun getOrMintVaultHardwareSecret(): UnsealedHardwareSecret {
        val aesKey = getOrCreateAesKey(VAULT_KEK_ALIAS, requireBiometricAuth = false)
        val strongBox = isKeyStrongBoxBacked(aesKey)
        val blobFile = File(context.noBackupFilesDir, SEALED_SECRET_FILE)

        if (blobFile.isFile) {
            val raw = blobFile.readBytes()
            require(raw.size > GCM_IV_LEN + 16) { "Corrupted hardware secret blob" }
            val iv = raw.copyOfRange(0, GCM_IV_LEN)
            val ct = raw.copyOfRange(GCM_IV_LEN, raw.size)
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(Cipher.DECRYPT_MODE, aesKey, GCMParameterSpec(GCM_TAG_BITS, iv))
            cipher.updateAAD("gapacities:android:hw_secret:v3".toByteArray(Charsets.UTF_8))
            val plain = cipher.doFinal(ct)
            require(plain.size == 32) { "Unexpected unsealed hardware secret length" }
            return UnsealedHardwareSecret(
                secret32 = plain,
                wrappedBlobB64 = Base64.encodeToString(raw, Base64.NO_WRAP),
                isStrongBoxBacked = strongBox,
            )
        }

        val fresh = ByteArray(32)
        SecureRandom().nextBytes(fresh)
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.ENCRYPT_MODE, aesKey)
        cipher.updateAAD("gapacities:android:hw_secret:v3".toByteArray(Charsets.UTF_8))
        val ct = cipher.doFinal(fresh)
        val iv = cipher.iv
        val combined = ByteArray(iv.size + ct.size)
        System.arraycopy(iv, 0, combined, 0, iv.size)
        System.arraycopy(ct, 0, combined, iv.size, ct.size)

        val tmp = File(context.noBackupFilesDir, "$SEALED_SECRET_FILE.tmp")
        tmp.outputStream().use { out ->
            out.write(combined)
            out.fd.sync()
        }
        check(tmp.renameTo(blobFile)) { "Atomic rename of hardware secret blob failed" }

        return UnsealedHardwareSecret(
            secret32 = fresh,
            wrappedBlobB64 = Base64.encodeToString(combined, Base64.NO_WRAP),
            isStrongBoxBacked = strongBox,
        )
    }

    /**
     * Prepare a `Cipher` bound to `BiometricPrompt.CryptoObject` so biometric verification is
     * cryptographically enforced by KeyMint (never a spoofable boolean callback!).
     */
    fun createConfidentialStepUpCipher(): Cipher {
        val stepKey = getOrCreateAesKey(CONF_STEPUP_ALIAS, requireBiometricAuth = true)
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.ENCRYPT_MODE, stepKey)
        return cipher
    }

    /**
     * Ensure non-exportable StrongBox/TEE `ECDSA P-256` signing key exists and return its DER SPKI public key.
     */
    fun ensureHardwareP256SigningKey(): ByteArray {
        val ks = openKeyStore()
        ks.getCertificate(DEVICE_SIGN_P256_ALIAS)?.publicKey?.encoded?.let { return it }

        fun genEc(useStrongBox: Boolean): ByteArray {
            val kpg = KeyPairGenerator.getInstance(KeyProperties.KEY_ALGORITHM_EC, ANDROID_KEYSTORE)
            val spec = KeyGenParameterSpec.Builder(
                DEVICE_SIGN_P256_ALIAS,
                KeyProperties.PURPOSE_SIGN or KeyProperties.PURPOSE_VERIFY
            )
                .setAlgorithmParameterSpec(ECGenParameterSpec("secp256r1"))
                .setDigests(KeyProperties.DIGEST_SHA256)
                .setUnlockedDeviceRequired(true)
                .setIsStrongBoxBacked(useStrongBox)
                .build()
            kpg.initialize(spec)
            return kpg.generateKeyPair().public.encoded
        }

        if (hasStrongBoxFeature) {
            try {
                return genEc(true)
            } catch (_: Exception) {
                // Fallback to TEE
            }
        }
        return genEc(false)
    }

    fun signWithHardwareP256Der(message: ByteArray): ByteArray {
        val ks = openKeyStore()
        val entry = ks.getEntry(DEVICE_SIGN_P256_ALIAS, null) as KeyStore.PrivateKeyEntry
        val sig = Signature.getInstance("SHA256withECDSA")
        sig.initSign(entry.privateKey)
        sig.update(message)
        return sig.sign()
    }

    fun isHardwareP256StrongBoxBacked(): Boolean {
        return try {
            val ks = openKeyStore()
            val entry = ks.getEntry(DEVICE_SIGN_P256_ALIAS, null) as? KeyStore.PrivateKeyEntry ?: return false
            val kf = KeyFactory.getInstance(entry.privateKey.algorithm, ANDROID_KEYSTORE)
            val info = kf.getKeySpec(entry.privateKey, KeyInfo::class.java)
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.S &&
                info.securityLevel == KeyProperties.SECURITY_LEVEL_STRONGBOX
        } catch (_: Exception) {
            false
        }
    }
}
