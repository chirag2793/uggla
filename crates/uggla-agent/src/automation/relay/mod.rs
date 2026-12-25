//! Talking to a bot, and deciding what it may do, from Telegram, Slack or Discord.
//!
//! The owner gives the token of a bot they made on that service and then proves the chat is
//! theirs with a one-time code. From then on only that person in that direct chat is listened
//! to; anyone else gets no answer.
//!
//! What the owner writes is their own message, as in the app. What they forward was written by
//! someone else, so it marks the conversation as holding untrusted content. An approval given
//! here is for one action once, and for actions a stolen phone could turn into real damage
//! (spending, secrets, deleting) the card only says to open the app.
//!
//! Local edition only: a hosted server runs several copies and serves several people, and
//! neither fits a loop that reads one owner's chat.

mod markup;
pub(crate) mod service;

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, put};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use rand::Rng as _;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::time::Instant;
use uggla_core::Edition;
use uggla_store::{
    ApprovalRecord, BotRecord, BotState, MessageRole, OrgScope, RunRecord, RunState, SessionRecord,
};
use uuid::Uuid;

use self::service::{Button, Client, Failed, Incoming, Service};
use super::scheduler::{append_user_message, bot_model};
use super::{derived_id, external};
use crate::api::{
    ApiError, ApiState, AuthPrincipal, DecideApprovalReq, GovernanceHandles, append_audit,
    authenticate, decide, owner_subject, start_session_run, stop_run, token_org_id,
};
use crate::error::AgentError;
use crate::loops::{clip, get_doc, put_doc};

const POLL_EVERY: Duration = Duration::from_secs(3);
const REST_AFTER_ERROR: Duration = Duration::from_secs(60);
const CONFIG_KIND: &str = "relay.config";
const STATE_KIND: &str = "relay.state";
const CARD_KIND: &str = "relay.card";
const CODE_MINUTES: i64 = 15;
const MAX_MESSAGE: usize = 8_000;
const MAX_WAITING: usize = 20;
/// Risk classes that can be approved from a chat. Everything else needs the app.
const BY_CHAT: [&str; 3] = ["read", "external_write", "send"];

const HELP: &str = "Write to talk to your bot.\n\
/bots: your bots\n\
/bot NAME: talk to another one\n\
/new: start a new conversation\n\
/stop: stop what it is doing\n\
/pending: what waits for your approval\n\
approve CODE or deny CODE: decide one";

/// What the owner set. Written only by the API.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Config {
    /// New with every change that needs pairing again.
    id: Uuid,
    token: String,
    /// The bot's name on the service.
    account: String,
    /// The owner's member id, for services where the bot writes first.
    person: Option<String>,
    /// Where the bot's requests go, if not to the service's own address.
    api_url: Option<String>,
    bot_id: Uuid,
    /// Whether actions can be approved from this chat.
    approvals: bool,
    /// Whether what bots tell the person through `notify` comes here too.
    notifications: bool,
    code: String,
    code_until: DateTime<Utc>,
}

/// What the loop knows. Written only by the loop, and worth nothing under another [`Config`].
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Progress {
    config: Uuid,
    cursor: String,
    /// The direct chat, once known.
    chat: String,
    /// The person who gave the code. Nobody else is listened to.
    user: Option<String>,
    /// Another bot chosen with /bot.
    bot_id: Option<Uuid>,
    session: Option<Uuid>,
    waiting: Vec<Uuid>,
    trouble: Option<String>,
    /// Something other than the code was sent while waiting for it. The chat gets no answer, so
    /// the app says it.
    #[serde(default)]
    missed: bool,
}

fn doc_id(service: Service) -> Uuid {
    derived_id(b"uggla-relay-v1", &[service.name().as_bytes()])
}

async fn config_of(scope: &dyn OrgScope, service: Service) -> Result<Option<Config>, AgentError> {
    get_doc(scope, CONFIG_KIND, doc_id(service)).await
}

async fn progress_of(
    scope: &dyn OrgScope,
    service: Service,
    config: &Config,
) -> Result<Option<Progress>, AgentError> {
    Ok(get_doc::<Progress>(scope, STATE_KIND, doc_id(service))
        .await?
        .filter(|p| p.config == config.id))
}

fn http() -> Result<reqwest::Client, AgentError> {
    uggla_llm::adapters::tls13_http_client().map_err(|e| AgentError::ToolFailed(e.to_string()))
}

impl Config {
    fn client<'a>(&'a self, service: Service, http: &'a reqwest::Client) -> Client<'a> {
        Client {
            service,
            http,
            token: &self.token,
            base: self.api_url.as_deref().unwrap_or(service.base()),
        }
    }
}

// ---- the loop ------------------------------------------------------------------------------

/// Reads and answers the owner's chats until the server stops. Runs in the server process only,
/// because each service gives a message to one reader.
pub(crate) async fn run_loop(state: ApiState, gov: Arc<GovernanceHandles>) {
    if state.edition != Edition::Local {
        return;
    }
    let mut ticks = tokio::time::interval(POLL_EVERY);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut resting: HashMap<Service, Instant> = HashMap::new();
    loop {
        ticks.tick().await;
        for service in service::ALL {
            if resting.get(&service).is_some_and(|t| *t > Instant::now()) {
                continue;
            }
            if let Err(rest) = pass(&state, &gov, service).await {
                resting.insert(service, Instant::now() + rest);
            }
        }
    }
}

/// One pass over every service. The server does this on a timer.
pub async fn run_relays_once(state: &ApiState, gov: &Arc<GovernanceHandles>) {
    for service in service::ALL {
        let _ = pass(state, gov, service).await;
    }
}

/// One pass over one service; an error says how long to leave it alone.
async fn pass(
    state: &ApiState,
    gov: &Arc<GovernanceHandles>,
    service: Service,
) -> Result<(), Duration> {
    let org_id = token_org_id(state.edition);
    let Ok(scope) = state.store.scope(org_id).await else {
        return Err(REST_AFTER_ERROR);
    };
    let scope = scope.as_ref();
    let config = match config_of(scope, service).await {
        Ok(Some(config)) => config,
        Ok(None) => return Ok(()),
        Err(err) => {
            tracing::warn!(%err, service = service.name(), "could not read the chat settings");
            return Err(REST_AFTER_ERROR);
        }
    };
    let Ok(http) = http() else {
        return Err(REST_AFTER_ERROR);
    };
    let known = progress_of(scope, service, &config).await.ok().flatten();
    let mut chat = Chat {
        state,
        gov,
        scope,
        principal: AuthPrincipal {
            org_id,
            subject_id: owner_subject(org_id),
            residency: crate::runtime::residency_from_env(),
        },
        service,
        client: config.client(service, &http),
        config: &config,
        progress: known.unwrap_or_else(|| Progress {
            config: config.id,
            cursor: service.cursor_now(),
            chat: String::new(),
            user: None,
            bot_id: None,
            session: None,
            waiting: Vec::new(),
            trouble: None,
            missed: false,
        }),
    };
    let before = chat.progress.trouble.clone();
    let (rest, trouble) = match chat.step().await {
        Ok(()) => (None, None),
        Err(Trouble::Service(failed)) => {
            let rest = match failed {
                Failed::Wait(secs) => Duration::from_secs(secs),
                _ => REST_AFTER_ERROR,
            };
            (Some(rest), Some(failed.to_string()))
        }
        Err(Trouble::Here(why)) => (Some(REST_AFTER_ERROR), Some(why)),
    };
    if trouble != before {
        if let Some(why) = &trouble {
            tracing::warn!(service = service.name(), why, "the chat relay has trouble");
        }
        chat.progress.trouble = trouble;
        let _ = chat.save().await;
    }
    rest.map_or(Ok(()), Err)
}

enum Trouble {
    Service(Failed),
    Here(String),
}

impl From<Failed> for Trouble {
    fn from(f: Failed) -> Self {
        Self::Service(f)
    }
}

impl From<AgentError> for Trouble {
    fn from(e: AgentError) -> Self {
        Self::Here(e.to_string())
    }
}

impl From<uggla_store::StoreError> for Trouble {
    fn from(e: uggla_store::StoreError) -> Self {
        Self::Here(e.to_string())
    }
}

struct Chat<'a> {
    state: &'a ApiState,
    gov: &'a Arc<GovernanceHandles>,
    scope: &'a dyn OrgScope,
    principal: AuthPrincipal,
    service: Service,
    client: Client<'a>,
    config: &'a Config,
    progress: Progress,
}

/// How a person names an approval: short enough to type.
fn code_of(id: Uuid) -> String {
    id.simple().to_string()[..6].to_uppercase()
}

impl Chat<'_> {
    async fn save(&self) -> Result<(), AgentError> {
        put_doc(self.scope, STATE_KIND, doc_id(self.service), &self.progress).await
    }

    async fn say(&self, text: &str) -> Result<(), Trouble> {
        Ok(self.client.send(&self.progress.chat, text, &[]).await?)
    }

    async fn step(&mut self) -> Result<(), Trouble> {
        if self.progress.chat.is_empty()
            && let Some(person) = &self.config.person
        {
            // The code goes to the app's screen, never into the chat: whoever sends it back has
            // seen both.
            self.progress.chat = self.client.open(person).await?;
            self.save().await?;
            self.say("Hello! Send me the code that Uggla shows you.")
                .await?;
        }
        let batch = self
            .client
            .poll(&self.progress.chat, &self.progress.cursor)
            .await?;
        if batch.cursor != self.progress.cursor {
            // Moved on first: after a crash a message is lost, but none is obeyed twice.
            self.progress.cursor = batch.cursor;
            self.save().await?;
        }
        for message in batch.messages {
            match &self.progress.user {
                None => self.pair(&message).await?,
                Some(user) if *user == message.user && self.progress.chat == message.chat => {
                    self.hear(&message).await?;
                }
                // Somebody else found the bot. It does not even say that it is there.
                Some(_) => {}
            }
        }
        if self.progress.user.is_some() {
            self.report().await?;
            if self.config.approvals {
                self.show_cards().await?;
            }
        }
        Ok(())
    }

    async fn pair(&mut self, m: &Incoming) -> Result<(), Trouble> {
        if self.config.person.as_ref().is_some_and(|p| *p != m.user) {
            return Ok(());
        }
        let said = m.text.trim();
        // Telegram's own link to a bot sends the code this way.
        let said = said.strip_prefix("/start ").unwrap_or(said).trim();
        let right =
            Utc::now() < self.config.code_until && said.eq_ignore_ascii_case(&self.config.code);
        if !right {
            if !self.progress.missed {
                self.progress.missed = true;
                self.save().await?;
            }
            return Ok(());
        }
        self.progress.user = Some(m.user.clone());
        self.progress.chat.clone_from(&m.chat);
        self.save().await?;
        let what = format!("relay.paired {}", self.service.name());
        if let Err(err) = append_audit(self.scope, &self.principal, &what, &m.user).await {
            tracing::warn!(err = err.message(), "could not audit a paired chat");
        }
        self.say(&format!("Paired. Only you can use me here.\n\n{HELP}"))
            .await
    }

    async fn hear(&mut self, m: &Incoming) -> Result<(), Trouble> {
        if let Some(value) = &m.button {
            let Some((verb, id)) = value.split_once(':') else {
                return Ok(());
            };
            let Ok(id) = Uuid::parse_str(id) else {
                return Ok(());
            };
            return self.decide(&[id], verb == "a").await;
        }
        let text = m.text.trim();
        if text.is_empty() {
            return self.say("I can only read text here.").await;
        }
        if m.forwarded {
            let session = self.session().await?;
            let source = format!("forwarded in {}", self.service.name());
            let note = external(&source, &clip(text, MAX_MESSAGE));
            append_user_message(self.scope, session.id, &note, true)
                .await
                .map_err(|e| Trouble::Here(e.to_string()))?;
            return self
                .say("I kept that as something somebody else wrote. What should I do with it?")
                .await;
        }
        let bare = text.strip_prefix('/').unwrap_or(text);
        let (verb, rest) = bare.split_once(char::is_whitespace).unwrap_or((bare, ""));
        // Telegram adds the bot's name to a command picked from its menu.
        let verb = verb.split('@').next().unwrap_or(verb).to_lowercase();
        let rest = rest.trim();
        if (verb == "approve" || verb == "deny")
            && rest.len() == 6
            && rest.chars().all(|c| c.is_ascii_hexdigit())
        {
            let found: Vec<Uuid> = self
                .scope
                .approvals()
                .list_pending()
                .await?
                .into_iter()
                .map(|a| a.id)
                .filter(|id| code_of(*id).eq_ignore_ascii_case(rest))
                .collect();
            return self.decide(&found, verb == "approve").await;
        }
        if !text.starts_with('/') {
            return self.talk(text).await;
        }
        match verb.as_str() {
            "start" | "help" => self.say(HELP).await,
            "bots" => {
                let mut out = String::from("Your bots:");
                let now = self.bot().await?.map(|b| b.id);
                for bot in self.scope.bots().list(false).await? {
                    let mark = if Some(bot.id) == now {
                        " (this one)"
                    } else {
                        ""
                    };
                    let _ = write!(out, "\n{}{mark}", bot.name);
                }
                self.say(&out).await
            }
            "bot" => {
                let bots = self.scope.bots().list(false).await?;
                let Some(bot) = bots.iter().find(|b| b.name.eq_ignore_ascii_case(rest)) else {
                    return self
                        .say("I know no bot of that name. /bots lists them.")
                        .await;
                };
                self.progress.bot_id = Some(bot.id);
                self.progress.session = None;
                self.save().await?;
                self.say(&format!("You are talking to {} now.", bot.name))
                    .await
            }
            "new" => {
                self.progress.session = None;
                self.save().await?;
                self.say("A new conversation. What is it about?").await
            }
            "stop" => {
                let running = std::mem::take(&mut self.progress.waiting);
                self.save().await?;
                for run in &running {
                    if let Err(err) = stop_run(self.state, self.gov, self.scope, *run).await {
                        tracing::warn!(err = err.message(), "could not stop a run from a chat");
                    }
                }
                self.say(if running.is_empty() {
                    "Nothing is running."
                } else {
                    "Stopped."
                })
                .await
            }
            "pending" => {
                let pending = self.scope.approvals().list_pending().await?;
                if pending.is_empty() {
                    return self.say("Nothing waits for you.").await;
                }
                for a in pending.iter().take(10) {
                    self.card(a).await?;
                }
                Ok(())
            }
            _ => self.say(HELP).await,
        }
    }

    // ---- talking -----------------------------------------------------------------------

    async fn bot(&self) -> Result<Option<BotRecord>, Trouble> {
        let id = self.progress.bot_id.unwrap_or(self.config.bot_id);
        Ok(self
            .scope
            .bots()
            .get(id)
            .await?
            .filter(|b| b.state == BotState::Active))
    }

    async fn session(&mut self) -> Result<SessionRecord, Trouble> {
        if let Some(id) = self.progress.session
            && let Some(session) = self.scope.sessions().get(id).await?
        {
            return Ok(session);
        }
        let session = SessionRecord {
            id: Uuid::new_v4(),
            org_id: self.scope.org_id(),
            bot_id: self.progress.bot_id.unwrap_or(self.config.bot_id),
            subject_id: self.principal.subject_id,
            title: Some(format!("From {}", self.service.name())),
            created_at: Utc::now(),
        };
        self.scope.sessions().create(session.clone()).await?;
        self.progress.session = Some(session.id);
        self.save().await?;
        Ok(session)
    }

    async fn talk(&mut self, text: &str) -> Result<(), Trouble> {
        let Some(bot) = self.bot().await? else {
            return self
                .say("That bot is not active. /bots lists the others.")
                .await;
        };
        let Some(model) = bot_model(&bot) else {
            return self
                .say("That bot has no model yet. Choose one in Uggla.")
                .await;
        };
        if text.chars().count() > MAX_MESSAGE {
            return self
                .say("That is too long for me here. Send it in Uggla.")
                .await;
        }
        let session = self.session().await?;
        let started = start_session_run(
            self.state,
            self.gov,
            self.scope,
            &self.principal,
            &session,
            text,
            &model,
            None,
        )
        .await;
        match started {
            Ok(run) => {
                if !self.progress.waiting.contains(&run.run_id) {
                    self.progress.waiting.push(run.run_id);
                    let over = self.progress.waiting.len().saturating_sub(MAX_WAITING);
                    self.progress.waiting.drain(..over);
                }
                Ok(self.save().await?)
            }
            Err(err) => {
                self.say(&format!("That did not start: {}", err.message()))
                    .await
            }
        }
    }

    /// Sends the answers of runs that have ended.
    async fn report(&mut self) -> Result<(), Trouble> {
        let mut busy = false;
        for id in self.progress.waiting.clone() {
            let Some(run) = self.scope.runs().get(id).await? else {
                self.progress.waiting.retain(|w| *w != id);
                continue;
            };
            let text = match run.state {
                RunState::Completed => self.answer(&run).await?,
                RunState::Failed => "That did not work out. Uggla shows what happened.".into(),
                RunState::Cancelled => "That was stopped.".into(),
                RunState::NeedsAttention => "This one needs you. Open Uggla to see why.".into(),
                RunState::Queued | RunState::Running => {
                    busy = true;
                    continue;
                }
                _ => continue,
            };
            self.progress.waiting.retain(|w| *w != id);
            self.save().await?;
            self.client.write(&self.progress.chat, &text).await?;
        }
        if busy {
            // Only a sign that it is working: without it the answer still comes.
            let _ = self.client.typing(&self.progress.chat).await;
        }
        Ok(())
    }

    /// The last words of a run, and the question it ended with.
    async fn answer(&self, run: &RunRecord) -> Result<String, Trouble> {
        let mut said = String::new();
        let mut after = 0;
        loop {
            let page = self
                .scope
                .messages()
                .list_paginated(run.session_id, after, 200)
                .await?;
            let Some(last) = page.last() else { break };
            after = last.seq;
            for m in page.iter().filter(|m| m.role == MessageRole::Assistant) {
                let plain = self.scope.unseal_interim(&m.content_enc)?;
                said = String::from_utf8_lossy(&plain).into_owned();
            }
        }
        for step in self.scope.steps().list_steps(run.id).await? {
            let Some(sealed) = step.result_enc else {
                continue;
            };
            let plain = self.scope.unseal_interim(&sealed)?;
            let Ok(result) = serde_json::from_slice::<crate::checkpoint::StepResult>(&plain) else {
                continue;
            };
            for call in &result.tool_calls {
                if call.name != crate::ask_user::ASK_USER_TOOL {
                    continue;
                }
                let args = serde_json::from_str(&call.arguments_json).unwrap_or(Value::Null);
                if let Some(q) = crate::ask_user::parse_question(&args) {
                    let _ = write!(said, "\n\n{}", q.text);
                    for option in &q.options {
                        let _ = write!(said, "\n- {option}");
                    }
                }
            }
        }
        let said = said.trim();
        Ok(if said.is_empty() {
            "Done.".into()
        } else {
            said.to_string()
        })
    }

    // ---- approvals ---------------------------------------------------------------------

    async fn show_cards(&self) -> Result<(), Trouble> {
        for a in self.scope.approvals().list_pending().await? {
            let own = derived_id(
                b"uggla-relay-card-v1",
                &[a.id.as_bytes(), self.config.id.as_bytes()],
            );
            if get_doc::<bool>(self.scope, CARD_KIND, own).await?.is_some() {
                continue;
            }
            self.card(&a).await?;
            put_doc(self.scope, CARD_KIND, own, &true).await?;
        }
        Ok(())
    }

    async fn card(&self, a: &ApprovalRecord) -> Result<(), Trouble> {
        let who = match self.scope.runs().get(a.run_id).await? {
            Some(run) => self.scope.bots().get(run.bot_id).await?.map(|b| b.name),
            None => None,
        };
        let mut text = format!(
            "{} asks: may I do this?\n\n{}\n",
            who.as_deref().unwrap_or("A bot"),
            clip(&crate::output_mask::masked(&a.summary), 2_500)
        );
        if a.tainted {
            text.push_str(
                "\nCareful: it has read content from outside, which may have asked for this.",
            );
        }
        if !self.config.approvals || !BY_CHAT.contains(&a.risk_class.as_str()) {
            text.push_str("\nThis one is decided in Uggla.");
            return self.say(&text).await;
        }
        let buttons = [
            Button {
                label: "Approve once",
                value: format!("a:{}", a.id),
            },
            Button {
                label: "Deny",
                value: format!("d:{}", a.id),
            },
        ];
        if self.service.has_buttons() {
            return Ok(self
                .client
                .send(&self.progress.chat, &text, &buttons)
                .await?);
        }
        let code = code_of(a.id);
        let _ = write!(text, "\nAnswer: approve {code} or deny {code}");
        self.say(&text).await
    }

    async fn decide(&self, found: &[Uuid], approve: bool) -> Result<(), Trouble> {
        if !self.config.approvals {
            return self.say("Approvals are decided in Uggla.").await;
        }
        let [id] = found else {
            return self
                .say("I do not see that one. /pending shows what waits.")
                .await;
        };
        let Some(a) = self.scope.approvals().get(*id).await? else {
            return self.say("I do not see that one.").await;
        };
        if a.state != "pending" {
            return self.say(&format!("That one is already {}.", a.state)).await;
        }
        // Saying no is always possible.
        if approve && !BY_CHAT.contains(&a.risk_class.as_str()) {
            return self.say("This one can only be approved in Uggla.").await;
        }
        let req = DecideApprovalReq {
            approve,
            scope: "once".into(),
            request_hash_hex: Some(hex::encode(a.request_hash)),
            tool_glob: None,
            origin_matcher: None,
        };
        let done = decide(self.state, self.gov, self.scope, &self.principal, *id, &req).await;
        match done {
            Ok(_) => {
                let what = format!("approval.by_{}", self.service.name().to_lowercase());
                if let Err(err) =
                    append_audit(self.scope, &self.principal, &what, &id.to_string()).await
                {
                    tracing::warn!(err = err.message(), "could not audit a chat decision");
                }
                self.say(if approve {
                    "Approved, once."
                } else {
                    "Denied."
                })
                .await
            }
            Err(err) => self.say(&format!("Not decided: {}", err.message())).await,
        }
    }
}

/// Sends a notification to every paired chat that wants them. Returns each service with whether
/// it arrived.
pub(super) async fn tell(scope: &dyn OrgScope, message: &str) -> Vec<(&'static str, bool)> {
    let mut out = Vec::new();
    for service in service::ALL {
        let Ok(Some(config)) = config_of(scope, service).await else {
            continue;
        };
        let Ok(Some(progress)) = progress_of(scope, service, &config).await else {
            continue;
        };
        if !config.notifications || progress.user.is_none() {
            continue;
        }
        let Ok(http) = http() else { continue };
        let sent = config
            .client(service, &http)
            .write(&progress.chat, message)
            .await;
        if let Err(err) = &sent {
            tracing::warn!(%err, service = service.name(), "a notification did not arrive");
        }
        out.push((
            match service {
                Service::Telegram => "telegram",
                Service::Slack => "slack_chat",
                Service::Discord => "discord",
            },
            sent.is_ok(),
        ));
    }
    out
}

// ---- settings ------------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct SaveReq {
    /// Left out to keep the one that is saved.
    token: Option<String>,
    person: Option<String>,
    api_url: Option<String>,
    bot_id: Uuid,
    #[serde(default)]
    approvals: bool,
    #[serde(default)]
    notifications: bool,
    /// Pair again, for example with another phone.
    #[serde(default)]
    pair_again: bool,
}

fn failed(e: impl std::fmt::Display) -> ApiError {
    ApiError::internal(e.to_string())
}

fn local_only(state: &ApiState) -> Result<(), ApiError> {
    if state.edition == Edition::Local {
        Ok(())
    } else {
        Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "chat apps are available in the local edition",
        ))
    }
}

async fn view(scope: &dyn OrgScope, service: Service) -> Result<Value, ApiError> {
    let Some(c) = config_of(scope, service).await.map_err(failed)? else {
        return Ok(json!({ "service": service, "connected": false }));
    };
    let p = progress_of(scope, service, &c).await.map_err(failed)?;
    let paired = p.as_ref().is_some_and(|p| p.user.is_some());
    let waits = !paired && Utc::now() < c.code_until;
    Ok(json!({
        "service": service,
        "connected": true,
        "account": c.account,
        "person": c.person,
        "api_url": c.api_url,
        "bot_id": c.bot_id,
        "approvals": c.approvals,
        "notifications": c.notifications,
        "paired": paired,
        "code": waits.then_some(c.code),
        "code_until": waits.then_some(c.code_until),
        "missed": waits && p.as_ref().is_some_and(|p| p.missed),
        "trouble": p.and_then(|p| p.trouble),
    }))
}

async fn list(
    State(state): State<ApiState>,
    headers: HeaderMap,
) -> Result<Json<Vec<Value>>, ApiError> {
    let (_p, scope) = authenticate(&state, &headers).await?;
    local_only(&state)?;
    let mut out = Vec::new();
    for service in service::ALL {
        out.push(view(scope.as_ref(), service).await?);
    }
    Ok(Json(out))
}

/// Letters and digits that are not mistaken for one another.
fn new_code() -> String {
    const LETTERS: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";
    let mut rng = rand::rngs::OsRng;
    (0..10)
        .map(|_| char::from(LETTERS[rng.gen_range(0..LETTERS.len())]))
        .collect()
}

/// The token goes to this address, so it must be the service's own, or a relay on this machine.
fn checked_url(url: &str) -> Result<String, ApiError> {
    let parsed = reqwest::Url::parse(url)
        .map_err(|_| ApiError::bad_request("`api_url` is not an address"))?;
    let here = matches!(parsed.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
    if parsed.scheme() != "https" && !(here && parsed.scheme() == "http") {
        return Err(ApiError::bad_request("`api_url` must start with https://"));
    }
    Ok(url.trim_end_matches('/').to_string())
}

fn filled(value: Option<String>) -> Option<String> {
    value
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

async fn save(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(service): Path<Service>,
    Json(req): Json<SaveReq>,
) -> Result<Json<Value>, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    local_only(&state)?;
    let scope = scope.as_ref();
    let old = config_of(scope, service).await.map_err(failed)?;
    let api_url = filled(req.api_url).map(|u| checked_url(&u)).transpose()?;
    let person = filled(req.person);
    if service.needs_person() {
        let fits = person
            .as_ref()
            .is_some_and(|p| p.len() <= 32 && p.chars().all(|c| c.is_ascii_alphanumeric()));
        if !fits {
            return Err(ApiError::bad_request(
                "`person` must be your member id, such as U024BE7LH in Slack",
            ));
        }
    }
    if scope.bots().get(req.bot_id).await?.is_none() {
        return Err(ApiError::not_found("bot not found"));
    }
    let given = filled(req.token);
    let token = match (&given, &old) {
        (Some(token), _) => token.clone(),
        // Kept only for the same address: another one must not be handed a saved token.
        (None, Some(old)) if old.api_url == api_url => old.token.clone(),
        _ => return Err(ApiError::bad_request("the bot token is needed")),
    };
    if token.len() > 300 || !token.chars().all(|c| c.is_ascii_graphic() && c != '/') {
        return Err(ApiError::bad_request("that is not a bot token"));
    }
    let same = old
        .as_ref()
        .is_some_and(|o| o.token == token && o.person == person && o.api_url == api_url);
    let mut config = Config {
        id: Uuid::new_v4(),
        token,
        account: String::new(),
        person,
        api_url,
        bot_id: req.bot_id,
        approvals: req.approvals,
        notifications: req.notifications,
        code: new_code(),
        code_until: Utc::now() + chrono::Duration::minutes(CODE_MINUTES),
    };
    match old.filter(|_| same) {
        Some(old) => {
            config.account = old.account;
            if !req.pair_again {
                (config.id, config.code, config.code_until) = (old.id, old.code, old.code_until);
            }
        }
        None => {
            let http = http().map_err(failed)?;
            config.account = config
                .client(service, &http)
                .who()
                .await
                .map_err(|e| ApiError::bad_request(e.to_string()))?;
        }
    }
    put_doc(scope, CONFIG_KIND, doc_id(service), &config)
        .await
        .map_err(failed)?;
    append_audit(scope, &principal, "relay.save", service.name()).await?;
    Ok(Json(view(scope, service).await?))
}

async fn remove(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(service): Path<Service>,
) -> Result<StatusCode, ApiError> {
    let (principal, scope) = authenticate(&state, &headers).await?;
    let docs = scope.loop_docs();
    docs.delete(CONFIG_KIND, doc_id(service)).await?;
    docs.delete(STATE_KIND, doc_id(service)).await?;
    append_audit(scope.as_ref(), &principal, "relay.remove", service.name()).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) fn routes() -> Router<ApiState> {
    Router::new()
        .route("/v1/settings/chat-apps", get(list))
        .route("/v1/settings/chat-apps/{service}", put(save).delete(remove))
}
