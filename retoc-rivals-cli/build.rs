fn main() {
    #[cfg(windows)]
    winres::WindowsResource::new()
        .set("ProductName", "repak-rivals")
        .set("ProductVersion", env!("CARGO_PKG_VERSION"))
        .compile()
        .expect("failed to compile retoc-rivals-cli Windows resources");
}
