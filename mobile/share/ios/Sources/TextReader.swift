import Foundation
import Vision

/// A piece of text and the middle of its left and right ends, in pixels from the top left.
struct TextPiece: Encodable {
  let text: String
  let x: Int
  let y: Int
  let endX: Int
  let endY: Int
  let height: Int
}

/// Read the text of a photo on the phone, with Apple's Vision framework. Nothing is sent anywhere.
func kirjaReadText(at url: URL) throws -> [TextPiece] {
  guard let source = CGImageSourceCreateWithURL(url as CFURL, nil),
    let image = CGImageSourceCreateImageAtIndex(source, 0, nil)
  else {
    throw CocoaError(.fileReadCorruptFile)
  }
  let request = VNRecognizeTextRequest()
  request.recognitionLevel = .accurate
  // It would "correct" shop names and numbers into words.
  request.usesLanguageCorrection = false
  // Older iOS versions don't know Finnish, and refuse a language they don't know.
  let supported = try request.supportedRecognitionLanguages()
  let languages = ["fi-FI", "sv-SE", "en-US"].filter(supported.contains)
  if !languages.isEmpty { request.recognitionLanguages = languages }
  try VNImageRequestHandler(cgImage: image).perform([request])

  let (width, height) = (CGFloat(image.width), CGFloat(image.height))
  return (request.results ?? []).compactMap { found in
    guard let text = found.topCandidates(1).first?.string else { return nil }
    // Vision measures from the bottom left, from 0 to 1.
    let y = { (a: CGPoint, b: CGPoint) in Int((1 - (a.y + b.y) / 2) * height) }
    return TextPiece(
      text: text,
      x: Int(found.topLeft.x * width), y: y(found.topLeft, found.bottomLeft),
      endX: Int(found.topRight.x * width), endY: y(found.topRight, found.bottomRight),
      height: Int(abs(found.topLeft.y - found.bottomLeft.y) * height))
  }
}
