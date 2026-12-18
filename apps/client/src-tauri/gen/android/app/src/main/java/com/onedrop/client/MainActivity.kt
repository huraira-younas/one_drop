package com.onedrop.client

import android.content.Context
import android.content.Intent
import android.net.wifi.WifiManager
import android.os.Bundle
import android.view.View
import androidx.activity.enableEdgeToEdge
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat

class MainActivity : TauriActivity() {
  // Android drops incoming multicast unless an app holds this lock, and
  // finding devices (mDNS) is multicast.
  private var multicastLock: WifiManager.MulticastLock? = null

  override fun onCreate(savedInstanceState: Bundle?) {
    enableEdgeToEdge()
    super.onCreate(savedInstanceState)
    // Started by a share from another app; not a restore after rotation
    // and not a relaunch from Recents, which repeat the old intent.
    if (savedInstanceState == null &&
      (intent.flags and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY) == 0
    ) {
      Shares.offer(intent)
    }

    // Edge to edge, the page keeps its full height when the keyboard opens,
    // so a sheet at the bottom would sit under the keyboard. Make room for
    // it instead; the system bars still reach the page as safe-area insets.
    val content = findViewById<View>(android.R.id.content)
    ViewCompat.setOnApplyWindowInsetsListener(content) { view, insets ->
      val keyboard = insets.getInsets(WindowInsetsCompat.Type.ime()).bottom
      view.setPadding(0, 0, 0, keyboard)
      insets
    }

    val wifi = applicationContext.getSystemService(Context.WIFI_SERVICE) as WifiManager
    multicastLock = wifi.createMulticastLock("onedrop-discovery").apply {
      setReferenceCounted(false)
      acquire()
    }
  }

  override fun onNewIntent(intent: Intent) {
    super.onNewIntent(intent)
    Shares.offer(intent)
  }

  override fun onDestroy() {
    multicastLock?.release()
    multicastLock = null
    super.onDestroy()
  }
}
