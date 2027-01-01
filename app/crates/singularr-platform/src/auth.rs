//! Who is calling, and what they may do.
//!
//! Two kinds of caller exist:
//!
//! - The owner: a browser session through the edge. An authenticating proxy puts the
//!   signed-in address in `X-Auth-Request-Email`; `identity::strip_untrusted_identity` has
//!   already removed that header from every request that did not come from the edge, so a
//!   header that is still there can be trusted. The address must be listed in
//!   `SINGULARR_OWNER_EMAILS`. The owner may do everything.
//! - A program: `Authorization: Bearer mq_<key>`. Keys are stored as a SHA-256 hash and
//!   compared in constant time. A key reads; its grants, chosen when the owner made it, say
//!   what more it may do ([`Caller::may`]). One with full control does what the owner does
//!   ([`Caller::owner_only`]), but no key makes, widens or revokes a key, or reaches the owner's
//!   sign-in ([`Caller::signed_in`]).

use super::error::AppError;
use super::identity::{Allowlist, IDENTITY_HEADERS};
use super::model::{Area, Grant, GrantableArea, Need, Whoami, check_grants, covers, normalized};
use super::store;
use axum::extract::FromRequestParts;
use axum::http::HeaderMap;
use axum::http::request::Parts;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use subtle::ConstantTimeEq;

pub const KEY_MARK: &str = "mq_";
/// Characters of the key after `mq_` that are stored in the clear to find the row.
pub const PREFIX_LEN: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Caller {
    Owner {
        email: String,
    },
    Key {
        id: i64,
        name: String,
        /// What it may do beyond reading, as stored (normalized).
        grants: Vec<Grant>,
    },
}

/// The caller the read check left in the request. A handler that takes it refuses a request
/// without one (401): a router merged without the check answers nobody.
impl<S: Send + Sync> FromRequestParts<S> for Caller {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        parts
            .extensions
            .get::<Caller>()
            .cloned()
            .ok_or(AppError::Unauthorized)
    }
}

impl Caller {
    /// The one check: a caller may do a thing when it is the owner, or a key whose grants cover
    /// it. The integration's own access still decides an act: that is the act's own check.
    pub fn allows(&self, need: Need) -> bool {
        match self {
            Caller::Owner { .. } => true,
            Caller::Key { grants, .. } => covers(grants, &need),
        }
    }

    /// [`Caller::allows`] as an answer: 403 `singularr.forbidden` naming the grant it lacks.
    pub fn may(&self, need: Need) -> Result<(), AppError> {
        if self.allows(need) {
            return Ok(());
        }
        let area = need.area.as_str();
        let holds = match self {
            Caller::Key { grants, .. } => covers(grants, &Need::read(need.area)),
            Caller::Owner { .. } => true,
        };
        Err(AppError::Forbidden(match need.does {
            Some((integration, action)) if holds => {
                format!("This key's `{area}` grant does not cover `{integration}: {action}`.")
            }
            _ => format!("This key has no `{area}` grant."),
        }))
    }

    /// The owner, or a key the owner gave full control: it sees and does what the owner does.
    pub fn full(&self) -> bool {
        match self {
            Caller::Owner { .. } => true,
            Caller::Key { grants, .. } => grants.iter().any(|g| g.area == Area::Full),
        }
    }

    /// What is the owner's: no area holds it, `all` neither. 403 for every key but one with full
    /// control.
    pub fn owner_only(&self, what: &str) -> Result<(), AppError> {
        if self.full() {
            return Ok(());
        }
        Err(AppError::Forbidden(format!(
            "{what} are the owner's alone, or a key's with full control."
        )))
    }

    /// What no key does, full control or not, so a key that leaks can always be stopped: making,
    /// widening and revoking keys, the owner's sign-in, reading a stored password.
    pub fn signed_in(&self, what: &str) -> Result<(), AppError> {
        match self {
            Caller::Owner { .. } => Ok(()),
            Caller::Key { .. } => Err(AppError::Forbidden(format!(
                "{what} are the signed-in owner's alone: a key never makes, widens or revokes a key."
            ))),
        }
    }

    /// The journal's `actor` for something this caller did: `user:<address>`, or [`key_actor`].
    pub fn actor(&self) -> String {
        match self {
            Caller::Owner { email } => format!("user:{email}"),
            Caller::Key { id, name, .. } => key_actor(*id, name, self.full()),
        }
    }

    pub fn whoami(&self) -> Whoami {
        match self {
            Caller::Owner { email } => Whoami {
                kind: "owner".to_string(),
                name: email.clone(),
                grants: vec![Grant::whole(Area::All)],
            },
            Caller::Key { name, grants, .. } => Whoami {
                kind: "key".to_string(),
                name: name.clone(),
                grants: grants.clone(),
            },
        }
    }
}

/// After a key's id in an actor: the key has full control. A key's grants never change, so what it
/// did stays told from what a narrower key did, also once it is revoked.
const FULL: &str = "+full";

/// The actor of a key: `key:<id>:<name>`, `key:<id>+full:<name>` for one with full control.
pub fn key_actor(id: i64, name: &str, full: bool) -> String {
    format!("key:{id}{}:{name}", if full { FULL } else { "" })
}

/// Whether what this actor did counts as the owner's: the owner signed in, or a key with full
/// control. The id comes first, so no key's name makes it one.
pub fn acts_as_owner(actor: &str) -> bool {
    actor.starts_with("user:")
        || actor
            .strip_prefix("key:")
            .and_then(|rest| rest.split_once(':'))
            .and_then(|(id, _)| id.strip_suffix(FULL))
            .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
}

/// The key and the name an actor of [`Caller::actor`] names: `key:12:Home Assistant` is key 12,
/// `Home Assistant`. An actor of a key made before keys carried their id (`key:<name>`) names
/// the name alone.
pub fn key_of_actor(actor: &str) -> Option<(Option<i64>, &str)> {
    let rest = actor.strip_prefix("key:")?;
    let named = rest
        .split_once(':')
        .map(|(id, name)| (id.strip_suffix(FULL).unwrap_or(id), name));
    match named {
        Some((id, name)) if !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) => {
            Some((id.parse().ok(), name))
        }
        _ => Some((None, rest)),
    }
}

/// Public audit identities for a delegated reader. Stored records keep their original actor.
pub fn visible_actor<'a>(caller: &Caller, actor: &'a str) -> &'a str {
    if let Caller::Key { id, .. } = caller
        && !caller.full()
    {
        if actor.starts_with("user:") && !caller.allows(Need::read(Area::Settings)) {
            return "user:Owner";
        }
        if key_of_actor(actor).is_some_and(|(other, _)| other != Some(*id)) {
            return "key:API key";
        }
    }
    actor
}

tokio::task_local! {
    pub(crate) static RESPONSE_CALLER: Caller;
}

/// Used only on public response fields containing an audit principal. Task scoping isolates
/// concurrent requests and leaves stored records and asynchronous jobs untouched.
pub fn response_actor(value: &str) -> &str {
    RESPONSE_CALLER
        .try_with(|caller| visible_actor(caller, value))
        .unwrap_or(value)
}

pub fn serialize_actor<S: serde::Serializer>(
    value: &str,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(response_actor(value))
}

pub fn serialize_optional_actor<S: serde::Serializer>(
    value: &Option<String>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match value {
        Some(actor) => serialize_actor(actor, serializer),
        None => serializer.serialize_none(),
    }
}

/// A new key. `secret` goes to the caller once; `prefix` and `sha256` are stored.
pub struct MintedKey {
    pub secret: String,
    pub prefix: String,
    pub sha256: String,
}

/// `mq_` and 64 hex characters from two random UUIDs (244 random bits from the OS).
pub fn mint_key() -> MintedKey {
    let random = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    let secret = format!("{KEY_MARK}{random}");
    MintedKey {
        prefix: key_prefix(&secret).unwrap_or_default().to_string(),
        sha256: sha256_hex(&secret),
        secret,
    }
}

/// The part of a key that finds its row: `mq_` and the next eight characters.
pub fn key_prefix(secret: &str) -> Option<&str> {
    let rest = secret.strip_prefix(KEY_MARK)?;
    (rest.len() > PREFIX_LEN && rest.is_ascii()).then(|| &secret[..KEY_MARK.len() + PREFIX_LEN])
}

pub fn sha256_hex(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

/// Compare a presented key with a stored hash without leaking where they differ.
pub fn key_matches(secret: &str, stored_sha256: &str) -> bool {
    let presented = sha256_hex(secret);
    presented.as_bytes().ct_eq(stored_sha256.as_bytes()).into()
}

/// The token of `Authorization: Bearer <token>`.
pub fn bearer(headers: &HeaderMap) -> Option<&str> {
    let value = headers
        .get(axum::http::header::AUTHORIZATION)?
        .to_str()
        .ok()?;
    let (scheme, token) = value.split_once(' ')?;
    scheme
        .eq_ignore_ascii_case("bearer")
        .then(|| token.trim())
        .filter(|t| !t.is_empty())
}

/// What the headers alone say, before the key table is asked.
#[derive(Debug, PartialEq, Eq)]
pub enum Presented<'a> {
    Key(&'a str),
    Owner(String),
    /// Signed in at the edge, but the address is not listed.
    Stranger(String),
    Nothing,
}

/// A key wins over a session: a caller that sends a key is judged by the key. Only a bearer
/// token that starts with the key's mark (`mq_`) is a key; any other bearer (a token a proxy
/// adds on its way, for one) is not judged at all, and a session beside it stays in force.
/// `Authorization` or an identity header sent twice presents nothing: a proxy may have judged
/// the one value and this would read the other.
pub fn presented<'a>(headers: &'a HeaderMap, owners: &Allowlist) -> Presented<'a> {
    let twice = std::iter::once("authorization")
        .chain(IDENTITY_HEADERS)
        .any(|name| headers.get_all(name).iter().nth(1).is_some());
    if twice {
        return Presented::Nothing;
    }
    if let Some(token) = bearer(headers).filter(|t| t.starts_with(KEY_MARK)) {
        return Presented::Key(token);
    }
    let email = headers
        .get(IDENTITY_HEADERS[0])
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty());
    match email {
        Some(email) if owners.allows(&email) => Presented::Owner(email),
        Some(email) => Presented::Stranger(email),
        None => Presented::Nothing,
    }
}

/// Whether the headers present no caller at all: no key, no identity header, and neither
/// `Authorization` nor an identity header sent twice. Only then may a session cookie speak.
pub fn presents_nothing(headers: &HeaderMap) -> bool {
    let twice = std::iter::once("authorization")
        .chain(IDENTITY_HEADERS)
        .any(|name| headers.get_all(name).iter().nth(1).is_some());
    !twice && presented(headers, &Allowlist::default()) == Presented::Nothing
}

/// Resolve the caller of a request. Call only behind `strip_untrusted_identity`.
pub async fn identify(
    headers: &HeaderMap,
    pool: &PgPool,
    owners: &Allowlist,
) -> Result<Caller, AppError> {
    match presented(headers, owners) {
        Presented::Owner(email) => Ok(Caller::Owner { email }),
        Presented::Stranger(email) => {
            tracing::warn!(
                target: "singularr::core::auth",
                %email,
                "signed-in address is not listed in SINGULARR_OWNER_EMAILS"
            );
            Err(AppError::Forbidden("Not an owner account.".to_string()))
        }
        Presented::Nothing => Err(AppError::Unauthorized),
        Presented::Key(secret) => {
            let prefix = key_prefix(secret).ok_or(AppError::Unauthorized)?;
            let row = store::api_key_by_prefix(pool, prefix)
                .await?
                .ok_or(AppError::Unauthorized)?;
            // The hash is compared even for a revoked key, so timing says nothing about it.
            let matches = key_matches(secret, &row.sha256);
            if !matches || row.revoked_at.is_some() {
                return Err(AppError::Unauthorized);
            }
            // After a restore every key waits for the owner's resume, reads too: a key revoked
            // after the backup is active again. Its last use stays as it was.
            if let Some(hold) = crate::hold::held(pool).await? {
                return Err(AppError::Held(hold.refusal()));
            }
            // A key made before grants without `read` was refused every route: it still is.
            if !row.reads() {
                return Err(AppError::Forbidden("This key cannot read.".to_string()));
            }
            // Grants that do not read (a later version's area, a hand edit) give nothing.
            let Some(grants) = row.grants() else {
                return Err(AppError::Forbidden(
                    "This key's grants cannot be read.".to_string(),
                ));
            };
            if let Err(e) = store::touch_api_key(pool, row.id).await {
                tracing::warn!(
                    target: "singularr::core::auth",
                    error = %e,
                    "could not record the key's last use"
                );
            }
            Ok(Caller::Key {
                id: row.id,
                name: row.name.clone(),
                grants,
            })
        }
    }
}

/// Create a key: the signed-in owner's alone. It reads, and may do what its grants cover: each grant is
/// held to what `grantable` offers in its area. The secret is returned once and only its hash is
/// stored.
pub async fn create_key(
    pool: &PgPool,
    journal: &super::journal::Journal,
    caller: &Caller,
    new: &super::model::NewApiKey,
    grantable: &[GrantableArea],
) -> Result<super::model::CreatedApiKey, AppError> {
    caller.signed_in("API keys")?;
    let name = new.name.trim();
    if name.is_empty() || name.len() > 80 {
        return Err(AppError::bad_request(
            "`name` is required, at most 80 characters.",
        ));
    }
    check_grants(&new.grants, grantable).map_err(AppError::BadRequest)?;
    let grants = normalized(new.grants.clone());
    let minted = mint_key();
    let mut tx = journal.begin(pool).await?;
    let row = store::insert_api_key(
        tx.conn(),
        name,
        &minted.prefix,
        &minted.sha256,
        &grants,
        &caller.actor(),
    )
    .await?;
    tx.append_one(super::journal::event(
        "key_created",
        "key",
        row.id,
        &caller.actor(),
        serde_json::json!({ "name": row.name, "prefix": row.prefix, "grants": grants }),
    ))
    .await?;
    tx.commit().await?;
    Ok(super::model::CreatedApiKey {
        key: row.info(),
        secret: minted.secret,
    })
}

/// Revoke a key: the signed-in owner's alone. It stops working at once and stays listed as revoked.
pub async fn revoke_key(
    pool: &PgPool,
    journal: &super::journal::Journal,
    caller: &Caller,
    id: i64,
) -> Result<super::model::ApiKeyInfo, AppError> {
    caller.signed_in("API keys")?;
    let mut tx = journal.begin(pool).await?;
    let row = store::revoke_api_key(tx.conn(), id)
        .await?
        .ok_or_else(|| AppError::not_found(format!("There is no active key {id}.")))?;
    tx.append_one(super::journal::event(
        "key_revoked",
        "key",
        row.id,
        &caller.actor(),
        serde_json::json!({ "name": row.name, "prefix": row.prefix }),
    ))
    .await?;
    tx.commit().await?;
    Ok(row.info())
}

pub async fn list_keys(pool: &PgPool) -> Result<Vec<super::model::ApiKeyInfo>, AppError> {
    Ok(store::list_api_keys(pool)
        .await?
        .iter()
        .map(|k| k.info())
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (n, v) in pairs {
            h.insert(*n, v.parse().unwrap());
        }
        h
    }

    #[test]
    fn a_minted_key_verifies_and_another_does_not() {
        let key = mint_key();
        assert!(key.secret.starts_with("mq_"));
        assert_eq!(key.secret.len(), 3 + 64);
        assert_eq!(key.prefix.len(), 3 + PREFIX_LEN);
        assert!(key.secret.starts_with(&key.prefix));
        assert_eq!(key.sha256.len(), 64);
        assert!(!key.sha256.contains(&key.secret[3..]));
        assert!(key_matches(&key.secret, &key.sha256));
        let other = mint_key();
        assert_ne!(other.secret, key.secret);
        assert!(!key_matches(&other.secret, &key.sha256));
        assert!(!key_matches(
            &key.secret[..key.secret.len() - 1],
            &key.sha256
        ));
    }

    #[test]
    fn prefixes_come_only_from_well_formed_keys() {
        assert_eq!(key_prefix("mq_0123456789abcdef"), Some("mq_01234567"));
        assert_eq!(key_prefix("mq_short"), None);
        assert_eq!(key_prefix("sk_0123456789abcdef"), None);
        assert_eq!(key_prefix(""), None);
    }

    #[test]
    fn the_bearer_token_is_read_from_the_header() {
        assert_eq!(
            bearer(&headers(&[("authorization", "Bearer mq_abc")])),
            Some("mq_abc")
        );
        assert_eq!(
            bearer(&headers(&[("authorization", "bearer  mq_abc ")])),
            Some("mq_abc")
        );
        assert_eq!(bearer(&headers(&[("authorization", "Basic abc")])), None);
        assert_eq!(bearer(&headers(&[("authorization", "Bearer ")])), None);
        assert_eq!(bearer(&HeaderMap::new()), None);
    }

    #[test]
    fn headers_decide_who_is_presented() {
        let owners = Allowlist::parse("owner@example.com");
        assert_eq!(presented(&HeaderMap::new(), &owners), Presented::Nothing);
        assert_eq!(
            presented(
                &headers(&[("x-auth-request-email", "Owner@Example.com")]),
                &owners
            ),
            Presented::Owner("owner@example.com".to_string())
        );
        assert_eq!(
            presented(
                &headers(&[("x-auth-request-email", "guest@example.com")]),
                &owners
            ),
            Presented::Stranger("guest@example.com".to_string())
        );
        // A key is judged as a key even when a session is present.
        assert_eq!(
            presented(
                &headers(&[
                    ("x-auth-request-email", "owner@example.com"),
                    ("authorization", "Bearer mq_whatever")
                ]),
                &owners
            ),
            Presented::Key("mq_whatever")
        );
        // A bearer that is not a key (a token some proxy adds, for one) is not judged as a key:
        // the session stays in force, and alone it presents nothing.
        assert_eq!(
            presented(
                &headers(&[
                    ("x-auth-request-email", "owner@example.com"),
                    (
                        "authorization",
                        "Bearer eyJhbGciOiJSUzI1NiJ9.edge.signature"
                    )
                ]),
                &owners
            ),
            Presented::Owner("owner@example.com".to_string())
        );
        assert_eq!(
            presented(
                &headers(&[(
                    "authorization",
                    "Bearer eyJhbGciOiJSUzI1NiJ9.edge.signature"
                )]),
                &owners
            ),
            Presented::Nothing
        );
        // An empty owner list admits no session.
        assert_eq!(
            presented(
                &headers(&[("x-auth-request-email", "owner@example.com")]),
                &Allowlist::parse("")
            ),
            Presented::Stranger("owner@example.com".to_string())
        );
    }

    /// A credential's header sent twice presents nothing: a proxy may have judged the one value
    /// and Singularr would read the other. Two `Authorization` values whose second is a key's (a
    /// proxy that lets keys past its sign-in by their mark), two keys, two signed-in addresses,
    /// two user names: each is refused like no credential at all (401).
    #[test]
    fn a_credential_sent_twice_presents_nothing() {
        let owners = Allowlist::parse("owner@example.com");
        let cases: [&[(&'static str, &'static str)]; 4] = [
            &[
                ("authorization", "Bearer x"),
                ("authorization", "Bearer mq_x"),
                ("x-auth-request-email", "owner@example.com"),
            ],
            &[
                ("authorization", "Bearer mq_first"),
                ("authorization", "Bearer mq_second"),
            ],
            &[
                ("x-auth-request-email", "owner@example.com"),
                ("x-auth-request-email", "guest@example.com"),
            ],
            &[
                ("x-auth-request-email", "owner@example.com"),
                ("x-auth-request-user", "owner"),
                ("x-auth-request-user", "guest"),
            ],
        ];
        for pairs in cases {
            let mut sent = HeaderMap::new();
            for (name, value) in pairs {
                sent.append(*name, value.parse().unwrap());
            }
            assert_eq!(presented(&sent, &owners), Presented::Nothing, "{pairs:?}");
        }
    }

    #[test]
    fn grants_gate_what_a_key_may_do() {
        let reader = Caller::Key {
            id: 1,
            name: "reader".into(),
            grants: Vec::new(),
        };
        let pause = Need::act(Area::Processing, "tdarr", "pause");
        assert!(!reader.allows(Need::read(Area::Stats)));
        let refused = reader.may(pause).unwrap_err().to_string();
        assert!(refused.contains("no `processing` grant"), "{refused}");
        let pauser = Caller::Key {
            id: 2,
            name: "Home Assistant".into(),
            grants: vec![Grant::only(Area::Processing, &[("tdarr", &["pause"])])],
        };
        assert!(pauser.may(pause).is_ok());
        let refused = pauser
            .may(Need::act(Area::Processing, "tdarr", "limits"))
            .unwrap_err()
            .to_string();
        assert!(
            refused.contains("does not cover `tdarr: limits`"),
            "{refused}"
        );
        let everything = Caller::Key {
            id: 3,
            name: "everything".into(),
            grants: vec![Grant::whole(Area::All)],
        };
        assert!(everything.may(pause).is_ok());
        // Every area is not full control, and no grant makes a key the owner of the keys.
        assert!(!everything.full());
        assert!(matches!(
            everything.owner_only("Installation setup"),
            Err(AppError::Forbidden(_))
        ));
        let full = Caller::Key {
            id: 4,
            name: "setup".into(),
            grants: vec![Grant::whole(Area::Full)],
        };
        assert!(full.full() && full.may(pause).is_ok());
        assert!(full.owner_only("Installation setup").is_ok());
        for key in [&everything, &full] {
            assert!(matches!(
                key.signed_in("API keys"),
                Err(AppError::Forbidden(_))
            ));
        }
        assert_eq!(
            visible_actor(&full, "user:owner@example.com"),
            "user:owner@example.com"
        );
        assert_eq!(visible_actor(&full, "key:3:everything"), "key:3:everything");
        assert_eq!(visible_actor(&everything, "key:4:setup"), "key:API key");
        let owner = Caller::Owner {
            email: "owner@example.com".into(),
        };
        assert!(owner.may(pause).is_ok() && owner.owner_only("API keys").is_ok());
        assert!(owner.signed_in("API keys").is_ok() && owner.full());
        assert_eq!(owner.whoami().grants, vec![Grant::whole(Area::All)]);
        assert_eq!(owner.actor(), "user:owner@example.com");
        assert_eq!(pauser.actor(), "key:2:Home Assistant");
        assert_eq!(
            key_of_actor(&pauser.actor()),
            Some((Some(2), "Home Assistant"))
        );
        assert_eq!(key_of_actor("key:dashboard"), Some((None, "dashboard")));
        assert_eq!(key_of_actor("key:12:a:b"), Some((Some(12), "a:b")));
        assert_eq!(key_of_actor("user:owner@example.com"), None);
        assert_eq!(full.actor(), "key:4+full:setup");
        assert_eq!(key_of_actor(&full.actor()), Some((Some(4), "setup")));
        assert!(acts_as_owner(&owner.actor()) && acts_as_owner(&full.actor()));
        for other in [
            pauser.actor().as_str(),
            "key:2:x+full:y",
            "key:+full:x",
            "key:a+full:x",
            "key:setup+full",
            "sync:test",
            "policy",
        ] {
            assert!(!acts_as_owner(other), "{other}");
        }
    }
}
