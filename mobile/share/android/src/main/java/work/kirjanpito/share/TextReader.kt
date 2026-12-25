package work.kirjanpito.share

import android.content.Context
import android.net.Uri
import app.tauri.plugin.JSObject
import com.google.android.gms.tasks.Tasks
import com.google.mlkit.vision.common.InputImage
import com.google.mlkit.vision.text.TextRecognition
import com.google.mlkit.vision.text.latin.TextRecognizerOptions
import java.io.File
import java.util.concurrent.TimeUnit
import kotlin.math.hypot

/** A piece of text and the middle of its left and right ends, in pixels from the top left. */
internal data class TextPiece(
    val text: String,
    val x: Int,
    val y: Int,
    val endX: Int,
    val endY: Int,
    val height: Int,
) {
    fun toJSObject(): JSObject = JSObject().apply {
        put("text", text)
        put("x", x)
        put("y", y)
        put("endX", endX)
        put("endY", endY)
        put("height", height)
    }
}

/**
 * Read the text of a receipt photo on the phone itself using bundled ML Kit Latin text
 * recognition. Nothing is sent anywhere and no network download is needed.
 */
internal object TextReader {
    private const val TIMEOUT_SECONDS = 30L

    fun readText(context: Context, file: File): List<TextPiece> {
        val image = InputImage.fromFilePath(context, Uri.fromFile(file))
        val recognizer = TextRecognition.getClient(TextRecognizerOptions.DEFAULT_OPTIONS)
        try {
            val visionText = Tasks.await(recognizer.process(image), TIMEOUT_SECONDS, TimeUnit.SECONDS)
            val pieces = ArrayList<TextPiece>()
            for (block in visionText.textBlocks) {
                for (line in block.lines) {
                    val text = line.text
                    if (text.isBlank()) continue
                    val corners = line.cornerPoints
                    if (corners != null && corners.size == 4) {
                        // ML Kit orders cornerPoints clockwise starting from top-left:
                        // [0]=topLeft, [1]=topRight, [2]=bottomRight, [3]=bottomLeft.
                        val tl = corners[0]
                        val tr = corners[1]
                        val br = corners[2]
                        val bl = corners[3]
                        val height = hypot(
                            (bl.x - tl.x).toDouble(),
                            (bl.y - tl.y).toDouble(),
                        ).toInt().coerceAtLeast(1)
                        pieces.add(
                            TextPiece(
                                text = text,
                                x = (tl.x + bl.x) / 2,
                                y = (tl.y + bl.y) / 2,
                                endX = (tr.x + br.x) / 2,
                                endY = (tr.y + br.y) / 2,
                                height = height,
                            ),
                        )
                    } else {
                        val box = line.boundingBox ?: continue
                        pieces.add(
                            TextPiece(
                                text = text,
                                x = box.left,
                                y = box.centerY(),
                                endX = box.right,
                                endY = box.centerY(),
                                height = box.height().coerceAtLeast(1),
                            ),
                        )
                    }
                }
            }
            return pieces
        } finally {
            recognizer.close()
        }
    }
}
