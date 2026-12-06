// swift-tools-version: 5.9
import PackageDescription

// Guest Foundation shim: builds swift-foundation's FoundationEssentials and
// FoundationInternationalization into one dynamic library whose module is
// named Foundation, matching the module guest Swift apps import. Essentials
// types carry @_originallyDefinedIn(module: "Foundation"), so their symbols
// mangle as $s10Foundation..., the same names Xcode-compiled apps reference.
let package = Package(
    name: "GuestFoundation",
    platforms: [.iOS("16.5"), .macOS("14.0")],
    products: [
        .library(name: "swiftFoundation", type: .dynamic, targets: ["Foundation"])
    ],
    dependencies: [
        .package(name: "swift-foundation", path: "../src/swift-foundation")
    ],
    targets: [
        .target(
            name: "Foundation",
            dependencies: [
                .product(name: "FoundationEssentials", package: "swift-foundation"),
                .product(name: "FoundationInternationalization", package: "swift-foundation")
            ]
        )
    ]
)
