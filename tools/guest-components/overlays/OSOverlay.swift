// Guest os overlay additions.
//
// The swift.org iphoneos libswiftos.dylib collected into the guest
// image is a back-deployment stub: it exports the os_log/os_signpost
// C wrappers but not the Swift Logger/OSSignposter API that guest
// SwiftUI references. This file builds a replacement libswiftos.dylib
// providing Logger and OSSignposter over the os_log C API; the stub
// is kept in the image as libswiftosStub.dylib and re-exported, so
// every symbol the stub provided keeps resolving.

public struct Logger {
    public var logObject: OSLog

    public init(subsystem: String, category: String) {
        logObject = os_log_create(subsystem, category)
    }

    public init() {
        logObject = os_log_create("", "")
    }
}

public struct OSSignposter {
    var _logObject: OSLog
    var _signpostID: UInt64

    public init(logger: Logger) {
        _logObject = logger.logObject
        _signpostID = UInt64.random(in: 1...UInt64.max)
    }

    public init(subsystem: String, category: String) {
        _logObject = os_log_create(subsystem, category)
        _signpostID = UInt64.random(in: 1...UInt64.max)
    }

    public init() {
        _logObject = os_log_create("", "")
        _signpostID = UInt64.random(in: 1...UInt64.max)
    }
}
