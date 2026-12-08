fn main() {
    tauri_build::build();

    // Bake the deployment endpoint into the binary at compile time.
    //
    // `PANEL_API_BASE` is read at runtime from `.env` when it is present, but a
    // build made for other people should not depend on a file next to the exe:
    // one shared build, one endpoint, no configuration to get wrong. The value
    // is compiled in, so pointing the app somewhere else needs a new build
    // rather than an edit on the recipient's machine.
    //
    // Nothing secret goes in here. The endpoint is public; the only credential
    // is the session token, which is minted per install at sign-in.
    //
    // `GHOST_API_BASE` is the pre-rename spelling. It is still honoured so an
    // existing build script keeps working, and it loses to the new name when
    // both are set — a project that has migrated should not be silently held
    // back by an old variable still present in the environment.
    println!("cargo:rerun-if-env-changed=PANEL_API_BASE");
    println!("cargo:rerun-if-env-changed=GHOST_API_BASE");

    let chosen = ["PANEL_API_BASE", "GHOST_API_BASE"]
        .iter()
        .find_map(|name| match std::env::var(name) {
            Ok(value) if !value.trim().is_empty() => Some((*name, value)),
            _ => None,
        });

    match chosen {
        Some((name, value)) => {
            println!("cargo:rustc-env=PANEL_API_BASE_BAKED={}", value.trim());
            if name != "PANEL_API_BASE" {
                println!(
                    "cargo:warning={name} is the old name; prefer PANEL_API_BASE"
                );
            }
            println!("cargo:warning=baking {name}={}", value.trim());
        }
        None => {
            // No value: the app falls back to its built-in default endpoint.
            println!("cargo:warning=PANEL_API_BASE not set; the app will use its default endpoint");
        }
    }
}
