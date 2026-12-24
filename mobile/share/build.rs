fn main() {
    // No commands: the page cannot call the plugin, only Rust can.
    tauri_plugin::Builder::new(&[])
        .android_path("android")
        .ios_path("ios")
        .build();
}
