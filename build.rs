fn main() {
    // Rebuild when CI stamps a different release version.
    println!("cargo:rerun-if-env-changed=PANDORA_BUILD_VERSION");
}
