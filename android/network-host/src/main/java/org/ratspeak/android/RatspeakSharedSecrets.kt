package org.ratspeak.android

import android.app.Application
import android.content.ComponentName
import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/**
 * RPC keys encrypted by a non-exportable, app-owned Android Keystore key.
 * Only the network service's process opens them: its preferences file is not
 * safe to share across processes, so any other caller fails loudly.
 */
object RatspeakSharedSecrets {
    private const val ALIAS = "ratspeak.shared-instance.v1"
    private const val PREFS = "shared_instance_credentials"

    @Synchronized
    private fun key(create: Boolean): SecretKey {
        val store = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        (store.getKey(ALIAS, null) as? SecretKey)?.let { return it }
        check(create) { "Credential encryption key unavailable" }
        return KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore").apply {
            init(KeyGenParameterSpec.Builder(ALIAS, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                .setKeySize(256)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setRandomizedEncryptionRequired(true)
                .build())
        }.generateKey()
    }

    @JvmStatic
    fun write(context: Context, id: String, secret: ByteArray) {
        requireServiceProcess(context)
        writeSealed(context, id, secret)
    }

    @JvmStatic
    fun read(context: Context, id: String): ByteArray {
        requireServiceProcess(context)
        return readSealed(context, id)
    }

    @JvmStatic
    fun delete(context: Context, id: String) {
        requireServiceProcess(context)
        deleteSealed(context, id)
    }

    private fun requireServiceProcess(context: Context) {
        val service = context.packageManager
            .getServiceInfo(ComponentName(context, RatspeakService::class.java), 0)
        check(Application.getProcessName() == service.processName) {
            "Shared-instance credentials open only in the network service's process"
        }
    }

    @Synchronized
    internal fun writeSealed(context: Context, id: String, secret: ByteArray) {
        installSealed(context, id, seal(id, secret))
    }

    /** `secret` under this package's key, bound to `id`; zeroes `secret`. */
    @Synchronized
    internal fun seal(id: String, secret: ByteArray): String {
        try {
            require(secret.size in 1..1024)
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(Cipher.ENCRYPT_MODE, key(true))
            cipher.updateAAD(id.toByteArray(Charsets.UTF_8))
            return Base64.encodeToString(cipher.iv + cipher.doFinal(secret), Base64.NO_WRAP)
        } finally {
            secret.fill(0)
        }
    }

    /** Stores what [seal] made, e.g. credentials moved from Ratspeak. */
    @Synchronized
    // KTX edit returns Unit; credential admission requires commit's Boolean result.
    @Suppress("UseKtx")
    internal fun installSealed(context: Context, id: String, sealed: String) {
        require(sealed.length <= 2048)
        check(context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().putString(id, sealed).commit())
    }

    @Synchronized
    internal fun readSealed(context: Context, id: String): ByteArray {
        val encoded = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getString(id, null)
            ?: error("Credential unavailable")
        require(encoded.length <= 2048)
        val sealed = Base64.decode(encoded, Base64.NO_WRAP)
        require(sealed.size in 29..1052)
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.DECRYPT_MODE, key(false), GCMParameterSpec(128, sealed.copyOfRange(0, 12)))
        cipher.updateAAD(id.toByteArray(Charsets.UTF_8))
        return cipher.doFinal(sealed, 12, sealed.size - 12)
    }

    @Synchronized
    // Deletion must report persistence failure, which KTX edit would discard.
    @Suppress("UseKtx")
    internal fun deleteSealed(context: Context, id: String) {
        check(context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().remove(id).commit())
    }
}
