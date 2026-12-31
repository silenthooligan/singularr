//! The owner's rules for what the people who request are told: which updates, by email and on
//! their devices, the look of the mail and its words, a preview and a test. The rules are one
//! row; `notify::service::request_letters` checks and applies them.
//!
//! No address of a person is in any answer.
use super::notifications::{ChannelRefused, refused};
use super::routes::ApiJson;
use super::state::AppState;
use crate::core::auth::Caller;
use crate::core::error::{AppError, AppResult};
use crate::core::schema::ProblemDoc;
use crate::notify::service::request_letters::{self as service, Look};
use crate::notify::service::{ChangeError, TestOutcome};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router, extract::State};
use serde::{Deserialize, Serialize};
use singularr_connector_notifications::letter::{self, Kind, Words};
use std::collections::BTreeMap;
use utoipa::{OpenApi, ToSchema};

const WHAT: &str = "Email to the people who request";

/// The rules as one form saves them.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LetterRules {
    /// The revision these rules were read at. A save over another one is refused.
    pub revision: i64,
    /// The email channel whose mail server sends. Absent: no email.
    pub server: Option<i64>,
    /// Kinds of update told by email.
    pub letters: Vec<String>,
    /// Kinds of update told on a person's own devices.
    pub notices: Vec<String>,
    /// `poster`, `compact`, `plain` or `own`.
    pub look: String,
    /// The owner's own template. It is kept while another look is in use.
    pub own_html: Option<String>,
    /// The owner's words by kind of update. What is absent or empty is the shipped text.
    #[serde(default)]
    pub words: BTreeMap<String, Words>,
}

/// An email channel that can send the letters.
#[derive(Serialize, ToSchema)]
pub struct LetterServer {
    pub id: i64,
    pub name: String,
    /// The sender's address.
    pub from: String,
    pub on: bool,
}

#[derive(Serialize, ToSchema)]
pub struct LetterLookView {
    pub id: &'static str,
    pub label: &'static str,
    /// The template as shipped: something to start one's own from.
    pub html: &'static str,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LetterField {
    pub name: &'static str,
    pub about: &'static str,
    /// Whether a subject, a heading or a message can use it too.
    pub in_words: bool,
}

/// How many of the people who can ask are reached. No names and no addresses.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LetterPeople {
    pub reached: i64,
    pub chose_none: i64,
    /// Their address comes with their next sign-in.
    pub waiting: i64,
}

#[derive(Serialize, ToSchema)]
pub struct LetterView {
    pub rules: LetterRules,
    pub servers: Vec<LetterServer>,
    pub kinds: Vec<Kind>,
    pub looks: Vec<LetterLookView>,
    pub fields: Vec<LetterField>,
    pub people: LetterPeople,
}

/// A letter to look at or to test, saved or not.
#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LetterDraft {
    pub kind: String,
    pub look: String,
    pub own_html: Option<String>,
    #[serde(default)]
    pub words: Words,
    /// Preview only: as a mail program in dark shows it.
    #[serde(default)]
    pub dark: bool,
    /// Test only: the email channel to send it by, to that channel's recipients.
    pub server: Option<i64>,
}

#[derive(Serialize, ToSchema)]
pub struct LetterPreview {
    pub subject: String,
    pub html: String,
    pub text: String,
}

fn reply<T: Serialize>(data: T) -> Response {
    ([(header::CACHE_CONTROL, "no-store")], Json(data)).into_response()
}

impl LetterDraft {
    /// The kind and the look, or why it cannot be a letter.
    fn read(self) -> Result<(&'static Kind, Look, bool, Option<i64>), ChangeError> {
        let look = Look {
            look: self.look,
            own_html: self.own_html,
            words: self.words,
        };
        let errors = service::problems(&self.kind, &look);
        match letter::kind_of(&self.kind) {
            Some(kind) if errors.is_empty() => Ok((kind, look, self.dark, self.server)),
            _ => Err(ChangeError::Invalid(errors)),
        }
    }
}

/// The rules, and what they can be made of: the email channels, the kinds of update, the looks
/// and the fields of a template.
#[utoipa::path(get, path = "/api/v1/requests/letters", tag = "requests",
    responses((status = 200, body = LetterView), (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc)))]
async fn read(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> AppResult<Response> {
    caller.owner_only(WHAT)?;
    let view = s.notify.letter_rules().await?;
    let rules = view.rules;
    Ok(reply(LetterView {
        rules: LetterRules {
            revision: rules.revision,
            server: rules.channel_id,
            letters: rules.letters,
            notices: rules.notices,
            look: rules.look,
            own_html: rules.own_html,
            words: rules.words.0,
        },
        servers: view
            .servers
            .into_iter()
            .map(|(id, name, from, on)| LetterServer { id, name, from, on })
            .collect(),
        kinds: letter::KINDS.to_vec(),
        looks: letter::LOOKS
            .iter()
            .map(|(id, label, html)| LetterLookView { id, label, html })
            .collect(),
        fields: letter::FIELDS
            .iter()
            .map(|(name, about)| LetterField {
                name,
                about,
                in_words: letter::WORD_FIELDS.contains(name),
            })
            .collect(),
        people: LetterPeople {
            reached: view.people.reached,
            chose_none: view.people.chose_none,
            waiting: view.people.waiting,
        },
    }))
}

/// Save the rules. They hold for the updates from now on.
#[utoipa::path(put, path = "/api/v1/requests/letters", tag = "requests", request_body = LetterRules,
    responses((status = 200, body = bool), (status = 422, description = "Nothing was saved: why, by key", body = ChannelRefused),
        (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc),
        (status = 409, description = "The rules changed since they were read", body = ProblemDoc)))]
async fn save(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiJson(r): ApiJson<LetterRules>,
) -> Result<Response, AppError> {
    caller.owner_only(WHAT)?;
    let rules = service::rules_of(
        r.revision, r.server, r.letters, r.notices, r.look, r.own_html, r.words,
    );
    match s.notify.save_letter_rules(rules, &caller.actor()).await {
        Ok(true) => Ok(reply(true)),
        Ok(false) => Ok(super::config::conflict_of(
            "Rules changed",
            "They were saved in another window. Reload them, then make your change again.",
        )),
        Err(e) => refused(e),
    }
}

/// The letter as it would be sent, with a title of this library. Nothing is sent.
#[utoipa::path(post, path = "/api/v1/requests/letters/preview", tag = "requests", request_body = LetterDraft,
    responses((status = 200, body = LetterPreview), (status = 422, description = "Not a letter: why, by key", body = ChannelRefused),
        (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc)))]
async fn preview(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiJson(draft): ApiJson<LetterDraft>,
) -> Result<Response, AppError> {
    caller.owner_only(WHAT)?;
    let (kind, look, dark, _) = match draft.read() {
        Ok(read) => read,
        Err(e) => return refused(e),
    };
    let built = s.notify.preview_letter(kind, &look).await?;
    Ok(reply(LetterPreview {
        html: letter::themed(&built.html, dark),
        subject: built.subject,
        text: built.text,
    }))
}

/// Send the letter once, to the recipients of the email channel. No person who requests gets it.
#[utoipa::path(post, path = "/api/v1/requests/letters/test", tag = "requests", request_body = LetterDraft,
    responses((status = 200, body = TestOutcome), (status = 422, description = "Not a letter: why, by key", body = ChannelRefused),
        (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc), (status = 404, body = ProblemDoc),
        (status = 409, description = "Held after a restore until the owner resumes (`singularr.held`)", body = ProblemDoc),
        (status = 429, description = "Too many tests this minute: `Retry-After` says when", body = ProblemDoc)))]
async fn test(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiJson(draft): ApiJson<LetterDraft>,
) -> Result<Response, AppError> {
    caller.owner_only(WHAT)?;
    let (kind, look, _, server) = match draft.read() {
        Ok(read) => read,
        Err(e) => return refused(e),
    };
    let Some(server) = server else {
        return refused(ChangeError::Invalid(BTreeMap::from([(
            "server".to_string(),
            "Choose an email channel first.".to_string(),
        )])));
    };
    match s
        .notify
        .test_letter(server, kind, &look, &caller.actor())
        .await
    {
        Ok(outcome) => Ok(reply(outcome)),
        Err(e) => refused(e),
    }
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/requests/letters", get(read).put(save))
        .route("/requests/letters/preview", post(preview))
        .route("/requests/letters/test", post(test))
}

#[derive(OpenApi)]
#[openapi(
    paths(read, save, preview, test),
    components(schemas(
        LetterRules,
        LetterServer,
        LetterLookView,
        LetterField,
        LetterPeople,
        LetterView,
        LetterDraft,
        LetterPreview,
        Kind,
        Words
    ))
)]
struct LettersApi;

pub fn openapi() -> utoipa::openapi::OpenApi {
    LettersApi::openapi()
}
