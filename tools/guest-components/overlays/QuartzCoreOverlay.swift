// Guest QuartzCore overlay additions.
//
// The swift.org iphoneos libswiftQuartzCore.dylib collected into the
// guest image is a back-deployment stub without the CAFrameRateRange
// Swift initializer that guest SwiftUI references. This file builds
// a replacement libswiftQuartzCore.dylib providing that initializer
// over the same three-Float layout as the C struct; the stub is kept
// in the image as libswiftQuartzCoreStub.dylib and re-exported, so
// every symbol the stub provided keeps resolving.

public struct CAFrameRateRange {
    public var minimum: Float
    public var maximum: Float
    public var preferred: Float

    @_silgen_name("_$sSo16CAFrameRateRangeV10QuartzCoreE7minimum7maximum9preferredABSf_S2fSgtcfC")
    public init(minimum: Float, maximum: Float, preferred: Float) {
        self.minimum = minimum
        self.maximum = maximum
        self.preferred = preferred
    }
}
