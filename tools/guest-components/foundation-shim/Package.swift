// swift-tools-version: 5.9
import PackageDescription
import CompilerPluginSupport

// Guest Foundation: swift-foundation's FoundationEssentials and
// FoundationInternationalization sources compiled as one module named
// Foundation, the way the Darwin toolchain builds libswiftFoundation.
// A re-export shim is not enough: Essentials types have no
// @_originallyDefinedIn, so a separate-module build mangles symbols as
// $s20FoundationEssentials..., which Xcode-compiled guest apps never
// reference. Compiling the sources into module Foundation makes symbols
// mangle as $s10Foundation..., matching guest apps. Internationalization
// imports of FoundationEssentials are canImport-guarded, so the merged
// module compiles without them.
//
// Sources under Sources/Foundation, Sources/_FoundationCShims and
// Sources/FoundationMacros are copied from the pinned swift-foundation
// checkout by scripts/build-foundation.sh at build time (gitignored).

let availabilityMacros: [SwiftSetting] = ["6.0.2", "6.1", "6.2"].map {
    .enableExperimentalFeature("AvailabilityMacro=FoundationPreview \($0):macOS 15, iOS 18, tvOS 18, watchOS 11")
}
let featureSettings: [SwiftSetting] = [
    .enableExperimentalFeature("StrictConcurrency"),
    .enableUpcomingFeature("InferSendableFromCaptures"),
    .enableUpcomingFeature("MemberImportVisibility")
]

let package = Package(
    name: "GuestFoundation",
    platforms: [.iOS("18.0"), .macOS("15.0")],
    products: [
        .library(name: "swiftFoundation", type: .dynamic, targets: ["Foundation"])
    ],
    dependencies: [
        .package(url: "https://github.com/apple/swift-collections", from: "1.1.0"),
        .package(url: "https://github.com/apple/swift-foundation-icu", revision: "314c6208a0d75a8a9865d129322639bb0fe75dca"),
        .package(url: "https://github.com/swiftlang/swift-syntax", from: "602.0.0")
    ],
    targets: [
        .target(
            name: "_FoundationCShims"
        ),
        .macro(
            name: "FoundationMacros",
            dependencies: [
                .product(name: "SwiftSyntax", package: "swift-syntax"),
                .product(name: "SwiftSyntaxMacros", package: "swift-syntax"),
                .product(name: "SwiftOperators", package: "swift-syntax"),
                .product(name: "SwiftParser", package: "swift-syntax"),
                .product(name: "SwiftParserDiagnostics", package: "swift-syntax"),
                .product(name: "SwiftCompilerPlugin", package: "swift-syntax")
            ],
            swiftSettings: [
                .enableExperimentalFeature("AccessLevelOnImport")
            ] + availabilityMacros + featureSettings
        ),
        .target(
            name: "Foundation",
            dependencies: [
                "_FoundationCShims",
                "FoundationMacros",
                .product(name: "_RopeModule", package: "swift-collections"),
                .product(name: "OrderedCollections", package: "swift-collections"),
                .product(name: "_FoundationICU", package: "swift-foundation-icu")
            ],
            swiftSettings: [
                // Amalgamation switch: sources use #if FOUNDATION_FRAMEWORK
                // branches that qualify names with Foundation. (this module)
                // instead of FoundationEssentials.
                .define("FOUNDATION_FRAMEWORK"),
                .enableExperimentalFeature("VariadicGenerics"),
                .enableExperimentalFeature("LifetimeDependence"),
                .enableExperimentalFeature("AddressableTypes"),
                .enableExperimentalFeature("AllowUnsafeAttribute"),
                .enableExperimentalFeature("BuiltinModule"),
                .enableExperimentalFeature("AccessLevelOnImport"),
                // Deployment-runtime build: Essentials references iOS 26
                // availability internally (e.g. BigString) the way OS
                // builds do, so compile with availability checking off.
                .unsafeFlags(["-Xfrontend", "-disable-availability-checking"])
            ] + availabilityMacros + featureSettings
        )
    ]
)
