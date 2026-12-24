// swift-tools-version:5.5
import PackageDescription

let package = Package(
    name: "tauri-plugin-kirja-share",
    platforms: [.iOS(.v15)],
    products: [
        .library(name: "tauri-plugin-kirja-share", type: .static, targets: ["tauri-plugin-kirja-share"])
    ],
    dependencies: [.package(name: "Tauri", path: "../.tauri/tauri-api")],
    targets: [
        .target(
            name: "tauri-plugin-kirja-share",
            dependencies: [.byName(name: "Tauri")],
            path: "Sources")
    ]
)
