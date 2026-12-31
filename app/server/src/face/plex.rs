//! The Plex sign-in (the plex.tv PIN flow), through `core::outbound`.
//!
//! 1. `POST https://plex.tv/api/v2/pins?strong=true` makes a PIN: an id and a code.
//! 2. The person's browser goes to `https://app.plex.tv/auth#?clientID=..&code=..&forwardUrl=..`,
//!    signs in to Plex there and approves the PIN; Plex sends the browser back to the forward
//!    URL.
//! 3. `GET https://plex.tv/api/v2/pins/{id}` gives the PIN's auth token once approved.
//! 4. `GET https://plex.tv/api/v2/user` with that token names the account: its id and name.
//! 5. For opt-in shared access, GET the viewer's Plex resources. Use only shared server IDs.
//! 6. `DELETE https://plex.tv/api/v2/users/signout` with that token signs it out: the token
//!    is good for nothing after the sign-in.
//!
//! Each sign-in has a client identifier of its own (`session::new_client_id`): every call of
//! one sign-in carries it, and no other sign-in's call does. plex.tv answers a PIN to whoever
//! has its number and its client identifier, so the identifier is known to the browser of that
//! sign-in and to this server alone. The token is used for the account and the sign-out and
//! dropped: it is never stored or logged. The email address plex.tv sends is read only when
//! Plex has confirmed it. It is sealed for the full process at once (`requests::store::letters`)
//! and never logged; where this installation sends no email it is dropped.

use crate::core::outbound::{
    Body, OutRequest, Outbound, OutboundError, PLEX_PIN_PATH, PLEX_SIGN_OUT_PATH, PLEX_TV_HOST,
    encode_component, expect_ok,
};
use serde::Deserialize;

/// What the sign-in pages call Singularr Requests at Plex.
pub const PRODUCT: &str = "Singularr Requests";

#[derive(Debug, thiserror::Error)]
pub enum PlexError {
    #[error(transparent)]
    Outbound(#[from] OutboundError),
    #[error("plex.tv sent an answer that could not be read: {0}")]
    Decode(String),
}

/// A sign-in PIN.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pin {
    pub id: i64,
    pub code: String,
}

/// The Plex account a sign-in named.
#[derive(Clone, PartialEq, Eq)]
pub struct PlexAccount {
    pub id: i64,
    pub username: Option<String>,
    /// Its address, when Plex has confirmed that it is the person's.
    pub email: Option<String>,
}

/// The address is never in a log line.
impl std::fmt::Debug for PlexAccount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlexAccount")
            .field("id", &self.id)
            .field("username", &self.username)
            .field("email", &self.email.as_ref().map(|_| "given"))
            .finish()
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPin {
    id: Option<i64>,
    code: Option<String>,
    auth_token: Option<String>,
}

/// The account as plex.tv sends it. Its address and whether that is confirmed can have any form:
/// a sign-in never fails for them.
#[derive(Deserialize)]
struct RawUser {
    id: Option<i64>,
    username: Option<String>,
    title: Option<String>,
    #[serde(default)]
    email: serde_json::Value,
    #[serde(default)]
    confirmed: serde_json::Value,
}

impl RawUser {
    fn confirmed_email(&self) -> Option<String> {
        let confirmed = self.confirmed == true || self.confirmed == 1;
        let address = self.email.as_str().filter(|_| confirmed)?;
        crate::core::smtp::Mailbox::parse(address)
            .ok()
            .map(|_| address.trim().to_string())
    }
}

pub struct PlexSignIn {
    out: Outbound,
}

impl PlexSignIn {
    pub fn new(out: Outbound) -> PlexSignIn {
        PlexSignIn { out }
    }

    /// The headers of a call of the sign-in whose client identifier is `client`.
    fn headers(client: &str, req: OutRequest) -> OutRequest {
        req.header("Accept", "application/json")
            .header("X-Plex-Client-Identifier", client)
            .header("X-Plex-Product", PRODUCT)
            .header("X-Plex-Version", env!("CARGO_PKG_VERSION"))
    }

    fn decode<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, PlexError> {
        serde_json::from_slice(body).map_err(|e| PlexError::Decode(e.to_string()))
    }

    /// A new PIN for the sign-in whose client identifier is `client`.
    pub async fn create_pin(&self, client: &str) -> Result<Pin, PlexError> {
        let url = format!("https://{PLEX_TV_HOST}{PLEX_PIN_PATH}?strong=true");
        let res = self
            .out
            .send(Self::headers(
                client,
                OutRequest::post(&url, Body::Form(Vec::new())),
            ))
            .await?;
        expect_ok(&url, &res)?;
        let raw: RawPin = Self::decode(&res.body)?;
        match (raw.id, raw.code) {
            (Some(id), Some(code)) if id > 0 && !code.is_empty() => Ok(Pin { id, code }),
            _ => Err(PlexError::Decode(
                "the PIN has no id or no code".to_string(),
            )),
        }
    }

    /// The auth token of a PIN once the person approved it, else `None`. `client` is the
    /// identifier of the sign-in that made the PIN.
    pub async fn pin_token(&self, client: &str, pin_id: i64) -> Result<Option<String>, PlexError> {
        let url = format!("https://{PLEX_TV_HOST}{PLEX_PIN_PATH}/{pin_id}");
        let res = self
            .out
            .send(Self::headers(client, OutRequest::get(&url)))
            .await?;
        if res.status == 404 {
            return Ok(None);
        }
        expect_ok(&url, &res)?;
        let raw: RawPin = Self::decode(&res.body)?;
        Ok(raw.auth_token.filter(|t| !t.trim().is_empty()))
    }

    /// The account a token belongs to. The token is not kept.
    pub async fn account(&self, client: &str, token: &str) -> Result<PlexAccount, PlexError> {
        let url = format!("https://{PLEX_TV_HOST}/api/v2/user");
        let res = self
            .out
            .send(Self::headers(client, OutRequest::get(&url)).header("X-Plex-Token", token))
            .await?;
        expect_ok(&url, &res)?;
        let raw: RawUser = Self::decode(&res.body)?;
        let id = raw
            .id
            .filter(|n| *n > 0)
            .ok_or_else(|| PlexError::Decode("the account has no id".to_string()))?;
        let email = raw.confirmed_email();
        let username = raw
            .username
            .or(raw.title)
            .map(|n| n.trim().to_string())
            .filter(|n| !n.is_empty() && !n.contains('@'));
        Ok(PlexAccount {
            id,
            username,
            email,
        })
    }

    /// Only the viewer's current shared media servers. Ignore addresses, friends,
    /// clients, unaccepted shares and resources the viewer controls. No resource
    /// token or connection is used or returned.
    pub async fn shared_servers(
        &self,
        client: &str,
        token: &str,
    ) -> Result<Vec<String>, PlexError> {
        let url = format!("https://{PLEX_TV_HOST}/api/v2/resources");
        let res = self
            .out
            .send(Self::headers(client, OutRequest::get(&url)).header("X-Plex-Token", token))
            .await?;
        expect_ok(&url, &res)?;
        let rows: Vec<serde_json::Value> = Self::decode(&res.body)?;
        Ok(rows
            .iter()
            .filter(|r| {
                r["owned"] == false
                    && r["product"] == "Plex Media Server"
                    && r["provides"]
                        .as_str()
                        .is_some_and(|v| v.split(',').any(|s| s.trim() == "server"))
                    && r["accessToken"]
                        .as_str()
                        .is_some_and(|v| !v.trim().is_empty())
            })
            .filter_map(|r| r["clientIdentifier"].as_str())
            .filter(|id| {
                !id.is_empty()
                    && id.len() <= 128
                    && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
            .map(str::to_owned)
            .collect())
    }

    pub(super) async fn watchlist_read(
        &self,
        client: &str,
        token: &str,
        path: &str,
    ) -> Result<serde_json::Value, PlexError> {
        let url = format!("https://discover.provider.plex.tv{path}");
        let res = self
            .out
            .send(Self::headers(client, OutRequest::get(&url)).header("X-Plex-Token", token))
            .await?;
        expect_ok(&url, &res)?;
        Self::decode(&res.body)
    }

    /// Sign the token out at plex.tv: it is good for nothing after this. The token is dropped
    /// here.
    pub async fn sign_out(&self, client: &str, token: String) -> Result<(), PlexError> {
        let url = format!("https://{PLEX_TV_HOST}{PLEX_SIGN_OUT_PATH}");
        let res = self
            .out
            .send(Self::headers(client, OutRequest::delete(&url)).header("X-Plex-Token", token))
            .await?;
        expect_ok(&url, &res)?;
        Ok(())
    }

    /// Where the browser approves a PIN of the sign-in whose identifier is `client`, coming
    /// back to `forward_url`.
    pub fn auth_url(client: &str, code: &str, forward_url: &str) -> String {
        format!(
            "https://app.plex.tv/auth#?clientID={}&code={}&forwardUrl={}&context%5Bdevice%5D%5Bproduct%5D={}",
            encode_component(client),
            encode_component(code),
            encode_component(forward_url),
            encode_component(PRODUCT)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::outbound::recorded::Recorded;
    use crate::core::outbound::{Allowlist, Method};

    fn plex(recorded: std::sync::Arc<Recorded>) -> PlexSignIn {
        PlexSignIn::new(Outbound::with_transport(
            Allowlist::for_requests_face(),
            recorded,
        ))
    }

    #[tokio::test]
    async fn only_current_shared_media_servers_can_admit_viewers() {
        let recorded = Recorded::new();
        let url = "https://plex.tv/api/v2/resources";
        recorded.answer(
            Method::Get,
            url,
            200,
            r#"[
                {"product":"Plex Media Server","owned":false,"clientIdentifier":"shared","provides":"server","accessToken":"fixture"},
                {"product":"Plex Media Server","owned":true,"clientIdentifier":"own","provides":"server","accessToken":"fixture"},
                {"product":"Plex Media Server","owned":false,"clientIdentifier":"pending","provides":"server"},
                {"product":"Plex Media Server","owned":false,"clientIdentifier":"client","provides":"player","accessToken":"fixture"},
                {"product":"Plex Media Server","clientIdentifier":"unknown","provides":"server","accessToken":"fixture"},
                {"product":"Other","owned":false,"clientIdentifier":"other","provides":"server","accessToken":"fixture"}
            ]"#,
        );
        let ids = plex(recorded)
            .shared_servers("fixture-client", "viewer-token")
            .await
            .unwrap();
        assert_eq!(ids, ["shared"]);
    }

    #[tokio::test]
    async fn the_pin_flow_names_the_account_and_drops_the_token() {
        let recorded = Recorded::new();
        recorded.answer(
            Method::Post,
            "https://plex.tv/api/v2/pins?strong=true",
            201,
            r#"{"id": 4242, "code": "abcd1234", "authToken": null}"#,
        );
        recorded.answer(
            Method::Get,
            "https://plex.tv/api/v2/pins/4242",
            200,
            r#"{"id": 4242, "code": "abcd1234", "authToken": "plex-token"}"#,
        );
        recorded.answer(Method::Get, "https://plex.tv/api/v2/user", 200, r#"{"id": 1000007, "uuid": "u", "username": "brightfriend", "email": "friend@example.org", "confirmed": true}"#);
        recorded.answer(
            Method::Delete,
            "https://plex.tv/api/v2/users/signout",
            204,
            "",
        );
        let p = plex(recorded.clone());
        let pin = p.create_pin("client-1").await.unwrap();
        assert_eq!(
            pin,
            Pin {
                id: 4242,
                code: "abcd1234".to_string()
            }
        );
        let token = p.pin_token("client-1", pin.id).await.unwrap().unwrap();
        let account = p.account("client-1", &token).await.unwrap();
        assert_eq!(
            account,
            PlexAccount {
                id: 1_000_007,
                username: Some("brightfriend".to_string()),
                email: Some("friend@example.org".to_string())
            }
        );
        assert!(!format!("{account:?}").contains("friend@"));
        p.sign_out("client-1", token).await.unwrap();
        assert_eq!(
            recorded.methods_seen(),
            vec![Method::Post, Method::Get, Method::Get, Method::Delete]
        );
        assert!(recorded.calls_sent().iter().all(|c| {
            c.headers
                .iter()
                .any(|(n, v)| n == "X-Plex-Client-Identifier" && v == "client-1")
        }));
        let url = PlexSignIn::auth_url(
            "client-1",
            &pin.code,
            "https://requests.example.org/signin/plex",
        );
        assert!(url.starts_with("https://app.plex.tv/auth#?clientID=client-1&code=abcd1234&forwardUrl=https%3A%2F%2Frequests.example.org%2Fsignin%2Fplex"));
    }

    /// Only an address that Plex confirmed is the person's own.
    #[test]
    fn an_address_counts_only_when_plex_confirmed_it() {
        let read = |body: &str| {
            serde_json::from_str::<RawUser>(body)
                .unwrap()
                .confirmed_email()
        };
        let given = Some("friend@example.org".to_string());
        assert_eq!(
            read(r#"{"id":7,"email":"friend@example.org","confirmed":true}"#),
            given
        );
        assert_eq!(
            read(r#"{"id":7,"email":"friend@example.org","confirmed":1}"#),
            given
        );
        for none in [
            r#"{"id":7,"email":"friend@example.org","confirmed":false}"#,
            r#"{"id":7,"email":"friend@example.org"}"#,
            r#"{"id":7,"email":"","confirmed":true}"#,
            r#"{"id":7,"email":null,"confirmed":true}"#,
            r#"{"id":7,"email":{"a":1},"confirmed":"yes"}"#,
            r#"{"id":7,"email":"a@example.org, b@example.org","confirmed":true}"#,
        ] {
            assert_eq!(read(none), None, "{none}");
        }
    }

    #[tokio::test]
    async fn a_pin_not_yet_approved_has_no_token() {
        let recorded = Recorded::new();
        recorded.answer(
            Method::Get,
            "https://plex.tv/api/v2/pins/7",
            200,
            r#"{"id": 7, "code": "x", "authToken": null}"#,
        );
        recorded.answer(Method::Get, "https://plex.tv/api/v2/pins/8", 404, "{}");
        let p = plex(recorded);
        assert_eq!(p.pin_token("client-1", 7).await.unwrap(), None);
        assert_eq!(p.pin_token("client-1", 8).await.unwrap(), None);
    }
}
