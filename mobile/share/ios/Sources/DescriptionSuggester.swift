import Foundation
import os

#if canImport(FoundationModels)
  import FoundationModels

  /// The seller and the purchase are asked separately. Asked for "Kauppa — lyhyt kuvaus", the model
  /// repeated the word "Kauppa" or left the seller out.
  @available(iOS 26.0, *)
  @Generable
  private struct ReceiptSuggestion {
    @Guide(
      description:
        "Myyjän nimi lyhyesti, kuten se on kuitissa, ilman yhtiömuotoa, paikkakuntaa ja osoitetta. nil, jos nimeä ei ole kuitissa."
    )
    var seller: String?
    @Guide(
      description:
        "Mitä ostettiin, yhdellä tai kahdella yleisellä suomen sanalla, esim. elintarvikkeet, polttoaine, työkalut, toimistotarvikkeet, majoitus. nil, jos ei selviä."
    )
    var purchase: String?
  }

  @available(iOS 26.0, *)
  private func suggestDescriptionOnDevice(from receiptText: String) async -> String? {
    // Strictly on-device SystemLanguageModel only; never cloud models.
    // Don't ask `supportsLocale` for Finnish: in iOS 27.4 it says no, but the model answers.
    let model = SystemLanguageModel.default
    guard model.availability == .available else { return nil }
    let instructions = """
      Saat kuitin tekstin, joka on luettu valokuvasta. Kerro kirjanpitoa varten, kuka myi ja mitä \
      ostettiin.
      Myyjän nimi on yleensä kuitin alussa. Käytä liikkeen nimeä, esim. "Prisma", ei sen omistavan \
      yhtiön nimeä.
      Älä keksi nimeä: jos sitä ei ole kuitissa, jätä se pois.
      """
    let session = LanguageModelSession(model: model, instructions: instructions)
    // Use `sampling:` (introduced in iOS 26 SDK) so both Xcode 26 and Xcode 27 build cleanly.
    let options = GenerationOptions(sampling: .greedy, maximumResponseTokens: 120)
    do {
      let answer = try await session.respond(
        to: "Kuitin teksti:\n\(receiptText)",
        generating: ReceiptSuggestion.self,
        options: options
      ).content
      return description(seller: answer.seller, purchase: answer.purchase, receiptText: receiptText)
    } catch {
      // Only the kind of error: the receipt must not end up in the phone's log.
      let kind = String(describing: type(of: error))
      Logger(subsystem: "work.kirjanpito.kuitti", category: "selite")
        .error("no suggestion: \(kind, privacy: .public) \((error as NSError).code, privacy: .public)")
      return nil
    }
  }
#endif

/// "Seller — purchase", or the one that is known. The model can invent a seller, so it must be on the
/// receipt.
func description(seller: String?, purchase: String?, receiptText: String) -> String? {
  let known = { (text: String?) -> String? in
    let text = text?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
    return text.isEmpty || text.lowercased() == "nil" ? nil : text
  }
  let seller = known(seller).flatMap {
    receiptText.range(of: $0, options: [.caseInsensitive, .diacriticInsensitive]) == nil ? nil : $0
  }
  guard let purchase = known(purchase) else { return seller }
  guard let seller = seller else { return purchase.prefix(1).uppercased() + purchase.dropFirst() }
  return "\(seller) — \(purchase)"
}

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
