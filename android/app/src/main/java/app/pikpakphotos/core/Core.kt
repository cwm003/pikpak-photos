package app.pikpakphotos.core

import android.content.Context
import app.pikpakphotos.data.CredentialStore
import java.io.File
import java.util.TimeZone
import java.util.UUID
import uniffi.pikpak_core.AccountConfig
import uniffi.pikpak_core.Engine

/** Process-wide handle to the Rust engine. */
object Core {
    @Volatile private var engine: Engine? = null

    fun init(context: Context): Engine = engine ?: synchronized(this) {
        engine ?: create(context.applicationContext).also { engine = it }
    }

    val get: Engine get() = engine ?: error("Core.init not called")

    private fun create(ctx: Context): Engine {
        val prefs = ctx.getSharedPreferences("core", Context.MODE_PRIVATE)
        val deviceId = prefs.getString("device_id", null) ?: ("android-" + UUID.randomUUID().toString().take(8)).also {
            prefs.edit().putString("device_id", it).apply()
        }
        val dir = File(ctx.filesDir, "core").apply { mkdirs() }
        val engine = Engine(dir.absolutePath, deviceId, tzOffsetSeconds(), AndroidPlatform(ctx))
        engine.setCacheDir(File(ctx.cacheDir, "core").absolutePath)
        CredentialStore(ctx).load()?.let { engine.configureAccount(it) }
        return engine
    }

    fun tzOffsetSeconds(): Int = TimeZone.getDefault().getOffset(System.currentTimeMillis()) / 1000

    fun signIn(ctx: Context, account: AccountConfig) {
        get.configureAccount(account)
        CredentialStore(ctx).save(account)
    }

    fun signOut(ctx: Context) {
        get.signOut()
        CredentialStore(ctx).clear()
    }
}
