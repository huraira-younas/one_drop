package com.onedrop.client

import android.Manifest
import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.ContentResolver
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.provider.OpenableColumns
import android.system.Os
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
import java.util.concurrent.Executors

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
/**
 * Shares from other apps, kept apart from any one activity: the activity a
 * share reaches may be newer than the one this plugin was made with.
 * MainActivity hands them over.
 */
object Shares {
  private var pending: Intent? = null

  fun isShare(intent: Intent?) =
    intent?.action == Intent.ACTION_SEND || intent?.action == Intent.ACTION_SEND_MULTIPLE

  @Synchronized
  fun offer(intent: Intent?) {
    if (isShare(intent)) pending = intent
  }

  @Synchronized
  fun take(): Intent? = pending.also { pending = null }
}

@TauriPlugin
class OneDropPlugin(private val activity: Activity) : Plugin(activity) {

  /** Opening a file can wait on a cloud download; never on the UI thread. */
  private val io = Executors.newSingleThreadExecutor()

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
    io.execute {
      val ret = JSObject()
      ret.put("files", open(uris))
      invoke.resolve(ret)
    }
  }

  /** Opens each file for reading; Rust takes over the descriptors. Files in
   *  One Drop's own storage are refused: another app could share a link to
   *  them to get this phone's identity key or history sent away. */
  private fun open(uris: List<Uri>): JSArray {
    val files = JSArray()
    for (uri in uris) {
      try {
        if (!fromElsewhere(uri)) {
          Logger.error("refused a link into One Drop's own files")
          continue
        }
        val pfd = activity.contentResolver.openFileDescriptor(uri, "r") ?: continue
        if (inOwnStorage(pfd.fd)) {
          pfd.close()
          Logger.error("refused a file in One Drop's own storage")
          continue
        }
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

  /** Only content:// links, and none served by One Drop itself. */
  private fun fromElsewhere(uri: Uri): Boolean {
    if (uri.scheme != ContentResolver.SCHEME_CONTENT) return false
    val authority = uri.authority ?: return false
    return authority.split(';').none { it in ownAuthorities }
  }

  private val ownAuthorities: Set<String> by lazy {
    val own = mutableSetOf("${activity.packageName}.fileprovider")
    try {
      @Suppress("DEPRECATION")
      val info = activity.packageManager.getPackageInfo(activity.packageName, PackageManager.GET_PROVIDERS)
      info.providers?.forEach { p -> p.authority?.split(';')?.let { own.addAll(it) } }
    } catch (e: Exception) {
      Logger.error("cannot list own providers: ${e.message}")
    }
    own
  }

  /** Whether an open file lives in this app's private storage. Fails closed. */
  private fun inOwnStorage(fd: Int): Boolean {
    val path = try {
      Os.readlink("/proc/self/fd/$fd")
    } catch (e: Exception) {
      return true
    }
    val pkg = activity.packageName
    return path.startsWith("/data/") && (path.contains("/$pkg/") || path.endsWith("/$pkg"))
  }

  // ---- sharing to One Drop from other apps ----

  /** What another app shared with One Drop, once: open files, or text. */
  @Command
  fun takeShared(invoke: Invoke) {
    val intent = Shares.take()
    if (intent == null) {
      invoke.resolve(JSObject())
      return
    }
    io.execute {
      val ret = JSObject()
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
      invoke.resolve(ret)
    }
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

  /** The shared Downloads folder, where Android 11 and later let any app
   *  add files (Rust checks that it really can), and this app's own
   *  Downloads folder on shared storage, for older Android versions. */
  @Command
  fun sharedDownloads(invoke: Invoke) {
    val ret = JSObject()
    @Suppress("DEPRECATION")
    ret.put("path", Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS).absolutePath)
    activity.getExternalFilesDir(Environment.DIRECTORY_DOWNLOADS)?.let { ret.put("fallback", it.absolutePath) }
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

  /** Back on the first page: leaves the app, as Android itself does. */
  @Command
  fun leave(invoke: Invoke) {
    activity.runOnUiThread { activity.moveTaskToBack(true) }
    invoke.resolve()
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
    } catch (e: IllegalArgumentException) {
      // Outside the folders other apps may be given files from.
      invoke.reject("Other apps cannot open files in this folder")
    } catch (e: Exception) {
      invoke.reject(e.message ?: "Cannot open this file")
    }
  }
}
