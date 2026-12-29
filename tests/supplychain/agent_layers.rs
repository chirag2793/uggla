//! The agent's crates stay in layers: the loop, bot computers and coding agents never reach up to
//! the web API, and computers and coding agents know nothing of the loop or of each other.

use std::path::Path;

fn uses(krate: &str) -> Vec<String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../crates/{krate}/Cargo.toml"));
    let manifest: toml::Table = std::fs::read_to_string(&path)
        .expect("read manifest")
        .parse()
        .expect("parse manifest");
    let deps = manifest["dependencies"].as_table().expect("dependencies");
    deps.keys().cloned().collect()
}

#[test]
fn the_agents_crates_do_not_reach_into_the_layers_above() {
    let web = ["axum", "tower-http", "uggla-agent"];
    let layers: [(&str, &[&str]); 4] = [
        ("uggla-runtime", &["uggla-harness"]),
        ("uggla-computer", &["uggla-runtime", "uggla-harness"]),
        ("uggla-harness", &["uggla-runtime", "uggla-computer"]),
        (
            "uggla-agent-types",
            &["uggla-runtime", "uggla-harness", "uggla-computer"],
        ),
    ];
    for (krate, above) in layers {
        let uses = uses(krate);
        for not in web.iter().chain(above) {
            assert!(!uses.iter().any(|d| d == not), "{krate} depends on {not}");
        }
    }
}
