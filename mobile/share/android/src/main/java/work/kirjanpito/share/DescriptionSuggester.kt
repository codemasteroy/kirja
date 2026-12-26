package work.kirjanpito.share

import com.google.mlkit.genai.common.DownloadCallback
import com.google.mlkit.genai.common.FeatureStatus
import com.google.mlkit.genai.prompt.Generation
import com.google.mlkit.genai.prompt.TextPart
import com.google.mlkit.genai.prompt.generateContentRequest
import com.google.mlkit.genai.prompt.java.GenerativeModelFutures
import java.util.concurrent.TimeUnit
import java.util.concurrent.TimeoutException
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Suggests a concise, consistent Finnish bookkeeping description ("selite") from recognized
 * receipt text using Android's OS-native on-device Gemini Nano (via AICore).
 *
 * When AICore reports `DOWNLOADABLE`, Kirja Kuitti asks the system AICore service over IPC to
 * provision the Prompt API feature (the app itself holds no network permissions). Once
 * provisioned (`AVAILABLE`), inference runs 100% offline on-device.
 */
internal object DescriptionSuggester {
    private const val STATUS_TIMEOUT_SECONDS = 5L
    private const val QUICK_DOWNLOAD_WAIT_SECONDS = 15L
    private const val BACKGROUND_DOWNLOAD_TIMEOUT_MINUTES = 15L
    private const val GENERATE_TIMEOUT_SECONDS = 20L
    private const val MAX_OUTPUT_TOKENS = 64

    private val downloadInProgress = AtomicBoolean(false)

    private fun buildPrompt(receiptText: String): String =
        """
        Tehtävä: Ehdota lyhyt ja johdonmukainen suomenkielinen kirjanpidon selite kuitin tekstistä.
        Säännöt:
        - Palauta pelkkä selite yhdellä rivillä, ilman lainausmerkkejä tai etuliitteitä.
        - Käytä normalisoitua kaupan/toimittajan nimeä (esim. "K-Market", "Neste", "Posti") tai muodossa "Kauppa — lyhyt kuvaus" (esim. "Clas Ohlson — toimistotarvikkeet", "Neste — polttoaine") vain kun ostoksen tarkoitus on selvä.
        - Jätä pois katuosoitteet, postinumerot, kaupungit, Y-tunnukset, päivämäärät, summat ja kuittinumerot, jotta saman kaupan kuitit saavat saman selitteen.
        - Jos kauppa tai ostos on epäselvä, vastaa tyhjällä merkkijonolla.

        Kuitin teksti:
        $receiptText
        """.trimIndent()

    fun suggest(receiptText: String): String? {
        if (receiptText.isBlank()) return null
        val model = try {
            Generation.getClient()
        } catch (_: Throwable) {
            return null
        }
        var keepModelOpenForDownload = false
        return try {
            val futures = GenerativeModelFutures.from(model)
            var status = futures.checkStatus().get(STATUS_TIMEOUT_SECONDS, TimeUnit.SECONDS)

            if (status == FeatureStatus.DOWNLOADABLE) {
                if (!downloadInProgress.compareAndSet(false, true)) {
                    return null
                }
                var downloadFuture: com.google.common.util.concurrent.ListenableFuture<Void>? = null
                try {
                    downloadFuture = futures.download(object : DownloadCallback {})
                    downloadFuture.get(QUICK_DOWNLOAD_WAIT_SECONDS, TimeUnit.SECONDS)
                    downloadInProgress.set(false)
                    status = futures.checkStatus().get(STATUS_TIMEOUT_SECONDS, TimeUnit.SECONDS)
                } catch (_: TimeoutException) {
                    // Large model still downloading in AICore; keep the client open until it completes.
                    val inFlight = downloadFuture
                    try {
                        Thread {
                            try {
                                inFlight?.get(BACKGROUND_DOWNLOAD_TIMEOUT_MINUTES, TimeUnit.MINUTES)
                            } catch (_: Throwable) {
                            } finally {
                                downloadInProgress.set(false)
                                runCatching { model.close() }
                            }
                        }.apply {
                            isDaemon = true
                            start()
                        }
                        keepModelOpenForDownload = true
                    } catch (e: Throwable) {
                        downloadInProgress.set(false)
                        throw e
                    }
                    return null
                } catch (e: Throwable) {
                    downloadInProgress.set(false)
                    throw e
                }
            }

            if (status != FeatureStatus.AVAILABLE) {
                return null
            }

            val request = generateContentRequest(TextPart(buildPrompt(receiptText))) {
                temperature = 0.0f
                candidateCount = 1
                maxOutputTokens = MAX_OUTPUT_TOKENS
            }
            val response = futures.generateContent(request).get(GENERATE_TIMEOUT_SECONDS, TimeUnit.SECONDS)
            response.candidates.firstOrNull()?.text?.trim()?.takeIf { it.isNotEmpty() }
        } catch (_: InterruptedException) {
            Thread.currentThread().interrupt()
            null
        } catch (_: Throwable) {
            null
        } finally {
            if (!keepModelOpenForDownload) {
                runCatching { model.close() }
            }
        }
    }
}
