fn main() {
    tauri_build::build();

    // Bake the deployment endpoint into the binary at compile time.
    //
    // `GHOST_API_BASE` is read at runtime from `.env` when it is present, but a
    // build made for other people should not depend on a file next to the exe:
    // one shared build, one endpoint, no configuration to get wrong. The value
    // is compiled in, so pointing the app somewhere else needs a new build
    // rather than an edit on the recipient's machine.
    //
    // Nothing secret goes in here. The endpoint is public; the only credential
    // is the session token, which is minted per install at sign-in.
    println!("cargo:rerun-if-env-changed=GHOST_API_BASE");

    match std::env::var("GHOST_API_BASE") {
        Ok(value) if !value.trim().is_empty() => {
            println!("cargo:rustc-env=GHOST_API_BASE_BAKED={}", value.trim());
            println!("cargo:warning=baking GHOST_API_BASE={}", value.trim());
        }
        _ => {
            // No value: the app falls back to its built-in default endpoint.
            println!("cargo:warning=GHOST_API_BASE not set; the app will use its default endpoint");
        }
    }
}
