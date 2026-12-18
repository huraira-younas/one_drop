package com.onedrop.client

import android.Manifest
import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.provider.OpenableColumns
import android.webkit.MimeTypeMap
import androidx.activity.result.ActivityResult
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import androidx.core.content.FileProvider
import app.tauri.Logger
import app.tauri.annotation.ActivityCallback
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSArray
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import java.io.File

@InvokeArg
class OpenFileArgs {
  lateinit var path: String
}

@InvokeArg
class KeepArgs {
  var on: Boolean = false
}

/**
 * The Android parts the Rust side cannot do alone: reading files chosen in
 * the system file picker (they come as content:// links, not paths), and
 * opening received files in other apps.
 */
@TauriPlugin
class OneDropPlugin(private val activity: Activity) : Plugin(activity) {

  /** Shows the system file picker; answers with an open file descriptor and
   *  a display name for each chosen file. Rust takes over the descriptors. */
  @Command
  fun pickFiles(invoke: Invoke) {
    val intent = Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
      addCategory(Intent.CATEGORY_OPENABLE)
      type = "*/*"
      putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true)
    }
    try {
      startActivityForResult(invoke, intent, "filesPicked")
    } catch (e: ActivityNotFoundException) {
      invoke.reject("This phone has no file picker")
    }
  }

  @ActivityCallback
  fun filesPicked(invoke: Invoke, result: ActivityResult) {
    val data = result.data
    val uris = mutableListOf<Uri>()
    if (result.resultCode == Activity.RESULT_OK && data != null) {
      val clip = data.clipData
      if (clip != null) {
        for (i in 0 until clip.itemCount) uris.add(clip.getItemAt(i).uri)
      } else {
        data.data?.let { uris.add(it) }
      }
    }
    val ret = JSObject()
    ret.put("files", open(uris))
    invoke.resolve(ret)
  }

  /** Opens each file for reading; Rust takes over the descriptors. */
  private fun open(uris: List<Uri>): JSArray {
    val files = JSArray()
    for (uri in uris) {
      try {
        val pfd = activity.contentResolver.openFileDescriptor(uri, "r") ?: continue
        val file = JSObject()
        file.put("name", displayName(uri))
        file.put("fd", pfd.detachFd())
        files.put(file)
      } catch (e: Exception) {
        Logger.error("cannot open a file: ${e.message}")
      }
    }
    return files
  }

  // ---- sharing to One Drop from other apps ----

  private var sharedIntent: Intent? = null

  override fun onNewIntent(intent: Intent) {
    if (isShare(intent)) sharedIntent = intent
  }

  private fun isShare(intent: Intent?) =
    intent?.action == Intent.ACTION_SEND || intent?.action == Intent.ACTION_SEND_MULTIPLE

  /** What another app shared with One Drop, once: open files, or text. */
  @Command
  fun takeShared(invoke: Invoke) {
    val intent = sharedIntent ?: activity.intent.takeIf { isShare(it) }
    sharedIntent = null
    val ret = JSObject()
    if (intent != null) {
      // Never hand the same share over twice, even if the activity is made again.
      if (isShare(activity.intent)) activity.intent = Intent(Intent.ACTION_MAIN)
      val uris = mutableListOf<Uri>()
      val clip = intent.clipData
      if (clip != null) {
        for (i in 0 until clip.itemCount) clip.getItemAt(i).uri?.let { uris.add(it) }
      }
      if (uris.isEmpty()) {
        @Suppress("DEPRECATION")
        when (intent.action) {
          Intent.ACTION_SEND -> intent.getParcelableExtra<Uri>(Intent.EXTRA_STREAM)?.let { uris.add(it) }
          Intent.ACTION_SEND_MULTIPLE ->
            intent.getParcelableArrayListExtra<Uri>(Intent.EXTRA_STREAM)?.let { uris.addAll(it) }
        }
      }
      if (uris.isNotEmpty()) {
        ret.put("files", open(uris))
      } else {
        intent.getStringExtra(Intent.EXTRA_TEXT)?.let { ret.put("text", it) }
      }
    }
    invoke.resolve(ret)
  }

  private fun displayName(uri: Uri): String {
    try {
      activity.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)
        ?.use { c -> if (c.moveToFirst() && !c.isNull(0)) return c.getString(0) }
    } catch (e: Exception) {
      Logger.error("cannot read a file name: ${e.message}")
    }
    return uri.lastPathSegment?.substringAfterLast('/') ?: "file"
  }

  /** The shared Downloads folder. Android 11 and later let any app add
   *  files there; Rust checks that it really can. */
  @Command
  fun sharedDownloads(invoke: Invoke) {
    val ret = JSObject()
    @Suppress("DEPRECATION")
    ret.put("path", Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS).absolutePath)
    invoke.resolve(ret)
  }

  private var askedForNotifications = false

  /** Starts or stops the service that keeps transfers going. */
  @Command
  fun keepRunning(invoke: Invoke) {
    val args = invoke.parseArgs(KeepArgs::class.java)
    val service = Intent(activity, TransferService::class.java)
    try {
      if (args.on) {
        // Android 13 and later show the service's notification only with
        // this permission; the service runs either way. Ask once per run.
        if (Build.VERSION.SDK_INT >= 33 && !askedForNotifications &&
          ContextCompat.checkSelfPermission(activity, Manifest.permission.POST_NOTIFICATIONS) !=
          PackageManager.PERMISSION_GRANTED
        ) {
          askedForNotifications = true
          ActivityCompat.requestPermissions(activity, arrayOf(Manifest.permission.POST_NOTIFICATIONS), 1)
        }
        ContextCompat.startForegroundService(activity, service)
      } else {
        activity.stopService(service)
      }
      invoke.resolve()
    } catch (e: Exception) {
      // Android may refuse to start it while the app is in the background.
      invoke.reject(e.message ?: "Cannot keep the transfer running")
    }
  }

  /** Opens a received file in another app. */
  @Command
  fun openFile(invoke: Invoke) {
    val args = invoke.parseArgs(OpenFileArgs::class.java)
    try {
      val file = File(args.path)
      val uri = FileProvider.getUriForFile(activity, "${activity.packageName}.fileprovider", file)
      val type = MimeTypeMap.getSingleton().getMimeTypeFromExtension(file.extension.lowercase()) ?: "*/*"
      val view = Intent(Intent.ACTION_VIEW)
        .setDataAndType(uri, type)
        .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
      // Android asks which app to use when several can, and throws when
      // none can, so the user hears why nothing opened.
      activity.startActivity(view)
      invoke.resolve()
    } catch (e: ActivityNotFoundException) {
      invoke.reject("No app on this phone can open this file")
    } catch (e: Exception) {
      invoke.reject(e.message ?: "Cannot open this file")
    }
  }
}
