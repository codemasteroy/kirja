package work.kirjanpito.share

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.ImageDecoder
import android.graphics.Matrix
import android.media.ExifInterface
import android.os.Build
import android.util.Base64
import androidx.annotation.RequiresApi
import java.io.ByteArrayOutputStream
import java.io.File
import kotlin.math.roundToInt

/**
 * Decodes a temporary camera capture into a bounded, upright JPEG without EXIF metadata so the
 * WebView can redraw and store it without hitting OOM or IPC size limits on high-megapixel phones.
 */
internal object CameraPhoto {
    const val MAX_SIDE = 2600
    private const val JPEG_QUALITY = 92

    fun toBase64Jpeg(file: File): String {
        // No upper limit: the photo is decoded from the file at its final size, and refusing a
        // large one from a 200 MP camera would lose the receipt.
        if (file.length() <= 0L) {
            throw IllegalArgumentException("camera photo is empty")
        }

        val bitmap = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            decodeWithImageDecoder(file)
        } else {
            decodeWithBitmapFactory(file)
        }

        var opaque: Bitmap? = null
        try {
            val toEncode = if (bitmap.hasAlpha()) {
                val flattened = Bitmap.createBitmap(bitmap.width, bitmap.height, Bitmap.Config.ARGB_8888)
                Canvas(flattened).apply {
                    drawColor(Color.WHITE)
                    drawBitmap(bitmap, 0f, 0f, null)
                }
                opaque = flattened
                flattened
            } else {
                bitmap
            }
            val out = ByteArrayOutputStream()
            if (!toEncode.compress(Bitmap.CompressFormat.JPEG, JPEG_QUALITY, out)) {
                throw IllegalStateException("failed to encode camera photo")
            }
            return Base64.encodeToString(out.toByteArray(), Base64.NO_WRAP)
        } finally {
            opaque?.recycle()
            bitmap.recycle()
        }
    }

    @RequiresApi(Build.VERSION_CODES.P)
    private fun decodeWithImageDecoder(file: File): Bitmap {
        val source = ImageDecoder.createSource(file)
        return ImageDecoder.decodeBitmap(source) { decoder, info, _ ->
            // Software bitmap so Bitmap.compress works reliably across all GPUs.
            decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
            // info.size already reflects EXIF orientation.
            val width = info.size.width
            val height = info.size.height
            val longest = maxOf(width, height)
            if (longest > MAX_SIDE) {
                val scale = MAX_SIDE.toDouble() / longest.toDouble()
                val targetW = (width * scale).roundToInt().coerceAtLeast(1)
                val targetH = (height * scale).roundToInt().coerceAtLeast(1)
                decoder.setTargetSize(targetW, targetH)
            }
        }
    }

    private fun decodeWithBitmapFactory(file: File): Bitmap {
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeFile(file.path, bounds)
        if (bounds.outWidth <= 0 || bounds.outHeight <= 0) {
            throw IllegalArgumentException("camera photo could not be decoded")
        }

        var sampleSize = 1
        val longest = maxOf(bounds.outWidth, bounds.outHeight)
        while (longest / (sampleSize * 2) >= MAX_SIDE) {
            sampleSize *= 2
        }

        val decodeOpts = BitmapFactory.Options().apply { inSampleSize = sampleSize }
        val decoded = BitmapFactory.decodeFile(file.path, decodeOpts)
            ?: throw IllegalArgumentException("camera photo could not be decoded")

        val matrix = Matrix()
        val scale = minOf(1f, MAX_SIDE.toFloat() / maxOf(decoded.width, decoded.height).toFloat())
        if (scale < 1f) {
            matrix.postScale(scale, scale)
        }
        applyExifOrientation(matrix, file)

        if (matrix.isIdentity) {
            return decoded
        }
        val transformed = Bitmap.createBitmap(decoded, 0, 0, decoded.width, decoded.height, matrix, true)
        if (transformed !== decoded) {
            decoded.recycle()
        }
        return transformed
    }

    private fun applyExifOrientation(matrix: Matrix, file: File) {
        val orientation = try {
            ExifInterface(file.path).getAttributeInt(
                ExifInterface.TAG_ORIENTATION,
                ExifInterface.ORIENTATION_NORMAL,
            )
        } catch (_: Exception) {
            ExifInterface.ORIENTATION_NORMAL
        }
        when (orientation) {
            ExifInterface.ORIENTATION_FLIP_HORIZONTAL -> matrix.postScale(-1f, 1f)
            ExifInterface.ORIENTATION_ROTATE_180 -> matrix.postRotate(180f)
            ExifInterface.ORIENTATION_FLIP_VERTICAL -> matrix.postScale(1f, -1f)
            ExifInterface.ORIENTATION_TRANSPOSE -> {
                matrix.postRotate(90f)
                matrix.postScale(-1f, 1f)
            }
            ExifInterface.ORIENTATION_ROTATE_90 -> matrix.postRotate(90f)
            ExifInterface.ORIENTATION_TRANSVERSE -> {
                matrix.postRotate(270f)
                matrix.postScale(-1f, 1f)
            }
            ExifInterface.ORIENTATION_ROTATE_270 -> matrix.postRotate(270f)
        }
    }
}
