//! The bootstrap: what the process reads before anything else. The database login and its pool,
//! the instance file, who may sign in and through which edge, the time limit of a call and
//! which program this process is (`SINGULARR_FACE`). Variables come from the process
//! environment, or from a table in a test. A value that is empty or still the placeholder
//! `CHANGEME` counts as unset.

use std::collections::BTreeMap;
use std::time::Duration;

/// The value `.env` ships with for every secret.
pub const PLACEHOLDER: &str = "CHANGEME";

/// A source of variables, so tests do not touch the process environment.
pub trait Env {
    fn get(&self, name: &str) -> Option<String>;
    /// The name of every variable, for a check that goes by how names end.
    fn names(&self) -> Vec<String>;
}

pub struct ProcessEnv;

impl Env for ProcessEnv {
    fn get(&self, name: &str) -> Option<String> {
        std::env::var(name).ok()
    }

    fn names(&self) -> Vec<String> {
        std::env::vars_os()
            .filter_map(|(name, _)| name.into_string().ok())
            .collect()
    }
}

impl Env for BTreeMap<&str, &str> {
    fn get(&self, name: &str) -> Option<String> {
        BTreeMap::get(self, name).map(|v| v.to_string())
    }

    fn names(&self) -> Vec<String> {
        self.keys().map(|name| name.to_string()).collect()
    }
}

/// A set value: trimmed, not empty and not the placeholder.
pub fn set(env: &dyn Env, name: &str) -> Option<String> {
    env.get(name)
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty() && v != PLACEHOLDER)
}

/// A number of seconds: `default` while the variable is unset, at least `min`. A value that is
/// no number or below the minimum is a warning.
pub fn seconds(
    env: &dyn Env,
    name: &str,
    default: u64,
    min: u64,
    warnings: &mut Vec<String>,
) -> Duration {
    let value = match set(env, name) {
        None => default,
        Some(raw) => match raw.parse::<u64>() {
            Ok(n) if n >= min => n,
            Ok(n) => {
                warnings.push(format!(
                    "{name}={n} is below the minimum of {min}; using {min}"
                ));
                min
            }
            Err(_) => {
                warnings.push(format!(
                    "{name}={raw:?} is not a number of seconds; using {default}"
                ));
                default
            }
        },
    };
    Duration::from_secs(value)
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("{0} is not set. Set it in .env (see the README, Environment).")]
    Missing(&'static str),
    #[error("{0} is not usable: {1}")]
    Invalid(&'static str, String),
    #[error("the instance file {path} is not usable: {message}")]
    Instance { path: String, message: String },
    #[error(
        "Singularr Requests must not hold the full process's secrets, and these are set in its environment: {0}. Give the singularr-requests service only its own variables."
    )]
    NotForTheFace(String),
}

/// Which program this process is: `SINGULARR_FACE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Face {
    /// Singularr, the workspace: everything. The default.
    Owner,
    /// Singularr Requests, the portal: the request pages alone.
    Requests,
}

impl Face {
    pub fn from_env(env: &dyn Env) -> Result<Face, ConfigError> {
        match set(env, "SINGULARR_FACE")
            .map(|v| v.to_ascii_lowercase())
            .as_deref()
        {
            None | Some("owner") | Some("singularr") => Ok(Face::Owner),
            Some("requests") => Ok(Face::Requests),
            Some(other) => Err(ConfigError::Invalid(
                "SINGULARR_FACE",
                format!("`{other}` is neither `owner` nor `requests`"),
            )),
        }
    }
}

/// The bootstrap of the full process: the database, the instance file, the owners and the
/// edge, the time limit of a call.
#[derive(Clone)]
pub struct Bootstrap {
    pub database_url: String,
    pub db_max_connections: u32,
    /// The instance file, when `SINGULARR_INSTANCE` names one.
    pub instance_path: Option<String>,
    pub owner_emails: String,
    pub edge_token_set: bool,
    /// `SINGULARR_EDGE_TOKEN` still holds the placeholder, in any case. The identity middleware
    /// would take the placeholder for the token, so the server refuses to start like this.
    pub edge_token_placeholder: bool,
    /// `SINGULARR_TRUSTED_PROXY_IPS` as written. Unset, no proxy is trusted (`identity`), and
    /// without the edge token a listed one is not either.
    pub trusted_proxies: Option<String>,
    /// `SINGULARR_METRICS_TOKEN`: `/metrics` answers only to this bearer token. Unset, it
    /// answers anyone who reaches the port.
    pub metrics_token: Option<String>,
    /// `SINGULARR_METRICS_TOKEN` still holds the placeholder, in any case: `/metrics` would
    /// answer anyone while it reads as set, so the server refuses to start like this.
    pub metrics_token_placeholder: bool,
    /// The metrics token is the edge token: whoever scrapes `/metrics` holds the token that makes
    /// a listed proxy's identity headers count. The doctor fails it.
    pub metrics_token_is_edge_token: bool,
    pub http_timeout: Duration,
    /// Password sign-in for the owner (`SINGULARR_PASSWORD_SIGN_IN`, `on` unless `off`).
    pub password_sign_in: bool,
    /// A signed-in session ends after this long without use (`SINGULARR_SESSION_IDLE_SECS`).
    pub session_idle: Duration,
    /// A signed-in session ends this long after it started (`SINGULARR_SESSION_MAX_SECS`).
    pub session_limit: Duration,
}

impl Bootstrap {
    /// The bootstrap of this environment. `instance` is the path of the instance file the
    /// configuration is read with. A value that cannot be used is a warning.
    pub fn from(
        env: &dyn Env,
        instance: Option<&str>,
        warnings: &mut Vec<String>,
    ) -> Result<Bootstrap, ConfigError> {
        let database_url = env
            .get("DATABASE_URL")
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .ok_or(ConfigError::Missing("DATABASE_URL"))?;
        let owner_emails = set(env, "SINGULARR_OWNER_EMAILS").unwrap_or_default();
        if owner_emails.is_empty() {
            warnings.push(
                "SINGULARR_OWNER_EMAILS is empty: nobody signs in as the owner through a proxy"
                    .to_string(),
            );
        }
        // No proxy is trusted until one is listed (`identity`).
        let trusted_proxies = set(env, "SINGULARR_TRUSTED_PROXY_IPS");
        if trusted_proxies.is_none() {
            warnings.push(
                "SINGULARR_TRUSTED_PROXY_IPS is not set: no identity header is trusted".to_string(),
            );
        }
        // A listed proxy without the token: the start says so in its log, the doctor fails it
        // and the configuration's checks show it down. The placeholder in any case is no token
        // (`changeme` too): the start refuses it for either token.
        let placeholder = |name: &str| {
            env.get(name)
                .is_some_and(|v| v.trim().eq_ignore_ascii_case(PLACEHOLDER))
        };
        let token = |name: &str| set(env, name).filter(|_| !placeholder(name));
        let (edge_token, metrics_token) = (
            token("SINGULARR_EDGE_TOKEN"),
            token("SINGULARR_METRICS_TOKEN"),
        );
        let metrics_token_is_edge_token = metrics_token.is_some() && metrics_token == edge_token;
        // Password sign-in is on unless it is switched off; a word that is neither is a warning
        // and leaves it on.
        let password_sign_in = match set(env, "SINGULARR_PASSWORD_SIGN_IN")
            .map(|v| v.to_ascii_lowercase())
            .as_deref()
        {
            None | Some("on" | "true" | "1" | "yes") => true,
            Some("off" | "false" | "0" | "no") => false,
            Some(_) => {
                warnings.push(
                    "SINGULARR_PASSWORD_SIGN_IN is neither on nor off: password sign-in stays on"
                        .to_string(),
                );
                true
            }
        };
        if !password_sign_in && edge_token.is_none() {
            warnings.push(
                "SINGULARR_PASSWORD_SIGN_IN is off and no proxy signs the owner in (SINGULARR_EDGE_TOKEN): only API keys reach the API".to_string(),
            );
        }
        Ok(Bootstrap {
            database_url,
            db_max_connections: set(env, "SINGULARR_DB_MAX_CONNECTIONS")
                .and_then(|v| v.parse::<u32>().ok())
                .unwrap_or(10)
                .clamp(2, 50),
            instance_path: instance.map(str::to_string),
            owner_emails,
            edge_token_set: edge_token.is_some(),
            edge_token_placeholder: placeholder("SINGULARR_EDGE_TOKEN"),
            trusted_proxies,
            metrics_token,
            metrics_token_placeholder: placeholder("SINGULARR_METRICS_TOKEN"),
            metrics_token_is_edge_token,
            http_timeout: seconds(env, "SINGULARR_HTTP_TIMEOUT_SECS", 30, 5, warnings),
            password_sign_in,
            session_idle: seconds(env, "SINGULARR_SESSION_IDLE_SECS", 43_200, 300, warnings),
            session_limit: seconds(
                env,
                "SINGULARR_SESSION_MAX_SECS",
                2_592_000,
                3_600,
                warnings,
            ),
        })
    }
}

/// How [`redact_url`] prints a value that does not read as an address.
pub const NOT_AN_ADDRESS: &str = "not an address";

/// An address as the product prints it anywhere (the start's printout, its errors, the doctor,
/// the settings and the integrations answers): its scheme, host, port and path. Never its user,
/// its password, its query or its fragment: `postgres://singularr:secret@db:5432/singularr`
/// prints as `postgres://db:5432/singularr`, and a password in the query goes with the query.
/// A path on the same host (`/oauth2/sign_out`) prints as its path. A value that does not read
/// as an address (no scheme, a host that is not one, a port that is not a port, an `@` after the
/// host) is not printed at all, since a password whose `@` was lost would otherwise show as the
/// host, and one that holds a `/`, `?` or `#` as the host and port.
pub fn redact_url(url: &str) -> String {
    let url = url.trim();
    if url.starts_with('/') && !url.starts_with("//") && !url.contains('@') {
        return url[..url.find(['?', '#']).unwrap_or(url.len())].to_string();
    }
    let Some((scheme, rest)) = url.split_once("://") else {
        return NOT_AN_ADDRESS.to_string();
    };
    let scheme_ok = scheme
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    let (authority, after) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
    let path = &after[..after.find(['?', '#']).unwrap_or(after.len())];
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    if !scheme_ok || !host_and_port(host) || after.contains('@') {
        return NOT_AN_ADDRESS.to_string();
    }
    format!("{scheme}://{host}{path}")
}

/// `host`, `host:port`, `[v6]` or `[v6]:port`; empty for a socket's address. A port is one to
/// five digits and at most 65535.
fn host_and_port(text: &str) -> bool {
    let (host_ok, port) = match text.strip_prefix('[') {
        Some(bracketed) => {
            let Some((inside, after)) = bracketed.split_once(']') else {
                return false;
            };
            let port = match after {
                "" => None,
                _ => match after.strip_prefix(':') {
                    Some(port) => Some(port),
                    None => return false,
                },
            };
            let inside_ok = !inside.is_empty()
                && inside
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '.' | '%'));
            (inside_ok, port)
        }
        None => {
            let (host, port) = match text.rsplit_once(':') {
                Some((host, port)) => (host, Some(port)),
                None => (text, None),
            };
            let host_ok = host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '~' | '%'));
            (host_ok, port)
        }
    };
    host_ok
        && port.is_none_or(|p| {
            (1..=5).contains(&p.len())
                && p.chars().all(|c| c.is_ascii_digit())
                && p.parse::<u32>().is_ok_and(|n| n <= 65_535)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An address is printed as its scheme, host, port and path: never its user, its password,
    /// its query or its fragment. A value that does not read as an address is not printed at all.
    #[test]
    fn an_address_is_printed_without_what_it_carries() {
        for (written, printed) in [
            (
                "postgres://singularr:hunter2@10.0.0.83:5432/singularr",
                "postgres://10.0.0.83:5432/singularr",
            ),
            (
                "postgres://singularr@db/singularr",
                "postgres://db/singularr",
            ),
            (
                "postgres://10.0.0.83:5432/singularr?user=singularr&password=query-password&sslpassword=key-password",
                "postgres://10.0.0.83:5432/singularr",
            ),
            (
                "postgres://u:p%40ss@db:5432/x?sslmode=require#part",
                "postgres://db:5432/x",
            ),
            (
                "http://admin:pw@10.0.0.61:7878/api",
                "http://10.0.0.61:7878/api",
            ),
            ("http://10.0.0.61:7878", "http://10.0.0.61:7878"),
            ("https://media.example.org/", "https://media.example.org/"),
            (
                "http://[2001:db8::10]:8080/x",
                "http://[2001:db8::10]:8080/x",
            ),
            (
                "postgres:///singularr?host=/run/postgresql",
                "postgres:///singularr",
            ),
            (
                "postgres://%2Frun%2Fpostgresql/singularr",
                "postgres://%2Frun%2Fpostgresql/singularr",
            ),
            // A password that holds an `@`: the host is what follows the last one.
            ("postgres://u:p@ss@db/x", "postgres://db/x"),
            // A path on the same host, a sign-out address for one.
            (
                "/oauth2/sign_out?rd=https%3A%2F%2Fmedia.example.org",
                "/oauth2/sign_out",
            ),
        ] {
            assert_eq!(redact_url(written), printed, "{written}");
        }
        // Mistyped: the `@` was lost, or the password holds a `/`, a `?` or a `#`. What is left
        // does not read as a host, so none of it is printed.
        for mistyped in [
            "postgres://singularr:typo-password10.0.0.83:5432/singularr",
            "postgres://singularr:typo-password10.0.0.83/singularr",
            "postgres://u:pa/ss@db/x",
            "postgres://u:pa?ss@db/x",
            "postgres://u:pa#ss@db/x",
            // A password whose `?` or `#` follows digits: they would read as a port.
            "postgres://singularr:4242?x@db/singularr",
            "postgres://singularr:4242#x@db/singularr",
            "postgres://db:99999/x",
            "//u:pa@db/x",
            "/x?u=a@b",
            "host=db password=secret",
            "",
        ] {
            assert_eq!(redact_url(mistyped), NOT_AN_ADDRESS, "{mistyped}");
        }
    }
}
