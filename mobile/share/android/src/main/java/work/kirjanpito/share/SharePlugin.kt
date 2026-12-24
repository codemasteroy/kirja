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
import androidx.core.content.ContextCompat
import androidx.core.content.FileProvider
import app.tauri.annotation.ActivityCallback
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import java.io.File
import java.util.UUID

@InvokeArg
class ShareArgs {
    lateinit var paths: Array<String>
}

@TauriPlugin
class SharePlugin(private val activity: Activity) : Plugin(activity) {
    private var chosen = false

    /** The share sheet's result never says whether anything was shared, only this does. */
    private val onChosen = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            chosen = true
        }
    }

    @Command
    fun share(invoke: Invoke) {
        val args = invoke.parseArgs(ShareArgs::class.java)
        val uris = ArrayList<Uri>(args.paths.map {
            FileProvider.getUriForFile(activity, "${activity.packageName}.fileprovider", File(it))
        })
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
            chosen = false
            ContextCompat.registerReceiver(
                activity, onChosen, IntentFilter(chosenAction), ContextCompat.RECEIVER_NOT_EXPORTED
            )
            try {
                startActivityForResult(
                    invoke, Intent.createChooser(send, null, callback.intentSender), "shareClosed"
                )
            } catch (e: Exception) {
                activity.unregisterReceiver(onChosen)
                invoke.reject(e.message)
            }
        }
    }

    @ActivityCallback
    fun shareClosed(invoke: Invoke, result: ActivityResult) {
        // The broadcast can arrive just after the result.
        Handler(Looper.getMainLooper()).postDelayed({
            try {
                activity.unregisterReceiver(onChosen)
            } catch (_: IllegalArgumentException) {
                // Already unregistered.
            }
            invoke.resolve(JSObject().apply { put("completed", chosen) })
        }, 500)
    }
}
