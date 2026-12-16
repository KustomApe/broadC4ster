// swift-tools-version:6.0
import PackageDescription

let package = Package(
    name: "BroadC4ster",
    platforms: [.macOS(.v14)],
    targets: [
        .executableTarget(
            name: "BroadC4ster",
            path: "Sources/BroadC4ster"
        )
    ],
    swiftLanguageModes: [.v5]
)
