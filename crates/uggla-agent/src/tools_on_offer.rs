//! Checks that every tool a run may be offered, in any of the agent's crates, is in the registry
//! that decides what may run.

use uggla_computer::{browser_qa_tools as qa, desktop, sandbox, workspace_tools as files};

use crate::{automation, tool_registry};

/// The names in every `…_TOOL` constant under `dir`.
fn named_in(dir: &std::path::Path, found: &mut Vec<String>) {
    let name = regex::Regex::new(r#"_TOOL: &str = "([a-z_]+)""#).unwrap();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            named_in(&path, found);
        } else if path.extension().is_some_and(|e| e == "rs") {
            let text = std::fs::read_to_string(&path).unwrap();
            found.extend(name.captures_iter(&text).map(|c| c[1].to_string()));
        }
    }
}

/// A tool the model is offered and that isn't listed would be refused every time.
#[test]
fn every_tool_on_offer_is_listed() {
    let mut offered = Vec::new();
    let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    for own in ["uggla-agent", "uggla-computer", "uggla-runtime"] {
        named_in(&crates.join(own).join("src"), &mut offered);
    }
    assert!(offered.len() > 25, "the constants were not found");
    offered.extend(
        files::definitions()
            .into_iter()
            .chain(desktop::definitions())
            .chain(qa::definitions(&serde_json::json!({})))
            .chain(automation::coworker::definitions())
            .map(|d| d.name),
    );
    for name in sandbox::SandboxTools::browser_tool_names() {
        offered.push((*name).to_string());
    }
    for name in offered {
        let listed = tool_registry::find(&name).is_some();
        assert!(listed, "{name} is not in the registry");
    }
}
