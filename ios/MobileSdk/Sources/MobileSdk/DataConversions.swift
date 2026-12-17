import Foundation

extension Data {
  var base64EncodedUrlSafe: String {
    let string = self.base64EncodedString()

    // Make this URL safe and remove padding
    return string
      .replacingOccurrences(of: "+", with: "-")
      .replacingOccurrences(of: "/", with: "_")
      .replacingOccurrences(of: "=", with: "")
  }

  /// Overwrites the bytes with zeros.
  ///
  /// Data is copy on write. When the buffer is shared with another Data value, this first copies it
  /// and zeroes the copy, so the other value keeps its bytes and the shared buffer is not wiped.
  mutating func zeroize() {
    resetBytes(in: startIndex..<endIndex)
  }
}
