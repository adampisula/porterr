fn main() {
    // rust-embed needs the folder to exist even when the web app has not been built yet.
    std::fs::create_dir_all("web/dist").unwrap();
    println!("cargo:rerun-if-changed=web/dist");
}
