package work.kirjanpito.share

import android.app.Activity
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.ClipData
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.content.pm.ResolveInfo
import android.graphics.Bitmap
import android.net.Uri
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.provider.MediaStore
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
import app.tauri.plugin.PluginManager
import org.json.JSONObject
import java.io.File
import java.io.FileOutputStream
import java.util.UUID
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean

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

@InvokeArg
class PrepareCameraPhotoArgs {
    lateinit var path: String
}

@TauriPlugin
class SharePlugin(private val activity: Activity) : Plugin(activity) {
    private val appContext: Context = activity.applicationContext
    private val mainHandler = Handler(Looper.getMainLooper())
    private var chosen = false
    private var activeReceiver: BroadcastReceiver? = null
    // The open camera. Used on the main thread only.
    private var activeCameraInvoke: Invoke? = null
    private var activeCameraFile: File? = null
    private var activeCameraUri: Uri? = null
    private val cameraInFlight = AtomicBoolean(false)

    private companion object {
        // Lives as long as the process: Tauri keeps this plugin when Android recreates the
        // activity, for example after a font size change.
        val backgroundExecutor: ExecutorService = Executors.newSingleThreadExecutor()
        // Separate, because reading a photo can take many seconds and the next one must not wait.
        val cameraExecutor: ExecutorService = Executors.newSingleThreadExecutor()
        const val CAMERA_DIR_NAME = "camera"
        const val CAMERA_URI_FLAGS =
            Intent.FLAG_GRANT_WRITE_URI_PERMISSION or Intent.FLAG_GRANT_READ_URI_PERMISSION
        const val MAX_FALLBACK_BYTES = 200L * 1024L * 1024L
    }

    private fun unregisterActiveReceiver() {
        val receiver = activeReceiver ?: return
        activeReceiver = null
        try {
            appContext.unregisterReceiver(receiver)
        } catch (_: IllegalArgumentException) {
            // Already unregistered.
        }
    }

    override fun onDestroy(activity: AppCompatActivity) {
        if (activity.isFinishing) {
            unregisterActiveReceiver()
            // The result goes to this activity, so none will come. The process may live on, and
            // the camera must open again in it. The photo, if any, is attached on the next start.
            if (PluginManager.activity === activity) {
                releaseCamera()?.reject("app closed while the camera was open")
            }
        }
        super.onDestroy(activity)
    }

    /** Forget the open camera without touching its photo. Returns the call that waits for it. */
    private fun releaseCamera(): Invoke? {
        val invoke = activeCameraInvoke ?: return null
        activeCameraUri?.let { uri ->
            try {
                appContext.revokeUriPermission(uri, CAMERA_URI_FLAGS)
            } catch (_: Exception) {
                // Best-effort cleanup.
            }
        }
        activeCameraInvoke = null
        activeCameraFile = null
        activeCameraUri = null
        cameraInFlight.set(false)
        return invoke
    }

    /**
     * Not in the cache, which Android empties when storage runs out: a capture may be the only
     * copy of a receipt. Rust deletes it once the receipt is stored (`mobile/src/camera.rs`).
     */
    private fun cameraDir(): File = File(appContext.filesDir, CAMERA_DIR_NAME).apply { mkdirs() }

    private fun queryCameraActivities(intent: Intent): List<ResolveInfo> =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            appContext.packageManager.queryIntentActivities(
                intent,
                PackageManager.ResolveInfoFlags.of(0),
            )
        } else {
            @Suppress("DEPRECATION")
            appContext.packageManager.queryIntentActivities(intent, 0)
        }

    @Command
    fun takePhoto(invoke: Invoke) {
        if (!cameraInFlight.compareAndSet(false, true)) {
            invoke.reject("camera already open")
            return
        }

        val dir = try {
            cameraDir()
        } catch (e: Exception) {
            cameraInFlight.set(false)
            invoke.reject(e.message ?: "unable to create camera directory")
            return
        }

        // Earlier captures stay: they are photos that could not be attached yet.
        val photoFile = File(dir, "capture_${UUID.randomUUID()}.jpg")
        try {
            photoFile.createNewFile()
        } catch (e: Exception) {
            photoFile.delete()
            cameraInFlight.set(false)
            invoke.reject(e.message ?: "unable to create temporary photo file")
            return
        }

        val photoUri = try {
            FileProvider.getUriForFile(appContext, "${appContext.packageName}.fileprovider", photoFile)
        } catch (e: Exception) {
            photoFile.delete()
            cameraInFlight.set(false)
            invoke.reject(e.message ?: "unable to create camera URI")
            return
        }

        val intent = Intent(MediaStore.ACTION_IMAGE_CAPTURE).apply {
            putExtra(MediaStore.EXTRA_OUTPUT, photoUri)
            addFlags(CAMERA_URI_FLAGS)
            // Explicit ClipData ensures URI grants propagate reliably on Samsung and other OEMs.
            clipData = ClipData.newRawUri("", photoUri)
        }

        val handlers = queryCameraActivities(intent)
        if (handlers.isEmpty()) {
            photoFile.delete()
            cameraInFlight.set(false)
            invoke.reject("no camera app available")
            return
        }

        // Explicitly grant URI permissions to every camera package that can handle the intent;
        // some Samsung One UI builds drop EXTRA_OUTPUT writes without this.
        for (info in handlers) {
            appContext.grantUriPermission(
                info.activityInfo.packageName,
                photoUri,
                CAMERA_URI_FLAGS,
            )
        }

        mainHandler.post {
            activeCameraInvoke = invoke
            activeCameraFile = photoFile
            activeCameraUri = photoUri
            try {
                startActivityForResult(invoke, intent, "cameraClosed")
            } catch (e: Exception) {
                releaseCamera()
                photoFile.delete()
                invoke.reject(e.message ?: "unable to launch camera")
            }
        }
    }

    @ActivityCallback
    fun cameraClosed(invoke: Invoke, result: ActivityResult) {
        val photoFile = activeCameraFile
        if (activeCameraInvoke !== invoke || photoFile == null) {
            // Already answered when the app was closed.
            return
        }
        releaseCamera()

        val resultCode = result.resultCode
        val resultData = result.data

        cameraExecutor.execute {
            if (resultCode != Activity.RESULT_OK) {
                photoFile.delete()
                invoke.resolve(JSObject().apply { put("captured", false) })
                return@execute
            }
            // Usually the camera has written to EXTRA_OUTPUT. Some OEM cameras return a URI or a
            // small bitmap instead.
            if (photoFile.length() == 0L) {
                try {
                    populateFallbackPhoto(photoFile, resultData)
                } catch (e: Throwable) {
                    photoFile.delete() // Only a partial copy: the camera itself wrote nothing here.
                    invoke.reject(e.message ?: "failed to read captured photo")
                    return@execute
                }
            }
            val captured = photoFile.length() > 0L
            if (!captured) photoFile.delete()
            invoke.resolve(JSObject().apply { put("captured", captured) })
        }
    }

    private fun populateFallbackPhoto(target: File, data: Intent?) {
        if (data == null) return
        val uri = data.data
        if (uri != null) {
            appContext.contentResolver.openInputStream(uri)?.use { input ->
                FileOutputStream(target).use { output ->
                    val buf = ByteArray(16 * 1024)
                    var total = 0L
                    while (true) {
                        val read = input.read(buf)
                        if (read < 0) break
                        total += read
                        if (total > MAX_FALLBACK_BYTES) {
                            throw IllegalArgumentException("camera photo too large")
                        }
                        output.write(buf, 0, read)
                    }
                }
            }
            return
        }

        val extras = data.extras ?: return
        val bitmap: Bitmap? = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            extras.getParcelable("data", Bitmap::class.java)
        } else {
            @Suppress("DEPRECATION")
            extras.getParcelable("data") as? Bitmap
        }
        if (bitmap != null) {
            try {
                FileOutputStream(target).use { output ->
                    bitmap.compress(Bitmap.CompressFormat.JPEG, 92, output)
                }
            } finally {
                bitmap.recycle()
            }
        }
    }

    @Command
    fun prepareCameraPhoto(invoke: Invoke) {
        val args = invoke.parseArgs(PrepareCameraPhotoArgs::class.java)
        val file = try {
            val cameraRoot = File(appContext.filesDir, CAMERA_DIR_NAME).canonicalFile
            val cameraRootPrefix = cameraRoot.path.trimEnd(File.separatorChar) + File.separator
            val candidate = File(args.path).canonicalFile
            if (!candidate.path.startsWith(cameraRootPrefix) || !candidate.isFile) {
                invoke.reject("invalid camera photo path")
                return
            }
            candidate
        } catch (_: Exception) {
            invoke.reject("invalid camera photo path")
            return
        }

        cameraExecutor.execute {
            try {
                val base64 = CameraPhoto.toBase64Jpeg(file)
                invoke.resolve(JSObject().apply { put("content", base64) })
            } catch (e: Throwable) {
                invoke.reject(e.message ?: "failed to prepare camera photo")
            }
        }
    }

    @Command
    fun readText(invoke: Invoke) {
        val args = invoke.parseArgs(ReadTextArgs::class.java)
        val file = try {
            val draftRoot = File(appContext.dataDir, "draft").canonicalFile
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
        backgroundExecutor.execute {
            try {
                val array = JSArray()
                for (piece in TextReader.readText(appContext, file)) {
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

        val shareRoot = File(appContext.cacheDir, "share").canonicalFile
        val shareRootPrefix = shareRoot.path.trimEnd(File.separatorChar) + File.separator
        val uris = ArrayList<Uri>(args.paths.size)
        for (rawPath in args.paths) {
            val file = File(rawPath).canonicalFile
            if (!file.path.startsWith(shareRootPrefix) || !file.isFile || !file.name.endsWith(".kuitti")) {
                invoke.reject("invalid share path")
                return
            }
            uris.add(FileProvider.getUriForFile(appContext, "${appContext.packageName}.fileprovider", file))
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
        val chosenAction = "${appContext.packageName}.SHARE_TARGET_CHOSEN.${UUID.randomUUID()}"
        // The system adds the chosen app to this intent, so it has to be mutable. It names
        // this app as the only receiver.
        var flags = PendingIntent.FLAG_UPDATE_CURRENT
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) flags = flags or PendingIntent.FLAG_MUTABLE
        val callback = PendingIntent.getBroadcast(
            appContext, 0, Intent(chosenAction).setPackage(appContext.packageName), flags
        )

        mainHandler.post {
            if (activeReceiver != null) {
                invoke.reject("share sheet already open")
                return@post
            }
            chosen = false
            val receiver = object : BroadcastReceiver() {
                override fun onReceive(context: Context, intent: Intent) {
                    chosen = true
                }
            }
            activeReceiver = receiver
            ContextCompat.registerReceiver(
                appContext, receiver, IntentFilter(chosenAction), ContextCompat.RECEIVER_NOT_EXPORTED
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
        mainHandler.postDelayed({
            unregisterActiveReceiver()
            invoke.resolve(JSObject().apply { put("completed", chosen) })
        }, 500)
    }
}
