package com.onedrop.client

import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.Intent
import android.net.Uri
import android.os.Environment
import android.provider.OpenableColumns
import android.webkit.MimeTypeMap
import androidx.activity.result.ActivityResult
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
    val files = JSArray()
    val data = result.data
    if (result.resultCode == Activity.RESULT_OK && data != null) {
      val uris = mutableListOf<Uri>()
      val clip = data.clipData
      if (clip != null) {
        for (i in 0 until clip.itemCount) uris.add(clip.getItemAt(i).uri)
      } else {
        data.data?.let { uris.add(it) }
      }
      for (uri in uris) {
        try {
          val pfd = activity.contentResolver.openFileDescriptor(uri, "r") ?: continue
          val file = JSObject()
          file.put("name", displayName(uri))
          file.put("fd", pfd.detachFd())
          files.put(file)
        } catch (e: Exception) {
          Logger.error("cannot open a picked file: ${e.message}")
        }
      }
    }
    val ret = JSObject()
    ret.put("files", files)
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
