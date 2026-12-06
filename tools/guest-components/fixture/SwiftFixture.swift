import Foundation

// Guest Swift fixture: proves Foundation computation end to end.
// Expected output: RESULT 42 2026-12-06 56
// Uses only the FoundationEssentials/FoundationInternationalization surface
// the guest libswiftFoundation provides (JSON, Date, Decimal, Calendar).

struct Payload: Codable {
    let a: Int
    let b: Int
    let label: String
}

func compute() -> String {
    // JSON round-trip through Foundation
    let json = #"{"a":19,"b":23,"label":"guest"}"#
    let payload = try! JSONDecoder().decode(Payload.self, from: Data(json.utf8))
    let sum = payload.a + payload.b
    let reencoded = try! JSONEncoder().encode(payload)
    precondition(reencoded.count > 0)

    // Fixed UTC date formatted with the ISO 8601 format style
    // (FoundationInternationalization surface; DateFormatter is an ObjC
    // Foundation class owned by the P1 guest Foundation, not this module)
    var cal = Calendar(identifier: .gregorian)
    cal.timeZone = TimeZone(secondsFromGMT: 0)!
    let date = cal.date(from: DateComponents(year: 2026, month: 12, day: 6))!
    let stamp = date.formatted(
        Date.ISO8601FormatStyle(timeZone: TimeZone(secondsFromGMT: 0)!)
            .year().month().day())

    // Decimal arithmetic
    let product = Decimal(7) * Decimal(8)
    let productInt = Int("\(product)") ?? -1

    // URLComponents + CharacterSet work
    var comps = URLComponents()
    comps.scheme = "https"
    comps.host = "example.com"
    comps.path = "/guest"
    precondition(comps.url?.absoluteString == "https://example.com/guest")
    // CharacterSet membership (String.trimmingCharacters is NSString
    // bridging from ObjC Foundation, outside this module's surface)
    let cleaned = String("  \(payload.label)  ".unicodeScalars.filter {
        !CharacterSet.whitespaces.contains($0)
    })
    precondition(cleaned == "guest")

    return "RESULT \(sum) \(stamp) \(productInt)"
}

print(compute())
