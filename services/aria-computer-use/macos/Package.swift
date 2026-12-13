// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "AriaMacOSBridge",
    platforms: [.macOS(.v13)],
    products: [
        .library(name: "AriaMacOSCore", targets: ["AriaMacOSCore"]),
        .executable(name: "aria-macos-bridge", targets: ["AriaMacOSBridge"]),
    ],
    targets: [
        .target(
            name: "AriaMacOSCore",
            path: "Sources/AriaMacOSCore"
        ),
        .executableTarget(
            name: "AriaMacOSBridge",
            dependencies: ["AriaMacOSCore"],
            path: "Sources/AriaMacOSBridge"
        ),
        .testTarget(
            name: "AriaMacOSBridgeTests",
            dependencies: ["AriaMacOSCore"],
            path: "Tests/AriaMacOSBridgeTests"
        ),
    ]
)
