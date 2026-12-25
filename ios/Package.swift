// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "DanmoHubClient",
    platforms: [
        .iOS(.v17),
        .macOS(.v14),
    ],
    products: [
        .library(name: "DanmoHubClient", targets: ["DanmoHubClient"]),
    ],
    targets: [
        .target(
            name: "DanmoHubClient",
            path: "Sources/DanmoHubClient"
        ),
        .executableTarget(
            name: "contract-test",
            dependencies: ["DanmoHubClient"],
            path: "ContractTest"
        ),
        .testTarget(
            name: "DanmoHubClientTests",
            dependencies: ["DanmoHubClient"],
            path: "Tests/DanmoHubClientTests"
        ),
    ]
)
