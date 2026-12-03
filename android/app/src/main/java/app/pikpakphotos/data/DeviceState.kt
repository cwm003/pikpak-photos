package app.pikpakphotos.data

import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.os.BatteryManager
import android.os.PowerManager
import uniffi.pikpak_core.DeviceConditions

object DeviceState {
    fun conditions(ctx: Context): DeviceConditions {
        val cm = ctx.getSystemService(ConnectivityManager::class.java)
        val caps = cm.getNetworkCapabilities(cm.activeNetwork)
        val unmetered = caps?.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED) == true &&
            caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
        val battery = ctx.registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED))
        val status = battery?.getIntExtra(BatteryManager.EXTRA_STATUS, -1) ?: -1
        val charging = status == BatteryManager.BATTERY_STATUS_CHARGING || status == BatteryManager.BATTERY_STATUS_FULL
        val level = battery?.let {
            val l = it.getIntExtra(BatteryManager.EXTRA_LEVEL, -1)
            val s = it.getIntExtra(BatteryManager.EXTRA_SCALE, 100)
            if (l >= 0) l * 100 / s else 100
        } ?: 100
        val lowPower = ctx.getSystemService(PowerManager::class.java).isPowerSaveMode
        return DeviceConditions(
            onWifi = unmetered,
            charging = charging,
            batteryPercent = level.coerceIn(0, 100).toUByte(),
            lowPowerMode = lowPower,
        )
    }
}
