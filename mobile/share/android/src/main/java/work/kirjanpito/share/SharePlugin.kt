package work.kirjanpito.share

import android.app.Activity
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.ClipData
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.net.Uri
import android.os.Build
import android.os.Handler
import android.os.Looper
import androidx.activity.result.ActivityResult
import androidx.appcompat.app.AppCompatActivity
import androidx.core.content.ContextCompat
import androidx.core.content.FileProvider
import app.tauri.annotation.ActivityCallback
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSArray
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import org.json.JSONObject
import java.io.File
import java.util.UUID
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors

@InvokeArg
class ShareArgs {
    lateinit var paths: Array<String>
}

@InvokeArg
class ReadTextArgs {
    lateinit var path: String
}

@InvokeArg
class SuggestDescriptionArgs {
    lateinit var text: String
}

@TauriPlugin
class SharePlugin(private val activity: Activity) : Plugin(activity) {
    private var chosen = false
    private var activeReceiver: BroadcastReceiver? = null

    private companion object {
        // Lives as long as the process: Tauri keeps this plugin when Android recreates the
        // activity, for example after a font size change.
        val backgroundExecutor: ExecutorService = Executors.newSingleThreadExecutor()
    }

    private fun unregisterActiveReceiver() {
        val receiver = activeReceiver ?: return
        activeReceiver = null
        try {
            activity.unregisterReceiver(receiver)
        } catch (_: IllegalArgumentException) {
            // Already unregistered.
        }
    }

    override fun onDestroy(activity: AppCompatActivity) {
        unregisterActiveReceiver()
        super.onDestroy(activity)
    }

    @Command
    fun readText(invoke: Invoke) {
        val args = invoke.parseArgs(ReadTextArgs::class.java)
        val file = try {
            val draftRoot = File(activity.dataDir, "draft").canonicalFile
            val draftRootPrefix = draftRoot.path.trimEnd(File.separatorChar) + File.separator
            val candidate = File(args.path).canonicalFile
            if (!candidate.path.startsWith(draftRootPrefix) || !candidate.isFile) {
                invoke.reject("invalid draft receipt path")
                return
            }
            candidate
        } catch (_: Exception) {
            invoke.reject("invalid draft receipt path")
            return
        }
        val context = activity.applicationContext
        backgroundExecutor.execute {
            try {
                val array = JSArray()
                for (piece in TextReader.readText(context, file)) {
                    array.put(piece.toJSObject())
                }
                invoke.resolve(JSObject().apply { put("pieces", array) })
            } catch (e: Throwable) {
                // Errors too, such as running out of memory: a failed reading must not close the app.
                invoke.reject(e.message ?: "text recognition failed")
            }
        }
    }

    @Command
    fun suggestDescription(invoke: Invoke) {
        val args = invoke.parseArgs(SuggestDescriptionArgs::class.java)
        val boundedText = args.text.take(4000)
        backgroundExecutor.execute {
            val description = DescriptionSuggester.suggest(boundedText)
            invoke.resolve(JSObject().apply { put("description", description ?: JSONObject.NULL) })
        }
    }

    @Command
    fun share(invoke: Invoke) {
        val args = invoke.parseArgs(ShareArgs::class.java)
        if (args.paths.isEmpty()) {
            invoke.reject("no files to share")
            return
        }

        val shareRoot = File(activity.cacheDir, "share").canonicalFile
        val shareRootPrefix = shareRoot.path.trimEnd(File.separatorChar) + File.separator
        val uris = ArrayList<Uri>(args.paths.size)
        for (rawPath in args.paths) {
            val file = File(rawPath).canonicalFile
            if (!file.path.startsWith(shareRootPrefix) || !file.isFile || !file.name.endsWith(".kuitti")) {
                invoke.reject("invalid share path")
                return
            }
            uris.add(FileProvider.getUriForFile(activity, "${activity.packageName}.fileprovider", file))
        }

        val send = if (uris.size == 1) {
            Intent(Intent.ACTION_SEND).putExtra(Intent.EXTRA_STREAM, uris[0])
        } else {
            Intent(Intent.ACTION_SEND_MULTIPLE).putParcelableArrayListExtra(Intent.EXTRA_STREAM, uris)
        }
        send.type = "application/octet-stream"
        send.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        // The read permission covers the ClipData, not the extras.
        send.clipData = ClipData.newRawUri("", uris[0]).apply {
            uris.drop(1).forEach { addItem(ClipData.Item(it)) }
        }

        // Different for each share, so that a late answer to an earlier one is not taken for this.
        val chosenAction = "${activity.packageName}.SHARE_TARGET_CHOSEN.${UUID.randomUUID()}"
        // The system adds the chosen app to this intent, so it has to be mutable. It names
        // this app as the only receiver.
        var flags = PendingIntent.FLAG_UPDATE_CURRENT
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) flags = flags or PendingIntent.FLAG_MUTABLE
        val callback = PendingIntent.getBroadcast(
            activity, 0, Intent(chosenAction).setPackage(activity.packageName), flags
        )

        activity.runOnUiThread {
            if (activeReceiver != null) {
                invoke.reject("share sheet already open")
                return@runOnUiThread
            }
            chosen = false
            val receiver = object : BroadcastReceiver() {
                override fun onReceive(context: Context, intent: Intent) {
                    chosen = true
                }
            }
            activeReceiver = receiver
            ContextCompat.registerReceiver(
                activity, receiver, IntentFilter(chosenAction), ContextCompat.RECEIVER_NOT_EXPORTED
            )
            try {
                startActivityForResult(
                    invoke, Intent.createChooser(send, null, callback.intentSender), "shareClosed"
                )
            } catch (e: Exception) {
                unregisterActiveReceiver()
                invoke.reject(e.message)
            }
        }
    }

    @ActivityCallback
    fun shareClosed(invoke: Invoke, result: ActivityResult) {
        // The broadcast can arrive just after the result.
        Handler(Looper.getMainLooper()).postDelayed({
            unregisterActiveReceiver()
            invoke.resolve(JSObject().apply { put("completed", chosen) })
        }, 500)
    }
}
