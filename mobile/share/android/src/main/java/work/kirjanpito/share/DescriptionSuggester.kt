package work.kirjanpito.share

import com.google.mlkit.genai.common.FeatureStatus
import com.google.mlkit.genai.prompt.Generation
import com.google.mlkit.genai.prompt.TextPart
import com.google.mlkit.genai.prompt.generateContentRequest
import com.google.mlkit.genai.prompt.java.GenerativeModelFutures
import java.util.concurrent.TimeUnit

/**
 * Suggests a concise, consistent Finnish bookkeeping description ("selite") from recognized
 * receipt text using Android's OS-native on-device Gemini Nano (via AICore) when already
 * available on the device. Never triggers a network download and falls back gracefully to null
 * on unsupported devices or when AICore is busy.
 */
internal object DescriptionSuggester {
    private const val STATUS_TIMEOUT_SECONDS = 5L
    private const val GENERATE_TIMEOUT_SECONDS = 10L
    private const val MAX_OUTPUT_TOKENS = 64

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
        return try {
            val futures = GenerativeModelFutures.from(model)
            // Offline-only: use AICore only when Gemini Nano is already provisioned on-device.
            val status = futures.checkStatus().get(STATUS_TIMEOUT_SECONDS, TimeUnit.SECONDS)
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
            runCatching { model.close() }
        }
    }
}
