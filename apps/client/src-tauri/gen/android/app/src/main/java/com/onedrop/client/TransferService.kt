package com.onedrop.client

import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.net.wifi.WifiManager
import android.os.Build
import android.os.IBinder
import android.os.PowerManager
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat

/**
 * Runs while files are moving, with a notification, so Android does not
 * stop One Drop when it leaves the screen. It also keeps the CPU and Wi-Fi
 * awake for the transfer.
 */
class TransferService : Service() {
  private var wake: PowerManager.WakeLock? = null
  private var wifi: WifiManager.WifiLock? = null

  override fun onBind(intent: Intent?): IBinder? = null

  override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
    val manager = getSystemService(NotificationManager::class.java)
    if (Build.VERSION.SDK_INT >= 26) {
      manager.createNotificationChannel(
        NotificationChannel(CHANNEL, "Transfers", NotificationManager.IMPORTANCE_LOW).apply {
          description = "Shown while files are being sent or received"
        }
      )
    }
    val open = packageManager.getLaunchIntentForPackage(packageName)?.let {
      PendingIntent.getActivity(this, 0, it, PendingIntent.FLAG_IMMUTABLE)
    }
    val notification = NotificationCompat.Builder(this, CHANNEL)
      .setSmallIcon(R.drawable.ic_stat_drop)
      .setContentTitle("Moving files")
      .setContentText("One Drop keeps going while you use other apps.")
      .setContentIntent(open)
      .setOngoing(true)
      .setSilent(true)
      .build()
    val type = if (Build.VERSION.SDK_INT >= 29) ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC else 0
    try {
      ServiceCompat.startForeground(this, NOTIFICATION_ID, notification, type)
    } catch (e: Exception) {
      // Android 12 and later refuse from the background, and Android 15
      // and later once the day's time for data transfers is used up.
      stopSelf()
      return START_NOT_STICKY
    }

    if (wake == null) {
      wake = (getSystemService(Context.POWER_SERVICE) as PowerManager)
        .newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "onedrop:transfer")
        .apply { setReferenceCounted(false); acquire(WAKE_LIMIT_MS) }
    }
    if (wifi == null) {
      // High-performance locks do nothing from Android 14; low latency is
      // its successor (it works while One Drop is on screen).
      @Suppress("DEPRECATION")
      val mode = if (Build.VERSION.SDK_INT >= 34) {
        WifiManager.WIFI_MODE_FULL_LOW_LATENCY
      } else {
        WifiManager.WIFI_MODE_FULL_HIGH_PERF
      }
      wifi = (applicationContext.getSystemService(Context.WIFI_SERVICE) as WifiManager)
        .createWifiLock(mode, "onedrop:transfer")
        .apply { setReferenceCounted(false); acquire() }
    }
    return START_NOT_STICKY
  }

  // Android 15 and later end data transfers in the background after a
  // few hours; stop cleanly when told to.
  override fun onTimeout(startId: Int, fgsType: Int) {
    stopSelf()
  }

  override fun onDestroy() {
    wake?.takeIf { it.isHeld }?.release()
    wake = null
    wifi?.takeIf { it.isHeld }?.release()
    wifi = null
    super.onDestroy()
  }

  companion object {
    private const val CHANNEL = "transfers"
    private const val NOTIFICATION_ID = 1
    // A safety net in case the app dies without stopping the service.
    private const val WAKE_LIMIT_MS = 6L * 60 * 60 * 1000
  }
}
