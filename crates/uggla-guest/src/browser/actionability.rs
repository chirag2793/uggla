//! Playwright-style actionability: before the browser clicks or types, the target must be
//! ready, and the bot is told *why* when it never became ready.
//!
//! The decisions here are pure so they can be tested without a browser. The probing itself
//! (what the page reports about the element) is in [`super::chromium`], which reads the
//! element's state from an isolated JavaScript world and hit-tests with the DevTools protocol,
//! so a page cannot fake the answers by patching its own `getBoundingClientRect` or
//! `elementFromPoint`.
//!
//! | action        | attached | visible | stable | enabled | editable | receives the click |
//! |---------------|----------|---------|--------|---------|----------|--------------------|
//! | click         | yes      | yes     | yes    | yes     |          | yes                |
//! | type, fill    | yes      | yes     | yes    | yes     | yes      |                    |
//! | focus         | yes      |         |        |         |          |                    |
//!
//! Typing does not hit-test: the browser focuses the field and inserts text, it never points
//! at it, so a floating label over a field must not fail a fill that works.

use std::time::Duration;

/// Waiting time when the bot does not choose one.
pub const DEFAULT_WAIT_MS: u64 = 5_000;
/// Longest wait a bot may ask for. The computer's channel handles one request at a time, so a
/// long wait also pauses Live View frames for that computer.
pub const MAX_WAIT_MS: u64 = 10_000;
/// Two element boxes closer than this (in CSS pixels, on every edge) count as the same box.
const STABLE_TOLERANCE_PX: f64 = 0.25;
/// Longest part of an element description shown in a message.
const MAX_DESCRIPTION_PART: usize = 40;

/// What the browser is about to do with the element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionCheck {
    Click,
    Type,
    Focus,
    /// Like a click (shown, still, not covered at the point) but a disabled element can be
    /// hovered, as a person can point at a greyed-out button to read its tooltip.
    Hover,
    /// Shown and still: what scrolling to an element, or a picture of it, needs.
    Visible,
}

impl ActionCheck {
    /// Whether the pointer will land on the element, so the point must hit it.
    #[must_use]
    pub const fn hit_tests(self) -> bool {
        matches!(self, Self::Click | Self::Hover)
    }
}

impl ActionCheck {
    #[must_use]
    pub const fn verb(self) -> &'static str {
        match self {
            Self::Click => "click",
            Self::Type => "type into",
            Self::Focus => "focus",
            Self::Hover => "hover over",
            Self::Visible => "show",
        }
    }
}

/// What the page reports about the element at one moment. `rect` is `[x, y, width, height]`
/// in viewport CSS pixels.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ElementState {
    pub connected: bool,
    pub visible: bool,
    pub enabled: bool,
    pub editable: bool,
    pub rect: Option<[f64; 4]>,
}

/// Why an element is not ready yet. The last one seen is what the bot is told on timeout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotReady {
    Detached,
    Hidden,
    Disabled,
    NotEditable,
    Moving,
    /// Another element is on top of it at the point the browser would click.
    Covered(String),
    /// Its centre is outside the visible page even after scrolling it into view.
    OffScreen,
}

impl NotReady {
    #[must_use]
    pub fn explain(&self) -> String {
        match self {
            Self::Detached => {
                "it is no longer on the page. Take a new snapshot and use a fresh reference".into()
            }
            Self::Hidden => "it is not visible".into(),
            Self::Disabled => "it is disabled".into(),
            Self::NotEditable => "it is not an editable field".into(),
            Self::Moving => "it kept moving, as if still animating".into(),
            Self::Covered(by) => format!(
                "another element covers it: {by}. Close or wait out the overlay, then try again"
            ),
            Self::OffScreen => {
                "it is outside the visible page and could not be scrolled into view".into()
            }
        }
    }
}

/// The wait the bot asked for, or the default, never more than [`MAX_WAIT_MS`].
#[must_use]
pub fn clamp_wait_ms(requested: Option<u64>) -> u64 {
    requested.unwrap_or(DEFAULT_WAIT_MS).min(MAX_WAIT_MS)
}

/// Pause before each probe: at once, then shortly after (the earliest a box can be called
/// stable), then at a steady pace.
#[must_use]
pub fn backoff(attempt: usize) -> Duration {
    const STEPS: [u64; 3] = [0, 20, 100];
    Duration::from_millis(STEPS.get(attempt).copied().unwrap_or(100))
}

fn same_rect(a: [f64; 4], b: [f64; 4]) -> bool {
    a.iter()
        .zip(b.iter())
        .all(|(x, y)| (x - y).abs() <= STABLE_TOLERANCE_PX)
}

/// Whether the element's own state allows the action. `previous` is the box from the last
/// probe; a box is stable once it has not changed between two probes. With `require_stable`
/// off (a zero wait, which allows only one probe) stability is not checked.
pub fn state_verdict(
    check: ActionCheck,
    state: &ElementState,
    previous: Option<[f64; 4]>,
    require_stable: bool,
) -> Result<(), NotReady> {
    if !state.connected {
        return Err(NotReady::Detached);
    }
    if check == ActionCheck::Focus {
        return Ok(());
    }
    let Some(rect) = state.rect.filter(|r| r[2] > 0.0 && r[3] > 0.0) else {
        return Err(NotReady::Hidden);
    };
    if !state.visible {
        return Err(NotReady::Hidden);
    }
    if matches!(check, ActionCheck::Click | ActionCheck::Type) && !state.enabled {
        return Err(NotReady::Disabled);
    }
    if check == ActionCheck::Type && !state.editable {
        return Err(NotReady::NotEditable);
    }
    if require_stable && !previous.is_some_and(|p| same_rect(p, rect)) {
        return Err(NotReady::Moving);
    }
    Ok(())
}

/// The point a click lands on: the centre of the first box with an area. `quads` are the
/// element's content quads (eight numbers each, four corners). `None` when it has no box.
#[must_use]
pub fn click_point(quads: &[Vec<f64>]) -> Option<(f64, f64)> {
    quads.iter().find_map(|q| {
        if q.len() < 8 {
            return None;
        }
        let xs = [q[0], q[2], q[4], q[6]];
        let ys = [q[1], q[3], q[5], q[7]];
        let w = xs.iter().copied().fold(f64::MIN, f64::max)
            - xs.iter().copied().fold(f64::MAX, f64::min);
        let h = ys.iter().copied().fold(f64::MIN, f64::max)
            - ys.iter().copied().fold(f64::MAX, f64::min);
        (w >= 1.0 && h >= 1.0).then(|| (xs.iter().sum::<f64>() / 4.0, ys.iter().sum::<f64>() / 4.0))
    })
}

/// `true` when the point is inside a viewport of the given size.
#[must_use]
pub fn in_viewport(point: (f64, f64), width: u32, height: u32) -> bool {
    point.0 >= 0.0 && point.1 >= 0.0 && point.0 < f64::from(width) && point.1 < f64::from(height)
}

/// Names the element in the way: tag, id, two classes and role, each capped and stripped of
/// anything but plain identifier characters. Never its text or value.
#[must_use]
pub fn describe_element(tag: &str, id: &str, class: &str, role: &str) -> String {
    let clean = |s: &str| -> String {
        s.chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':'))
            .take(MAX_DESCRIPTION_PART)
            .collect()
    };
    let tag = clean(tag);
    let mut out = format!("<{}", if tag.is_empty() { "element" } else { &tag });
    let id = clean(id);
    if !id.is_empty() {
        out.push_str(&format!(" id=\"{id}\""));
    }
    let classes: Vec<String> = class
        .split_whitespace()
        .map(clean)
        .filter(|c| !c.is_empty())
        .take(2)
        .collect();
    if !classes.is_empty() {
        out.push_str(&format!(" class=\"{}\"", classes.join(" ")));
    }
    let role = clean(role);
    if !role.is_empty() {
        out.push_str(&format!(" role=\"{role}\""));
    }
    out.push('>');
    out
}

/// What the bot reads when the element never became ready.
#[must_use]
pub fn timeout_message(
    check: ActionCheck,
    role: &str,
    name: &str,
    waited_ms: u64,
    reason: &NotReady,
) -> String {
    let name: String = name.chars().filter(|c| !c.is_control()).take(60).collect();
    let target = if name.trim().is_empty() {
        role.to_string()
    } else {
        format!("{role} '{}'", name.trim())
    };
    format!(
        "could not {} {target} after waiting {waited_ms} ms: {}.",
        check.verb(),
        reason.explain()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready() -> ElementState {
        ElementState {
            connected: true,
            visible: true,
            enabled: true,
            editable: true,
            rect: Some([10.0, 20.0, 100.0, 30.0]),
        }
    }

    #[test]
    fn a_ready_element_passes_once_its_box_is_stable() {
        let s = ready();
        assert_eq!(
            state_verdict(ActionCheck::Click, &s, None, true),
            Err(NotReady::Moving),
            "the first probe cannot know the box is stable"
        );
        assert_eq!(state_verdict(ActionCheck::Click, &s, s.rect, true), Ok(()));
        assert_eq!(state_verdict(ActionCheck::Type, &s, s.rect, true), Ok(()));
        assert_eq!(
            state_verdict(ActionCheck::Click, &s, None, false),
            Ok(()),
            "a zero wait checks once, without stability"
        );
    }

    #[test]
    fn each_failed_check_names_its_reason() {
        let detached = ElementState::default();
        assert_eq!(
            state_verdict(ActionCheck::Click, &detached, None, true),
            Err(NotReady::Detached)
        );
        let hidden = ElementState {
            visible: false,
            ..ready()
        };
        assert_eq!(
            state_verdict(ActionCheck::Click, &hidden, hidden.rect, true),
            Err(NotReady::Hidden)
        );
        let zero = ElementState {
            rect: Some([0.0, 0.0, 0.0, 10.0]),
            ..ready()
        };
        assert_eq!(
            state_verdict(ActionCheck::Click, &zero, zero.rect, true),
            Err(NotReady::Hidden)
        );
        let disabled = ElementState {
            enabled: false,
            ..ready()
        };
        assert_eq!(
            state_verdict(ActionCheck::Click, &disabled, disabled.rect, true),
            Err(NotReady::Disabled)
        );
        let readonly = ElementState {
            editable: false,
            ..ready()
        };
        assert_eq!(
            state_verdict(ActionCheck::Type, &readonly, readonly.rect, true),
            Err(NotReady::NotEditable)
        );
        assert_eq!(
            state_verdict(ActionCheck::Click, &readonly, readonly.rect, true),
            Ok(()),
            "clicking does not need an editable element"
        );
        let moved = ElementState {
            rect: Some([10.0, 25.0, 100.0, 30.0]),
            ..ready()
        };
        assert_eq!(
            state_verdict(ActionCheck::Click, &moved, ready().rect, true),
            Err(NotReady::Moving)
        );
        let tiny_jitter = ElementState {
            rect: Some([10.1, 20.0, 100.0, 30.0]),
            ..ready()
        };
        assert_eq!(
            state_verdict(ActionCheck::Click, &tiny_jitter, ready().rect, true),
            Ok(())
        );
    }

    #[test]
    fn hover_and_show_accept_a_disabled_element_but_not_a_hidden_or_moving_one() {
        let disabled = ElementState {
            enabled: false,
            ..ready()
        };
        for check in [ActionCheck::Hover, ActionCheck::Visible] {
            assert_eq!(state_verdict(check, &disabled, disabled.rect, true), Ok(()));
            let hidden = ElementState {
                visible: false,
                ..ready()
            };
            assert_eq!(
                state_verdict(check, &hidden, hidden.rect, true),
                Err(NotReady::Hidden)
            );
            assert_eq!(
                state_verdict(check, &ready(), None, true),
                Err(NotReady::Moving)
            );
        }
        assert!(ActionCheck::Hover.hit_tests() && ActionCheck::Click.hit_tests());
        assert!(!ActionCheck::Visible.hit_tests() && !ActionCheck::Type.hit_tests());
    }

    #[test]
    fn focus_only_needs_the_element_on_the_page() {
        let hidden_disabled = ElementState {
            connected: true,
            ..ElementState::default()
        };
        assert_eq!(
            state_verdict(ActionCheck::Focus, &hidden_disabled, None, true),
            Ok(())
        );
        assert_eq!(
            state_verdict(ActionCheck::Focus, &ElementState::default(), None, true),
            Err(NotReady::Detached)
        );
    }

    #[test]
    fn waits_default_to_five_seconds_and_are_capped() {
        assert_eq!(clamp_wait_ms(None), 5_000);
        assert_eq!(clamp_wait_ms(Some(0)), 0);
        assert_eq!(clamp_wait_ms(Some(2_500)), 2_500);
        assert_eq!(clamp_wait_ms(Some(u64::MAX)), MAX_WAIT_MS);
        assert_eq!(backoff(0), Duration::ZERO);
        assert_eq!(backoff(1), Duration::from_millis(20));
        assert_eq!(backoff(50), Duration::from_millis(100));
    }

    #[test]
    fn the_click_lands_on_the_centre_of_the_first_real_box() {
        let empty = vec![0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        let quad = vec![10.0, 20.0, 110.0, 20.0, 110.0, 50.0, 10.0, 50.0];
        assert_eq!(click_point(&[empty, quad]), Some((60.0, 35.0)));
        assert_eq!(click_point(&[vec![1.0, 2.0]]), None);
        assert_eq!(click_point(&[]), None);
        assert!(in_viewport((60.0, 35.0), 1280, 800));
        assert!(!in_viewport((60.0, 900.0), 1280, 800));
        assert!(!in_viewport((-1.0, 10.0), 1280, 800));
    }

    #[test]
    fn a_covering_element_is_named_without_its_content() {
        assert_eq!(
            describe_element("div", "", "modal-backdrop fade show", ""),
            "<div class=\"modal-backdrop fade\">"
        );
        assert_eq!(
            describe_element("DIV", "cookie\"><script>", "", "dialog"),
            "<DIV id=\"cookiescript\" role=\"dialog\">"
        );
        let long = describe_element(&"x".repeat(500), &"y".repeat(500), "", "");
        assert!(long.len() < 120, "{long}");
        assert_eq!(describe_element("", "", "", ""), "<element>");
    }

    #[test]
    fn the_timeout_message_says_what_and_why() {
        let msg = timeout_message(
            ActionCheck::Click,
            "button",
            "Save",
            5_000,
            &NotReady::Covered("<div class=\"modal-backdrop\">".into()),
        );
        assert_eq!(
            msg,
            "could not click button 'Save' after waiting 5000 ms: another element covers it: \
             <div class=\"modal-backdrop\">. Close or wait out the overlay, then try again."
        );
        let msg = timeout_message(ActionCheck::Type, "textbox", "", 0, &NotReady::Disabled);
        assert_eq!(
            msg,
            "could not type into textbox after waiting 0 ms: it is disabled."
        );
        let long = timeout_message(
            ActionCheck::Click,
            "link",
            &"n".repeat(500),
            10,
            &NotReady::Hidden,
        );
        assert!(long.len() < 200);
    }
}
