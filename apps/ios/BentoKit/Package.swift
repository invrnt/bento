// swift-tools-version: 6.0
// BentoKit: the iPhone app's engine host and shared modules (docs/architecture/ios-runtime.md).
// Run scripts/build-ios-engine.sh first: it writes ../Frameworks/BentoFFIC.xcframework and Sources/BentoFFI/Generated.
import PackageDescription

let package = Package(
    name: "BentoKit",
    defaultLocalization: "es",
    platforms: [.iOS(.v17)],
    products: [
        .library(name: "BentoEngine", targets: ["BentoEngine"]),
        .library(name: "BentoDesign", targets: ["BentoDesign"]),
        .library(name: "BentoAPI", targets: ["BentoAPI"]),
        .library(name: "BentoData", targets: ["BentoData"]),
    ],
    targets: [
        // The Rust engine: one static libbento_ffi.a per platform plus the uniffi C header (module BentoFFIC).
        .binaryTarget(name: "BentoFFIC", path: "../Frameworks/BentoFFIC.xcframework"),
        // The generated uniffi Swift bindings (never checked in).
        .target(
            name: "BentoFFI",
            dependencies: ["BentoFFIC"],
            path: "Sources/BentoFFI/Generated",
            swiftSettings: [.swiftLanguageMode(.v5)],
            linkerSettings: [
                .linkedFramework("Security"),
                .linkedFramework("SystemConfiguration"),
                .linkedFramework("CoreFoundation"),
                // sysinfo (memory, disks) reads the IOKit registry.
                .linkedFramework("IOKit"),
                .linkedLibrary("c++"),
            ]
        ),
        // Host bridges and the host's own strings (notifications, photo bucket names) in a String Catalog.
        .target(name: "BentoEngine", dependencies: ["BentoFFI"], resources: [.process("Resources")]),
        // Laca, the Bento design system, in SwiftUI (docs/design-system/, tokens from apps/web/src/styles/tokens.css).
        .target(name: "BentoDesign", resources: [.process("Resources")]),
        .testTarget(name: "BentoEngineTests", dependencies: ["BentoEngine"]),
        // The engine's HTTP API: models and endpoints generated from apps/engine/contracts/openapi.json by
        // scripts/generate_api.mjs, plus the binary routes, the event stream and the video resource loader.
        .target(name: "BentoAPI", dependencies: ["BentoEngine"]),
        // What screens build on: paging, invalidation, the current space, the UI cache and the image loader.
        .target(name: "BentoData", dependencies: ["BentoAPI"]),
        .testTarget(name: "BentoAPITests", dependencies: ["BentoAPI", "BentoData", "BentoEngine"]),
    ]
)
