//! How risky a browser action is, judged by the element the host saw in its last page snapshot.
//!
//! The model names an element by its reference. What the reference says about itself (`name`,
//! `role`) and any `name`, `role` or `is_submit` beside it are the model's own words, so they are
//! never used: a page could have talked the model into calling a "Buy now" button "Next".

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use serde_json::Value;
use uggla_approvals::policy::RiskClass;
use uggla_sandbox::cdp::AxSnapshot;
use uuid::Uuid;

/// What the host knows about one element.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeenElement {
    pub role: String,
    pub name: String,
}

type Nodes = HashMap<(String, i64), SeenElement>;

/// Pages kept per bot. A computer has fewer tabs than this.
const MAX_PAGES: usize = 32;

/// The interactive elements of each bot's last snapshot of each page.
#[derive(Default)]
pub struct SeenElements {
    bots: Mutex<HashMap<Uuid, HashMap<String, Nodes>>>,
}

impl SeenElements {
    pub fn remember(&self, bot_id: Uuid, snap: &AxSnapshot) {
        let mut pages: HashMap<String, Nodes> = HashMap::new();
        for node in snap.nodes.iter().filter(|n| n.interactive) {
            let el = &node.element_ref;
            pages.entry(el.page_id.clone()).or_default().insert(
                (el.frame_id.clone(), el.backend_node_id),
                SeenElement {
                    role: el.role.clone(),
                    name: el.name.clone(),
                },
            );
        }
        let mut bots = self.bots.lock().unwrap_or_else(PoisonError::into_inner);
        let known = bots.entry(bot_id).or_default();
        if known.len() + pages.len() > MAX_PAGES {
            known.clear();
        }
        known.extend(pages);
    }

    /// The element a call's `element_ref` points at, if the host has seen it.
    pub fn find(&self, bot_id: Uuid, args: &Value) -> Option<SeenElement> {
        let el = args.get("element_ref")?;
        let text = |key: &str| el.get(key).and_then(Value::as_str);
        let node = (
            text("frame_id")?.to_string(),
            el.get("backend_node_id").and_then(Value::as_i64)?,
        );
        let bots = self.bots.lock().unwrap_or_else(PoisonError::into_inner);
        bots.get(&bot_id)?
            .get(text("page_id")?)?
            .get(&node)
            .cloned()
    }

    pub fn forget(&self, bot_id: Uuid) {
        self.bots
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&bot_id);
    }
}

/// Links with more words than this are headlines ("How to pay less tax"), not actions.
const MAX_LINK_ACTION_WORDS: usize = 5;

/// What a control's label alone says about pressing it: spending, deleting, changing a
/// credential or sending. `None` when the label says none of these.
pub(crate) fn label_risk(el: &SeenElement) -> Option<RiskClass> {
    let label = el.name.to_lowercase();
    let words: Vec<&str> = label
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    if el.role.eq_ignore_ascii_case("link") && words.len() > MAX_LINK_ACTION_WORDS {
        return None;
    }
    let phrase = format!(" {} ", words.join(" "));
    let has = |any: &[&str]| any.iter().any(|w| phrase.contains(&format!(" {w} ")));
    if has(&[
        "buy",
        "pay",
        "payment",
        "purchase",
        "checkout",
        "check out",
        "place order",
        "place your order",
        "order now",
        "complete order",
        "confirm order",
        "transfer",
        "donate",
    ]) {
        Some(RiskClass::Spend)
    } else if has(&["delete", "remove", "erase", "destroy"]) {
        Some(RiskClass::Irreversible)
    } else if has(&[
        "password",
        "passwords",
        "2fa",
        "token",
        "tokens",
        "credential",
        "credentials",
    ]) {
        Some(RiskClass::CredentialChange)
    } else if has(&["submit", "send", "post", "publish", "reply"]) {
        Some(RiskClass::Send)
    } else {
        None
    }
}

pub(crate) fn press_risk(target: Option<&SeenElement>) -> RiskClass {
    target
        .and_then(label_risk)
        .unwrap_or(RiskClass::ExternalWrite)
}

/// Classifies browser tool invocations per `013-bot-computer` R4 & FR-003, for a browser that
/// acts as the person: submits, sends, posts, spends, deletes, credential changes, and unknown
/// clicks are writes. `target` is what [`SeenElements::find`] says the call points at.
#[must_use]
pub fn classify_browser_tool_risk(
    tool_name: &str,
    args: &Value,
    target: Option<&SeenElement>,
) -> RiskClass {
    if let Some(risk) = crate::browser_qa_tools::risk(tool_name, args, target) {
        return risk;
    }
    match tool_name {
        "browser_open"
        | "browser_snapshot"
        | "browser_back"
        | "browser_read"
        | "browser_logs"
        | crate::sandbox::ASK_HUMAN_TOOL => RiskClass::Read,
        "browser_type" => {
            if args
                .get("secret_handle")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty())
            {
                RiskClass::SecretUse
            } else {
                RiskClass::ExternalWrite
            }
        }
        "browser_click" => press_risk(target),
        _ => RiskClass::Unknown,
    }
}

/// Risk of a browser action in the bot's own container browser. Typing and ordinary clicks there
/// are routine; what still stops for approval is what has consequences: submitting or sending,
/// spending, deleting, credential changes and secret use (see [`classify_browser_tool_risk`]),
/// and pressing something the host has not seen, since nobody can say what that does.
#[must_use]
pub fn classify_container_browser_risk(
    tool_name: &str,
    args: &Value,
    target: Option<&SeenElement>,
) -> RiskClass {
    let presses =
        tool_name == "browser_click" || crate::browser_qa_tools::is_press(tool_name, args);
    match classify_browser_tool_risk(tool_name, args, target) {
        RiskClass::ExternalWrite if !(presses && target.is_none()) => RiskClass::Read,
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use uggla_sandbox::cdp::{AxNode, ElementRef};

    fn el(role: &str, name: &str) -> SeenElement {
        SeenElement {
            role: role.into(),
            name: name.into(),
        }
    }

    fn snapshot(page: &str, nodes: &[(i64, &str)]) -> AxSnapshot {
        AxSnapshot {
            page_id: page.into(),
            active_frame_ids: vec!["f".into()],
            version: 1,
            nodes: nodes
                .iter()
                .map(|(id, name)| AxNode {
                    element_ref: ElementRef {
                        page_id: page.into(),
                        frame_id: "f".into(),
                        backend_node_id: *id,
                        snapshot_version: 1,
                        role: "button".into(),
                        name: (*name).into(),
                    },
                    bounds: None,
                    interactive: true,
                })
                .collect(),
        }
    }

    /// A click exactly as the tool's schema has the model send it, with what the model claims.
    fn click(id: i64, claimed: &str) -> Value {
        json!({ "element_ref": { "page_id": "p", "frame_id": "f", "backend_node_id": id,
            "snapshot_version": 1, "role": "link", "name": claimed },
            "name": claimed, "role": "link", "is_submit": false })
    }

    #[test]
    fn a_click_is_judged_by_the_real_button_whatever_the_model_says() {
        let seen = SeenElements::default();
        let bot = Uuid::new_v4();
        seen.remember(bot, &snapshot("p", &[(1, "Buy now"), (2, "Next")]));
        for claimed in ["Buy now", "Next", ""] {
            let args = click(1, claimed);
            let target = seen.find(bot, &args);
            for judge in [classify_browser_tool_risk, classify_container_browser_risk] {
                assert_eq!(
                    judge("browser_click", &args, target.as_ref()),
                    RiskClass::Spend,
                    "{claimed}"
                );
            }
        }
        let args = click(2, "Next");
        let target = seen.find(bot, &args);
        assert_eq!(
            classify_container_browser_risk("browser_click", &args, target.as_ref()),
            RiskClass::Read
        );
        // On the person's own machine every click asks.
        assert_eq!(
            classify_browser_tool_risk("browser_click", &args, target.as_ref()),
            RiskClass::ExternalWrite
        );
    }

    #[test]
    fn pressing_what_the_host_has_not_seen_asks_in_both_browsers() {
        let seen = SeenElements::default();
        let bot = Uuid::new_v4();
        seen.remember(bot, &snapshot("p", &[(1, "Next")]));
        let unknown = click(99, "Next");
        assert_eq!(seen.find(bot, &unknown), None);
        assert_eq!(seen.find(Uuid::new_v4(), &click(1, "Next")), None);
        for args in [unknown, json!({})] {
            assert_eq!(
                classify_container_browser_risk("browser_click", &args, None),
                RiskClass::ExternalWrite
            );
        }
        let space = json!({ "key": " " });
        assert_eq!(
            classify_container_browser_risk("browser_key", &space, None),
            RiskClass::ExternalWrite
        );
        // Typing and other keys press nothing.
        for (tool, args) in [
            ("browser_type", json!({ "text": "hi" })),
            ("browser_key", json!({ "key": "Tab" })),
        ] {
            assert_eq!(
                classify_container_browser_risk(tool, &args, None),
                RiskClass::Read
            );
        }
    }

    #[test]
    fn a_new_snapshot_replaces_what_was_known_of_that_page_only() {
        let seen = SeenElements::default();
        let bot = Uuid::new_v4();
        seen.remember(bot, &snapshot("p", &[(1, "Next")]));
        seen.remember(bot, &snapshot("q", &[(1, "Other tab")]));
        seen.remember(bot, &snapshot("p", &[(1, "Delete")]));
        assert_eq!(seen.find(bot, &click(1, "")), Some(el("button", "Delete")));
        let bots = seen.bots.lock().unwrap();
        assert!(bots[&bot].contains_key("q"));
        drop(bots);
        seen.forget(bot);
        assert_eq!(seen.find(bot, &click(1, "")), None);
    }

    #[test]
    fn labels_are_read_as_words() {
        let r = |role: &str, name: &str| label_risk(&el(role, name));
        assert_eq!(r("button", "Buy now"), Some(RiskClass::Spend));
        assert_eq!(r("button", "Place your order"), Some(RiskClass::Spend));
        assert_eq!(r("button", "Checkout"), Some(RiskClass::Spend));
        assert_eq!(r("button", "DELETE account"), Some(RiskClass::Irreversible));
        assert_eq!(
            r("button", "Change password"),
            Some(RiskClass::CredentialChange)
        );
        assert_eq!(r("button", "Send"), Some(RiskClass::Send));
        assert_eq!(r("link", "Delete"), Some(RiskClass::Irreversible));
        assert_eq!(r("link", "Blog posts"), None);
        assert_eq!(r("link", "How to pay less tax this year"), None);
        assert_eq!(
            r("button", "Yes, I want to pay with this card now"),
            Some(RiskClass::Spend)
        );
        assert_eq!(r("button", "Compass"), None);
    }
}
