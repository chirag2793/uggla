//! "Allow" and "Block" for the sites a bot's computer may reach, over the API.
#![cfg(target_os = "linux")]

mod support;
#[path = "support/app.rs"]
mod test_app;

use serde_json::{Value, json};
use uggla_computer::sandbox::egress_policy_from_rules;

use test_app::App;

/// The sites the bot's computer is limited to; none means every public site is open.
async fn limited_to(app: &App) -> Vec<String> {
    let rules = app.scope.computer().list_egress_rules(app.bot).await;
    egress_policy_from_rules(&rules.unwrap()).allowed_domain_suffixes
}

/// The site and effect of every rule `GET /v1/bots/{id}/egress` lists.
async fn listed(app: &App) -> Vec<(String, String)> {
    let rules = app.get(&format!("/v1/bots/{}/egress", app.bot)).await;
    let text = |v: &Value| v.as_str().unwrap().to_owned();
    rules
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (text(&r["suffix"]), text(&r["effect"])))
        .collect()
}

async fn allow(app: &App, host: &str) -> Value {
    let path = format!("/v1/bots/{}/egress/allow", app.bot);
    let (status, body) = app.post(&path, json!({ "host": host })).await;
    assert_eq!(status, 200, "{body}");
    body
}

async fn put(app: &App, site: &str, effect: &str) {
    let res = app
        .client
        .put(format!("{}/v1/bots/{}/egress", app.base, app.bot))
        .bearer_auth("tok")
        .json(&json!({ "domain_suffix": site, "effect": effect }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
}

async fn remove(app: &App, site: &str) -> u16 {
    app.client
        .delete(format!("{}/v1/bots/{}/egress/{site}", app.base, app.bot))
        .bearer_auth("tok")
        .send()
        .await
        .unwrap()
        .status()
        .as_u16()
}

fn allowed(sites: &[&str]) -> Vec<(String, String)> {
    let rule = |s: &&str| ((*s).to_owned(), "allow".to_owned());
    sites.iter().map(rule).collect()
}

#[tokio::test]
async fn an_allowed_site_is_listed_until_it_is_removed_and_closes_no_other() {
    let app = App::start(false).await;
    let sites = ["example.com", "iana.org", "the-internet.herokuapp.com"];
    for site in sites {
        allow(&app, site).await;
    }
    // The same site again, written another way, is the same rule.
    allow(&app, "Example.com.").await;
    assert_eq!(listed(&app).await, allowed(&sites));
    // The bot could reach every public site before, and still can.
    assert!(limited_to(&app).await.is_empty());

    assert_eq!(remove(&app, "example.com").await, 204);
    assert_eq!(listed(&app).await, allowed(&sites[1..]));
    assert_eq!(remove(&app, "example.com").await, 404);
}

#[tokio::test]
async fn allowing_a_blocked_site_opens_it_and_closes_no_other() {
    let app = App::start(false).await;
    put(&app, "wikipedia.org", "block").await;
    let answer = allow(&app, "en.wikipedia.org").await;
    assert_eq!(answer["changed"], true, "{answer}");
    assert_eq!(listed(&app).await, allowed(&["wikipedia.org"]));
    assert!(limited_to(&app).await.is_empty());
}

#[tokio::test]
async fn a_bot_limited_to_some_sites_stays_limited_and_reaches_every_allowed_one() {
    let app = App::start(false).await;
    allow(&app, "example.com").await;
    put(&app, "github.com", "allow").await;
    allow(&app, "iana.org").await;
    assert_eq!(
        limited_to(&app).await,
        ["example.com", "github.com", "iana.org"]
    );
    // Taking one site off the list must not open the bot to all the others.
    assert_eq!(remove(&app, "github.com").await, 204);
    assert_eq!(limited_to(&app).await, ["example.com", "iana.org"]);
}
