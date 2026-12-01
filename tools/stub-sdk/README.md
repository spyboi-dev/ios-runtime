# Stub iOS SDK

Minimal C/Objective-C headers for the iOS Runtime HLE. These headers
declare exactly the selectors the runtime executes. Nothing else is
declared, so real app code that uses anything outside this surface
fails to compile here. That is intentional: a compile error names the
missing API instead of the app failing at runtime.

## What is declared

Foundation (`Foundation/Foundation.h`): `NSString` (`length`,
`isEqualToString:`, `stringByAppendingString:`, `UTF8String`),
`NSNumber` (`intValue`, `doubleValue`, `boolValue`), `NSArray`
(`count`, `objectAtIndex:`, `containsObject:`), `NSMutableArray`
(`addObject:`, `removeObjectAtIndex:`), `NSDictionary` (`count`,
`objectForKey:`, `setObject:forKey:`), `NSDate`
(`timeIntervalSince1970`), `NSURL` (`absoluteString`, `host`,
`path`, `scheme`). `NSObject` is declared bare, with no methods.

UIKit (`UIKit/UIKit.h`): `UIView` (`addSubview:`, `setHidden:`,
`setAlpha:`), `UILabel` (`setText:`), `UIButton` (`press`),
`UITableView` (`reloadData`). The other UIKit classes are declared
with their superclass and no methods.

CoreGraphics (`CoreGraphics/CGGeometry.h`): `CGFloat`, `CGPoint`,
`CGSize`, `CGRect`, `CGColorRef`. Types only, no functions.

## What is not declared

`alloc`, `init`, `initWithFrame:`, class factories such as
`buttonWithType:` and `stringWithFormat:`, `UIColor`, `UIFont`,
`UIScreen`, `UIApplicationMain`, ARC entry points, and `objc_msgSend`.
The runtime has no guest-to-HLE `objc_msgSend` bridge, so even the
declared selectors cannot be called from guest code yet. They run
through the host-side Rust dispatch in tests.

Registered but not executed: the ObjC registry also lists
`setFrame:`, `setBackgroundColor:`, `setTextColor:`, `setFont:`,
`setTitle:forState:`, `makeKeyAndVisible`, `pushViewController:animated:`,
`popViewControllerAnimated:`, `setContentOffset:`,
`addArrangedSubview:`, `presentViewController:animated:completion:`,
`numberOfSections`, `cellForRowAtIndexPath:`, `viewDidLoad`,
`viewWillAppear:`, `viewDidAppear:`, and `state`. Dispatch rejects
them with `UnsupportedDispatch`, so they are not declared here.

## Use

Compile only, no link. The runtime is the linker; there are no
libraries in this SDK.

```
NDK=$HOME/workspace/android-toolchain/sdk/ndk/android-ndk-r27c/toolchains/llvm/prebuilt/linux-x86_64/bin
$NDK/clang -target arm64-apple-ios -nostdlib -ffreestanding \
  -fsyntax-only -I tools/stub-sdk/include file.m
```

`tests/probe_hle_only.m` uses only declared selectors and compiles.
`tests/probe_real_app_callsites.m` uses the call sites a real
calculator app uses (`alloc`, `initWithFrame:`, `buttonWithType:`,
`addTarget:action:forControlEvents:`, `tag`, `view`,
`lightGrayColor`, `systemFontOfSize:`, `stringWithFormat:`,
`numberWithDouble:`, `mainScreen`, `UIApplicationMain`) and fails
to compile. The failure is the documented blocker for running a
real app; see `docs/ARCHITECTURE.md`, "Real app attempt".
