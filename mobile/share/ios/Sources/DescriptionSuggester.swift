import Foundation

#if canImport(FoundationModels)
  import FoundationModels

  @available(iOS 26.0, *)
  @Generable
  private struct ReceiptDescriptionSuggestion {
    @Guide(
      description:
        "Lyhyt ja johdonmukainen suomenkielinen kirjanpidon selite (esim. kaupan nimi tai 'Kauppa — lyhyt kuvaus'), ilman katuosoitetta, postinumeroa, päivämäärää, summaa tai kuittinumeroa. Palauta nil jos kauppa tai ostos on epäselvä."
    )
    var description: String?
  }

  @available(iOS 26.0, *)
  private func suggestDescriptionOnDevice(from receiptText: String) async -> String? {
    // Strictly on-device SystemLanguageModel only; never cloud models.
    // The model refuses languages it does not support, and Finnish was not among them in iOS 27.3.
    let model = SystemLanguageModel.default
    guard model.availability == .available, model.supportsLocale(Locale(identifier: "fi_FI")) else {
      return nil
    }
    let instructions = """
      Ehdota lyhyt ja johdonmukainen suomenkielinen kirjanpidon selite kuitin tekstistä.
      Käytä normalisoitua kaupan/toimittajan nimeä (esim. "K-Market", "Neste", "Posti") tai \
      muodossa "Kauppa — lyhyt kuvaus" (esim. "Clas Ohlson — toimistotarvikkeet", \
      "Neste — polttoaine") vain kun ostoksen tarkoitus on selvä.
      Jätä pois katuosoitteet, postinumerot, kaupungit, Y-tunnukset, päivämäärät, summat ja \
      kuittinumerot, jotta saman kaupan kuitit saavat saman selitteen.
      Jos kauppa tai ostos on epäselvä, palauta nil.
      """
    let session = LanguageModelSession(model: model, instructions: instructions)
    // Use `sampling:` (introduced in iOS 26 SDK) so both Xcode 26 and Xcode 27 build cleanly.
    let options = GenerationOptions(sampling: .greedy, maximumResponseTokens: 60)
    do {
      let response = try await session.respond(
        to: "Kuitin teksti:\n\(receiptText)",
        generating: ReceiptDescriptionSuggestion.self,
        options: options
      )
      guard
        let raw = response.content.description?.trimmingCharacters(
          in: CharacterSet.whitespacesAndNewlines),
        !raw.isEmpty
      else {
        return nil
      }
      return raw
    } catch {
      return nil
    }
  }
#endif

/// Passes on only the first of several answers.
private actor FirstAnswer {
  private var continuation: CheckedContinuation<String?, Never>?

  init(_ continuation: CheckedContinuation<String?, Never>) {
    self.continuation = continuation
  }

  func give(_ answer: String?) {
    continuation?.resume(returning: answer)
    continuation = nil
  }
}

/// The result of `operation`, or `nil` if it takes longer than `seconds`. Not a task group, which
/// would still wait for an operation that ignores its cancellation.
func firstResult(
  within seconds: UInt64, of operation: @escaping @Sendable () async -> String?
) async -> String? {
  await withCheckedContinuation { continuation in
    let first = FirstAnswer(continuation)
    let work = Task { await first.give(await operation()) }
    Task {
      try? await Task.sleep(nanoseconds: seconds * 1_000_000_000)
      await first.give(nil)
      work.cancel()
    }
  }
}

/// Suggest a short Finnish bookkeeping description ("selite") from recognized receipt text
/// using Apple's on-device FoundationModels framework when available. Returns `nil` on older
/// iOS versions or when Apple Intelligence is unavailable.
func kirjaSuggestDescription(from receiptText: String) async -> String? {
  guard !receiptText.trimmingCharacters(in: CharacterSet.whitespacesAndNewlines).isEmpty else {
    return nil
  }
  #if canImport(FoundationModels)
    if #available(iOS 26.0, *) {
      return await firstResult(within: 10) {
        await suggestDescriptionOnDevice(from: receiptText)
      }
    }
  #endif
  return nil
}
