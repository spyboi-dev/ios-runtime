// Guest os overlay additions.
//
// The swift.org iphoneos libswiftos.dylib collected into the guest
// image is a back-deployment stub: it exports the os_log/os_signpost
// C wrappers but not the Swift Logger/OSSignposter API that guest
// SwiftUI references. This file builds a replacement libswiftos.dylib
// providing Logger and OSSignposter over the os_log C API; the stub
// is kept in the image as libswiftosStub.dylib and re-exported, so
// every symbol the stub provided keeps resolving.
//
// OSLog itself is the libSystem ObjC class produced by
// os_log_create; here it is carried as an opaque class reference so
// the logObject getter can be exported under the exact symbol
// Apple's overlay uses.

public final class OSLogShim {
    public init() {}
}

@_silgen_name("os_log_create")
func _guest_os_log_create(_ subsystem: UnsafePointer<CChar>,
                          _ category: UnsafePointer<CChar>) -> OSLogShim

func _guest_make_log(_ subsystem: String, _ category: String) -> OSLogShim {
    subsystem.withCString { sub in
        category.withCString { cat in
            _guest_os_log_create(sub, cat)
        }
    }
}

public struct Logger {
    var _logObject: OSLogShim

    public var logObject: OSLogShim {
        @_silgen_name("_$s2os6LoggerV9logObjectSo03OS_a1_C0Cvg")
        get { _logObject }
        set { _logObject = newValue }
    }

    public init(subsystem: String, category: String) {
        _logObject = _guest_make_log(subsystem, category)
    }

    public init() {
        _logObject = _guest_make_log("", "")
    }
}

public struct OSSignposter {
    var _logObject: OSLogShim
    var _signpostID: UInt64

    public init(logger: Logger) {
        _logObject = logger._logObject
        _signpostID = UInt64.random(in: 1...UInt64.max)
    }

    public init(subsystem: String, category: String) {
        _logObject = _guest_make_log(subsystem, category)
        _signpostID = UInt64.random(in: 1...UInt64.max)
    }

    public init() {
        _logObject = _guest_make_log("", "")
        _signpostID = UInt64.random(in: 1...UInt64.max)
    }
}
