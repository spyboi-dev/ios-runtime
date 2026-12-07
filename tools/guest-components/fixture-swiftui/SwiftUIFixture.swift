import SwiftUI

// Guest SwiftUI fixture: a minimal list-style app compiled against the
// guest SwiftUI (OpenSwiftUI renamed to module SwiftUI). Exercises App,
// WindowGroup, VStack, ForEach, Text, Button and @State. OpenSwiftUI
// 0.20.0 has no List view yet, so rows are a VStack + ForEach.
//
// Expected behavior when run: window titled by the scene, three rows,
// a count label starting at 0, and an Increment button that raises it.

@main
struct SwiftUIFixtureApp: App {
    var body: some Scene {
        WindowGroup {
            ContentView()
        }
    }
}

struct ContentView: View {
    @State private var count = 0

    var body: some View {
        VStack {
            Text("SwiftUI Fixture")
            ForEach(0..<3, id: \.self) { row in
                Text("Row \(row)")
            }
            Text("Count: \(count)")
            Button(action: { count += 1 }) {
                Text("Increment")
            }
        }
    }
}
