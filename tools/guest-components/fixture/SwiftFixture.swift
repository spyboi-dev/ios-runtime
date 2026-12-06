import Foundation

// Guest Swift fixture: proves Foundation computation end to end.
// Expected output: RESULT 42 2026-12-06 15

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

    // DateFormatter with a fixed UTC date
    var cal = Calendar(identifier: .gregorian)
    cal.timeZone = TimeZone(secondsFromGMT: 0)!
    let date = cal.date(from: DateComponents(year: 2026, month: 12, day: 6))!
    let fmt = DateFormatter()
    fmt.calendar = cal
    fmt.timeZone = TimeZone(secondsFromGMT: 0)
    fmt.locale = Locale(identifier: "en_US_POSIX")
    fmt.dateFormat = "yyyy-MM-dd"
    let stamp = fmt.string(from: date)

    // JSONSerialization + Decimal
    let obj = try! JSONSerialization.jsonObject(with: Data(#"{"x":7,"y":8}"#.utf8)) as! [String: Any]
    let x = (obj["x"] as! NSNumber).intValue
    let y = (obj["y"] as! NSNumber).intValue
    let product = NSDecimalNumber(value: x).multiplying(by: NSDecimalNumber(value: y))

    // String/CharacterSet work
    let cleaned = "  \(payload.label)  ".trimmingCharacters(in: .whitespaces)
    precondition(cleaned == "guest")

    return "RESULT \(sum) \(stamp) \(product.intValue)"
}

print(compute())
