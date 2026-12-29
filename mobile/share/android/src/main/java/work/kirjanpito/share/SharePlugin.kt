package work.kirjanpito.share

import android.app.Activity
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.ClipData
import android.content.ContentResolver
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
import android.view.inputmethod.InputMethodManager
import androidx.activity.result.ActivityResult
import androidx.activity.result.ActivityResultLauncher
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AppCompatActivity
import androidx.core.content.ContextCompat
import androidx.core.content.FileProvider
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import androidx.lifecycle.Lifecycle
import app.tauri.annotation.ActivityCallback
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSArray
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import app.tauri.plugin.PluginManager
import com.google.android.play.core.review.ReviewInfo
import com.google.android.play.core.review.ReviewManager
import com.google.android.play.core.review.ReviewManagerFactory
import org.json.JSONObject
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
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
    private var chosen = false
    private var activeReceiver: BroadcastReceiver? = null

    companion object {
        // Lives as long as the process: Tauri keeps this plugin when Android recreates the
        // activity, for example after a font size change.
        private val backgroundExecutor: ExecutorService = Executors.newSingleThreadExecutor()
        // Separate, because reading a photo can take many seconds and the next one must not wait.
        private val cameraExecutor: ExecutorService = Executors.newSingleThreadExecutor()
        private val mainHandler = Handler(Looper.getMainLooper())

        private const val CAMERA_DIR_NAME = "camera"
        private const val CAMERA_PREFS = "kirja_camera"
        private const val KEY_ACTIVE_CAPTURE = "active_capture"
        private const val CAMERA_URI_FLAGS =
            Intent.FLAG_GRANT_WRITE_URI_PERMISSION or Intent.FLAG_GRANT_READ_URI_PERMISSION
        private const val REVIEW_DELAY_MS = 2000L
        private const val REVIEW_DEADLINE_MS = 30_000L
        private const val MAX_FALLBACK_BYTES = 200L * 1024L * 1024L

        // Main-thread state for the dedicated camera launcher registered in MainActivity.onCreate.
        private val cameraLaunchers: LinkedHashMap<AppCompatActivity, ActivityResultLauncher<Intent>> =
            LinkedHashMap()
        private var activeCameraInvoke: Invoke? = null
        private var activeCameraFile: File? = null
        private var activeCameraUri: Uri? = null
        private val cameraBusy = AtomicBoolean(false)

        /**
         * Register a dedicated camera result launcher unconditionally during Activity creation so
         * Android's ActivityResultRegistry can deliver results even after host-process death.
         */
        @JvmStatic
        fun registerCameraLauncher(activity: AppCompatActivity) {
            val appContext = activity.applicationContext
            cameraLaunchers[activity] = activity.registerForActivityResult(
                ActivityResultContracts.StartActivityForResult(),
            ) { result ->
                handleCameraResult(appContext, result)
            }
        }

        private fun cameraDir(context: Context): File =
            File(context.filesDir, CAMERA_DIR_NAME).apply { mkdirs() }

        private fun isValidCaptureFilename(name: String): Boolean {
            if (!name.startsWith("capture_") || !name.endsWith(".jpg")) return false
            val middle = name.removePrefix("capture_").removeSuffix(".jpg")
            return middle.isNotEmpty() &&
                middle.length <= 64 &&
                middle.all { it in '0'..'9' || it in 'a'..'f' || it in 'A'..'F' || it == '-' }
        }

        private fun persistActiveCapture(context: Context, filename: String) {
            // commit() synchronously so the capture identity is on disk before the camera opens.
            val saved = context.getSharedPreferences(CAMERA_PREFS, Context.MODE_PRIVATE)
                .edit()
                .putString(KEY_ACTIVE_CAPTURE, filename)
                .commit()
            if (!saved) {
                throw IOException("unable to persist active camera capture")
            }
        }

        private fun takePersistedActiveCapture(context: Context): String? {
            val prefs = context.getSharedPreferences(CAMERA_PREFS, Context.MODE_PRIVATE)
            val saved = prefs.getString(KEY_ACTIVE_CAPTURE, null)
            if (saved != null) {
                prefs.edit().remove(KEY_ACTIVE_CAPTURE).apply()
            }
            return saved?.takeIf(::isValidCaptureFilename)
        }

        private fun clearPersistedActiveCaptureIfMatches(context: Context, filename: String) {
            val prefs = context.getSharedPreferences(CAMERA_PREFS, Context.MODE_PRIVATE)
            if (prefs.getString(KEY_ACTIVE_CAPTURE, null) == filename) {
                prefs.edit().remove(KEY_ACTIVE_CAPTURE).apply()
            }
        }

        private fun revokeCaptureUri(context: Context, uri: Uri?) {
            if (uri == null) return
            try {
                context.revokeUriPermission(uri, CAMERA_URI_FLAGS)
            } catch (_: Exception) {
                // Best-effort cleanup.
            }
        }

        private fun clearInMemoryCamera(): Triple<Invoke?, File?, Uri?> {
            val state = Triple(activeCameraInvoke, activeCameraFile, activeCameraUri)
            activeCameraInvoke = null
            activeCameraFile = null
            activeCameraUri = null
            return state
        }

        private fun handleCameraResult(context: Context, result: ActivityResult) {
            val (invoke, inMemoryFile, inMemoryUri) = clearInMemoryCamera()
            val persistedName = takePersistedActiveCapture(context)
            val photoFile = inMemoryFile ?: persistedName?.let { File(cameraDir(context), it) }
            val photoUri = inMemoryUri ?: photoFile?.let { file ->
                try {
                    FileProvider.getUriForFile(context, "${context.packageName}.fileprovider", file)
                } catch (_: Exception) {
                    null
                }
            }
            revokeCaptureUri(context, photoUri)

            if (photoFile == null) {
                cameraBusy.set(false)
                invoke?.resolve(JSObject().apply { put("captured", false) })
                return
            }

            // Keep cameraBusy true until fallback copy (if any) finishes so startup recovery waits
            // instead of skipping a file that is still being copied from result.data.
            cameraBusy.set(true)
            val resultCode = result.resultCode
            val resultData = result.data

            cameraExecutor.execute {
                try {
                    if (resultCode != Activity.RESULT_OK) {
                        // A camera can write the photo and then crash returning RESULT_CANCELED.
                        // Delete only an empty placeholder; keep any nonempty photo for recovery.
                        val hasPhoto = photoFile.isFile && photoFile.length() > 0L
                        if (!hasPhoto) {
                            photoFile.delete()
                        }
                        invoke?.resolve(JSObject().apply { put("captured", hasPhoto) })
                        return@execute
                    }

                    // Usually the camera has written to EXTRA_OUTPUT. Some OEM cameras return a
                    // URI or a small bitmap instead.
                    if (!photoFile.isFile || photoFile.length() == 0L) {
                        populateFallbackPhoto(context, photoFile, resultData)
                    }

                    val captured = photoFile.isFile && photoFile.length() > 0L
                    if (!captured) {
                        photoFile.delete()
                    }
                    invoke?.resolve(JSObject().apply { put("captured", captured) })
                } catch (e: Throwable) {
                    if (!photoFile.isFile || photoFile.length() == 0L) {
                        photoFile.delete()
                    }
                    invoke?.reject(e.message ?: "failed to read captured photo")
                } finally {
                    cameraBusy.set(false)
                }
            }
        }

        private fun populateFallbackPhoto(context: Context, target: File, data: Intent?) {
            if (data == null) return
            val tmp = File(target.parentFile ?: cameraDir(context), "${target.name}.tmp")
            try {
                val uri = data.data
                if (uri != null) {
                    // Only read content:// URIs from external providers, never file:// or our own
                    // FileProvider paths.
                    if (uri.scheme != ContentResolver.SCHEME_CONTENT ||
                        uri.authority == "${context.packageName}.fileprovider"
                    ) {
                        return
                    }
                    var wrote = false
                    context.contentResolver.openInputStream(uri)?.use { input ->
                        FileOutputStream(tmp).use { output ->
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
                            output.fd.sync()
                            wrote = total > 0L
                        }
                    }
                    if (wrote && !tmp.renameTo(target)) {
                        tmp.copyTo(target, overwrite = true)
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
                        FileOutputStream(tmp).use { output ->
                            if (!bitmap.compress(Bitmap.CompressFormat.JPEG, 92, output)) {
                                throw IllegalStateException("failed to compress fallback bitmap")
                            }
                            output.fd.sync()
                        }
                        if (!tmp.renameTo(target)) {
                            tmp.copyTo(target, overwrite = true)
                        }
                    } finally {
                        bitmap.recycle()
                    }
                }
            } finally {
                tmp.delete()
            }
        }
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
        cameraLaunchers.remove(activity)
        if (activity.isFinishing) {
            unregisterActiveReceiver()
            // The result goes to this activity, so none will come. The process may live on, and
            // the camera must open again in it. The photo, if any, is attached on the next start.
            if (PluginManager.activity === activity) {
                val (invoke, _, uri) = clearInMemoryCamera()
                revokeCaptureUri(appContext, uri)
                if (invoke != null) {
                    cameraBusy.set(false)
                    invoke.reject("app closed while the camera was open")
                }
            }
        }
        super.onDestroy(activity)
    }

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
    fun isCameraBusy(invoke: Invoke) {
        invoke.resolve(JSObject().apply { put("busy", cameraBusy.get()) })
    }

    @Command
    fun takePhoto(invoke: Invoke) {
        if (!cameraBusy.compareAndSet(false, true)) {
            invoke.reject("camera already open")
            return
        }

        val dir = try {
            cameraDir(appContext)
        } catch (e: Exception) {
            cameraBusy.set(false)
            invoke.reject(e.message ?: "unable to create camera directory")
            return
        }

        // Earlier captures stay: they are photos that could not be attached yet.
        val photoFile = File(dir, "capture_${UUID.randomUUID()}.jpg")
        try {
            photoFile.createNewFile()
        } catch (e: Exception) {
            photoFile.delete()
            cameraBusy.set(false)
            invoke.reject(e.message ?: "unable to create temporary photo file")
            return
        }

        val photoUri = try {
            FileProvider.getUriForFile(appContext, "${appContext.packageName}.fileprovider", photoFile)
        } catch (e: Exception) {
            photoFile.delete()
            cameraBusy.set(false)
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
            cameraBusy.set(false)
            invoke.reject("no camera app available")
            return
        }

        // Explicitly grant URI permissions to every camera package that can handle the intent;
        // some Samsung One UI builds drop EXTRA_OUTPUT writes without this. Unwind any grants
        // already issued if setup fails midway.
        try {
            for (info in handlers) {
                appContext.grantUriPermission(
                    info.activityInfo.packageName,
                    photoUri,
                    CAMERA_URI_FLAGS,
                )
            }
            persistActiveCapture(appContext, photoFile.name)
        } catch (e: Exception) {
            revokeCaptureUri(appContext, photoUri)
            clearPersistedActiveCaptureIfMatches(appContext, photoFile.name)
            photoFile.delete()
            cameraBusy.set(false)
            invoke.reject(e.message ?: "unable to prepare camera launch")
            return
        }

        mainHandler.post {
            val launcher = PluginManager.activity?.let { cameraLaunchers[it] }
                ?: cameraLaunchers.values.lastOrNull()
            if (launcher == null) {
                revokeCaptureUri(appContext, photoUri)
                clearPersistedActiveCaptureIfMatches(appContext, photoFile.name)
                photoFile.delete()
                cameraBusy.set(false)
                invoke.reject("camera launcher unavailable")
                return@post
            }
            activeCameraInvoke = invoke
            activeCameraFile = photoFile
            activeCameraUri = photoUri
            try {
                launcher.launch(intent)
            } catch (e: Exception) {
                clearInMemoryCamera()
                revokeCaptureUri(appContext, photoUri)
                clearPersistedActiveCaptureIfMatches(appContext, photoFile.name)
                photoFile.delete()
                cameraBusy.set(false)
                invoke.reject(e.message ?: "unable to launch camera")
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
        val finish = Runnable {
            unregisterActiveReceiver()
            invoke.resolve(JSObject().apply { put("completed", chosen) })
        }
        // The broadcast can arrive after the result, on a slow phone clearly after it. Missing it
        // would tell that nothing was shared, and the package could be changed.
        mainHandler.postDelayed({
            if (chosen) finish.run() else mainHandler.postDelayed(finish, 1500)
        }, 500)
    }

    /**
     * Ask Google Play to show its rating dialog. Resolves whether it was asked. Google Play
     * decides whether the dialog appears and does not tell.
     */
    @Command
    fun requestReview(invoke: Invoke) {
        // Everything here runs on the main thread.
        var answered = false
        val answer = { asked: Boolean ->
            if (!answered) {
                answered = true
                invoke.resolve(JSObject().apply { put("asked", asked) })
            }
        }
        mainHandler.postDelayed({
            try {
                val manager = ReviewManagerFactory.create(appContext)
                manager.requestReviewFlow().addOnCompleteListener { request ->
                    if (!answered) {
                        answer(request.isSuccessful && showReview(manager, request.result))
                    }
                }
            } catch (_: Exception) {
                // The user did not ask for the dialog, so its absence is no error.
                answer(false)
            }
        }, REVIEW_DELAY_MS)
        // Google Play may never answer.
        mainHandler.postDelayed({ answer(false) }, REVIEW_DEADLINE_MS)
    }

    private fun showReview(manager: ReviewManager, info: ReviewInfo): Boolean {
        // Not over another app, the camera or a share sheet opened meanwhile, or while the user
        // is typing.
        val current = PluginManager.activity ?: return false
        if (!current.lifecycle.currentState.isAtLeast(Lifecycle.State.RESUMED)) return false
        // On a split screen the app can be resumed while another one is used.
        if (!current.hasWindowFocus()) return false
        val insets = ViewCompat.getRootWindowInsets(current.window.decorView)
        if (insets?.isVisible(WindowInsetsCompat.Type.ime()) == true) return false
        // With an external keyboard, a text field can have the focus without the one on the screen.
        val input = current.getSystemService(Context.INPUT_METHOD_SERVICE) as InputMethodManager
        if (input.isAcceptingText) return false
        return try {
            // Counts as asked even if it fails later: asking too rarely is better than too often.
            manager.launchReviewFlow(current, info)
            true
        } catch (_: Exception) {
            false
        }
    }
}
