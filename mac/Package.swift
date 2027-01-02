// swift-tools-version:5.9
import PackageDescription

let package = Package(
    name: "bashtab",
    platforms: [.macOS(.v13)],
    dependencies: [
        .package(url: "https://github.com/migueldeicaza/SwiftTerm", exact: "1.99.8"),
    ],
    targets: [
        // what needs no window: tested with `swift test`
        .target(name: "BashtabCore"),
        .executableTarget(name: "bashtab", dependencies: ["BashtabCore", "SwiftTerm"]),
        .testTarget(name: "BashtabCoreTests", dependencies: ["BashtabCore"]),
    ]
)
