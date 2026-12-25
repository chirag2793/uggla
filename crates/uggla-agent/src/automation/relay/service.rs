//! What differs between Telegram, Slack and Discord: how to read new messages and send one.
//!
//! All three are polled from here, so a server at home needs no public address and no open port.

use std::time::Duration;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::markup::{self, Notation};

const TIMEOUT: Duration = Duration::from_secs(15);
const REFUSED: &str = "the service refused the request";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Service {
    Telegram,
    Slack,
    Discord,
}

pub(crate) const ALL: [Service; 3] = [Service::Telegram, Service::Slack, Service::Discord];

/// A message, or a pressed button, from one person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Incoming {
    pub chat: String,
    pub user: String,
    pub text: String,
    /// The value of a pressed button.
    pub button: Option<String>,
    /// Written by someone else and passed on.
    pub forwarded: bool,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Batch {
    pub messages: Vec<Incoming>,
    pub cursor: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Failed {
    /// The service does not accept the token.
    Token,
    /// The service asks to wait this long.
    Wait(u64),
    Other(&'static str),
}

impl std::fmt::Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Token => f.write_str("the service does not accept the bot token"),
            Self::Wait(s) => write!(f, "the service asks to wait {s} seconds"),
            Self::Other(why) => f.write_str(why),
        }
    }
}

pub(crate) struct Button {
    pub label: &'static str,
    pub value: String,
}

pub(crate) struct Client<'a> {
    pub service: Service,
    pub http: &'a reqwest::Client,
    pub token: &'a str,
    pub base: &'a str,
}

fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

fn with_query(url: &str, query: &[(&str, &str)]) -> Result<reqwest::Url, Failed> {
    reqwest::Url::parse_with_params(url, query)
        .map_err(|_| Failed::Other("the service's address is not valid"))
}

/// Splits a text where a service would refuse it for its length, at a line end if there is one.
pub(crate) fn split(message: &str, max: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest: Vec<char> = message.trim().chars().collect();
    while rest.len() > max {
        let cut = rest[..max]
            .iter()
            .rposition(|c| *c == '\n')
            .filter(|i| *i > max / 2)
            .unwrap_or(max);
        let tail = rest.split_off(cut);
        out.push(rest.iter().collect::<String>().trim_end().to_string());
        rest = tail.into_iter().skip_while(|c| *c == '\n').collect();
    }
    if !rest.is_empty() {
        out.push(rest.into_iter().collect());
    }
    out
}

impl Service {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Telegram => "Telegram",
            Self::Slack => "Slack",
            Self::Discord => "Discord",
        }
    }

    pub const fn base(self) -> &'static str {
        match self {
            Self::Telegram => "https://api.telegram.org",
            Self::Slack => "https://slack.com/api",
            Self::Discord => "https://discord.com/api/v10",
        }
    }

    /// The longest message each takes, with some room.
    const fn longest(self) -> usize {
        match self {
            Self::Telegram => 4_000,
            Self::Slack => 3_500,
            Self::Discord => 1_900,
        }
    }

    /// Slack and Discord bots write first, so they need to know to whom.
    pub const fn needs_person(self) -> bool {
        !matches!(self, Self::Telegram)
    }

    pub const fn has_buttons(self) -> bool {
        matches!(self, Self::Telegram)
    }

    /// Where reading starts: what was sent before now is not for us.
    pub fn cursor_now(self) -> String {
        let ms = Utc::now().timestamp_millis();
        match self {
            // Telegram hands out what waits; an old pairing code has expired anyway.
            Self::Telegram => "0".into(),
            Self::Slack => format!("{}.{:03}000", ms / 1000, ms % 1000),
            // Discord ids carry their time: milliseconds since 2015, shifted by 22 bits.
            Self::Discord => ((ms - 1_420_070_400_000) << 22).to_string(),
        }
    }
}

impl Client<'_> {
    /// One call. An error never carries the address, which for Telegram holds the token.
    async fn call(&self, req: reqwest::RequestBuilder) -> Result<Value, Failed> {
        let req = match self.service {
            Service::Telegram => req,
            Service::Slack => req.bearer_auth(self.token),
            Service::Discord => req.header("authorization", format!("Bot {}", self.token)),
        };
        let res = req
            .timeout(TIMEOUT)
            .send()
            .await
            .map_err(|_| Failed::Other("the service cannot be reached"))?;
        let status = res.status().as_u16();
        let header_wait = res
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok()?.parse::<f64>().ok());
        let body: Value = res.json().await.unwrap_or(Value::Null);
        if status == 429 {
            let wait = body["parameters"]["retry_after"]
                .as_f64()
                .or_else(|| body["retry_after"].as_f64())
                .or(header_wait)
                .unwrap_or(30.0);
            return Err(Failed::Wait(wait.clamp(1.0, 3600.0).ceil() as u64));
        }
        if status == 401 || (self.service == Service::Telegram && status == 404) {
            return Err(Failed::Token);
        }
        if self.service == Service::Slack && body["ok"] != true {
            return Err(match body["error"].as_str() {
                Some("invalid_auth" | "not_authed" | "token_revoked" | "account_inactive") => {
                    Failed::Token
                }
                Some("missing_scope") => Failed::Other(
                    "the Slack app needs the scopes chat:write, im:write and im:history",
                ),
                Some("user_not_found") => Failed::Other("Slack knows no such member"),
                _ => Failed::Other("Slack refused the request"),
            });
        }
        if status >= 300 {
            return Err(Failed::Other(REFUSED));
        }
        Ok(body)
    }

    fn telegram(&self, method: &str) -> String {
        format!("{}/bot{}/{method}", self.base, self.token)
    }

    /// Checks the token and gives the bot's own name.
    pub async fn who(&self) -> Result<String, Failed> {
        Ok(match self.service {
            Service::Telegram => {
                let me = self.call(self.http.get(self.telegram("getMe"))).await?;
                text(&me["result"]["username"])
            }
            Service::Slack => {
                let url = format!("{}/auth.test", self.base);
                text(&self.call(self.http.post(url)).await?["user"])
            }
            Service::Discord => {
                let url = format!("{}/users/@me", self.base);
                text(&self.call(self.http.get(url)).await?["username"])
            }
        })
    }

    /// The direct chat with a person, for services where the bot writes first.
    pub async fn open(&self, person: &str) -> Result<String, Failed> {
        let id = match self.service {
            Service::Telegram => return Ok(person.to_string()),
            Service::Slack => {
                let url = format!("{}/conversations.open", self.base);
                let req = self.http.post(url).json(&json!({ "users": person }));
                text(&self.call(req).await?["channel"]["id"])
            }
            Service::Discord => {
                let url = format!("{}/users/@me/channels", self.base);
                let req = self.http.post(url).json(&json!({ "recipient_id": person }));
                text(&self.call(req).await?["id"])
            }
        };
        if id.is_empty() {
            return Err(Failed::Other("the service opened no chat"));
        }
        Ok(id)
    }

    /// What was written since `cursor`, oldest first. `chat` is the direct chat, where known.
    pub async fn poll(&self, chat: &str, cursor: &str) -> Result<Batch, Failed> {
        match self.service {
            Service::Telegram => self.poll_telegram(cursor).await,
            Service::Slack => self.poll_slack(chat, cursor).await,
            Service::Discord => self.poll_discord(chat, cursor).await,
        }
    }

    async fn poll_telegram(&self, cursor: &str) -> Result<Batch, Failed> {
        let url = with_query(
            &self.telegram("getUpdates"),
            &[
                ("offset", cursor),
                ("timeout", "0"),
                ("allowed_updates", r#"["message","callback_query"]"#),
            ],
        )?;
        let req = self.http.get(url);
        let body = self.call(req).await?;
        let mut batch = Batch {
            cursor: cursor.to_string(),
            ..Batch::default()
        };
        for update in body["result"].as_array().into_iter().flatten() {
            if let Some(id) = update["update_id"].as_i64() {
                batch.cursor = (id + 1).to_string();
            }
            let pressed = &update["callback_query"];
            let message = if pressed.is_object() {
                // Without an answer the button keeps spinning on the person's screen.
                let done = self
                    .http
                    .post(self.telegram("answerCallbackQuery"))
                    .json(&json!({ "callback_query_id": pressed["id"] }));
                let _ = self.call(done).await;
                &pressed["message"]
            } else {
                &update["message"]
            };
            // Only a direct chat: in a group others read along.
            if message["chat"]["type"] != "private" {
                continue;
            }
            let from = if pressed.is_object() {
                &pressed["from"]
            } else {
                &message["from"]
            };
            batch.messages.push(Incoming {
                chat: text(&message["chat"]["id"]),
                user: text(&from["id"]),
                text: if pressed.is_object() {
                    String::new()
                } else {
                    text(&message["text"])
                },
                button: pressed["data"].as_str().map(str::to_string),
                forwarded: message.get("forward_origin").is_some()
                    || message.get("forward_date").is_some(),
            });
        }
        Ok(batch)
    }

    async fn poll_slack(&self, chat: &str, cursor: &str) -> Result<Batch, Failed> {
        let url = format!("{}/conversations.history", self.base);
        let query = [("channel", chat), ("oldest", cursor), ("limit", "50")];
        let req = self.http.get(with_query(&url, &query)?);
        let body = self.call(req).await?;
        let mut batch = Batch {
            cursor: cursor.to_string(),
            ..Batch::default()
        };
        for m in body["messages"].as_array().into_iter().flatten().rev() {
            batch.cursor = text(&m["ts"]);
            if m.get("bot_id").is_some() || m.get("subtype").is_some() {
                continue;
            }
            batch.messages.push(Incoming {
                chat: chat.to_string(),
                user: text(&m["user"]),
                // Slack escapes these three and nothing else.
                text: text(&m["text"])
                    .replace("&lt;", "<")
                    .replace("&gt;", ">")
                    .replace("&amp;", "&"),
                button: None,
                forwarded: m["attachments"].as_array().is_some_and(|a| !a.is_empty()),
            });
        }
        Ok(batch)
    }

    async fn poll_discord(&self, chat: &str, cursor: &str) -> Result<Batch, Failed> {
        let url = format!("{}/channels/{chat}/messages", self.base);
        let query = [("after", cursor), ("limit", "50")];
        let req = self.http.get(with_query(&url, &query)?);
        let body = self.call(req).await?;
        let mut batch = Batch {
            cursor: cursor.to_string(),
            ..Batch::default()
        };
        for m in body.as_array().into_iter().flatten().rev() {
            batch.cursor = text(&m["id"]);
            if m["author"]["bot"] == true {
                continue;
            }
            batch.messages.push(Incoming {
                chat: chat.to_string(),
                user: text(&m["author"]["id"]),
                text: text(&m["content"]),
                button: None,
                forwarded: m["message_snapshots"]
                    .as_array()
                    .is_some_and(|a| !a.is_empty()),
            });
        }
        Ok(batch)
    }

    /// Shows "typing" for a few seconds, where the service has that for bots.
    pub async fn typing(&self, chat: &str) -> Result<(), Failed> {
        let req = match self.service {
            Service::Telegram => self
                .http
                .post(self.telegram("sendChatAction"))
                .json(&json!({ "chat_id": chat, "action": "typing" })),
            Service::Discord => self
                .http
                .post(format!("{}/channels/{chat}/typing", self.base)),
            Service::Slack => return Ok(()),
        };
        self.call(req).await.map(|_| ())
    }

    /// Sends what a bot wrote, with its Markdown in the service's own notation.
    pub async fn write(&self, chat: &str, message: &str) -> Result<(), Failed> {
        let notation = match self.service {
            Service::Telegram => Notation::Html,
            Service::Slack => Notation::Slack,
            // Discord reads Markdown itself.
            Service::Discord => return self.send(chat, message, &[]).await,
        };
        let parts = split(message, self.service.longest());
        for (shown, plain) in markup::translate(&parts, notation).iter().zip(&parts) {
            if shown.trim().is_empty() {
                continue;
            }
            let sent = match notation {
                Notation::Html => {
                    let body = json!({ "chat_id": chat, "text": shown, "parse_mode": "HTML",
                        "link_preview_options": { "is_disabled": true } });
                    let req = self.http.post(self.telegram("sendMessage")).json(&body);
                    self.call(req).await
                }
                Notation::Slack => self.call(self.slack_message(chat, shown, true)).await,
            };
            match sent {
                // An answer that looks plain is better than none.
                Err(Failed::Other(REFUSED)) => self.send(chat, plain, &[]).await?,
                other => {
                    other?;
                }
            }
        }
        Ok(())
    }

    /// `shown` has to be escaped already.
    fn slack_message(&self, chat: &str, shown: &str, mrkdwn: bool) -> reqwest::RequestBuilder {
        self.http
            .post(format!("{}/chat.postMessage", self.base))
            .json(&json!({ "channel": chat, "text": shown, "mrkdwn": mrkdwn,
                "unfurl_links": false, "unfurl_media": false }))
    }

    /// Sends plain text, in parts if it is long. Buttons go under the last part.
    pub async fn send(&self, chat: &str, message: &str, buttons: &[Button]) -> Result<(), Failed> {
        let parts = split(message, self.service.longest());
        let last = parts.len().saturating_sub(1);
        for (i, part) in parts.iter().enumerate() {
            let req = match self.service {
                Service::Telegram => {
                    let mut body = json!({ "chat_id": chat, "text": part,
                        "link_preview_options": { "is_disabled": true } });
                    if i == last && !buttons.is_empty() {
                        let row: Vec<Value> = buttons
                            .iter()
                            .map(|b| json!({ "text": b.label, "callback_data": b.value }))
                            .collect();
                        body["reply_markup"] = json!({ "inline_keyboard": [row] });
                    }
                    self.http.post(self.telegram("sendMessage")).json(&body)
                }
                Service::Slack => {
                    let shown = part
                        .replace('&', "&amp;")
                        .replace('<', "&lt;")
                        .replace('>', "&gt;");
                    self.slack_message(chat, &shown, false)
                }
                Service::Discord => self
                    .http
                    .post(format!("{}/channels/{chat}/messages", self.base))
                    // No pings, and no link previews: a preview fetches the link.
                    .json(&json!({ "content": part, "flags": 4,
                        "allowed_mentions": { "parse": [] } })),
            };
            self.call(req).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_answer_is_split_at_lines_and_loses_nothing() {
        let line = "x".repeat(30);
        let whole = vec![line; 20].join("\n");
        let parts = split(&whole, 100);
        assert!(parts.iter().all(|p| p.chars().count() <= 100));
        assert_eq!(parts.join("\n"), whole);
        assert_eq!(split(&"é".repeat(250), 100).len(), 3);
        assert!(split("  ", 100).is_empty());
    }
}
