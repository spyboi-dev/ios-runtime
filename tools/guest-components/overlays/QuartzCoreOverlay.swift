// Guest QuartzCore overlay additions.
//
// The swift.org iphoneos libswiftQuartzCore.dylib collected into the
// guest image is a back-deployment stub without the CAFrameRateRange
// Swift initializer that guest SwiftUI references. This file builds
// a replacement libswiftQuartzCore.dylib providing that initializer;
// the stub is kept in the image as libswiftQuartzCoreStub.dylib and
// re-exported, so every symbol the stub provided keeps resolving.

extension CAFrameRateRange {
    public init(minimum: Float, maximum: Float, preferred: Float) {
        self.init()
        self.minimum = minimum
        self.maximum = maximum
        self.preferred = preferred
    }
}
