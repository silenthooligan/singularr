//! The services the owner brings and connects on the page (#757): OpenSubtitles.com, a Whisper
//! service, an AI service, those that do one of Singularr's own jobs (Radarr, Sonarr, Seerr,
//! Tautulli, Bazarr, Maintainerr, Cleanuparr, #834), and the programs an installation needs beside
//! it: download clients, indexer managers, Tdarr, Jellyfin and Emby (#845). One of each. TMDB and
//! TVDB, which describe the titles, take a key alone (#858). Plex signs in on a page of its own
//! ([`connection`](super::connection)).
//!
//! - What the environment names is the environment's: nothing saved is read over it.
//! - A key and a password are sealed for the address and the account they were given with, so neither
//!   follows a changed one.
//! - [`apply`] lays what is saved over the environment's configuration when the server's set of
//!   connections starts. A row that no longer opens, or whose address another connection has, is left
//!   out with a word in the log: the start goes on, and what came from it stays.
use crate::core::config::{
    AiService, ArrConfig, ArrKind, Config, DownloadClientConfig, Integration, IntegrationType,
    MediaServerConfig, MediaServerKind, NO_DOWNLOAD_CLIENT, ProcessorConfig, ProcessorKind,
    SeerrConfig, SubtitleAccount, TautulliConfig, WHISPER_MODEL, WhisperService, given_service_url,
    integration_warnings,
};
use crate::core::error::AppResult;
use crate::engines::connection::ConnectionSource;
use crate::engines::feeds::Sealer;
use serde::{Deserialize, Serialize};
use singularr_sdk::ai::AI;
use singularr_sdk::metadata::{TMDB, TVDB};
use singularr_sdk::subtitles::OPENSUBTITLES;
use singularr_sdk::whisper::WHISPER;
use sqlx::{PgConnection, PgPool};
use utoipa::ToSchema;

/// The services that are integrations of their type, under the type's own name: first those that do
/// one of Singularr's own jobs, then the programs it works with.
pub const INTEGRATIONS: [IntegrationType; 17] = [
    IntegrationType::Radarr,
    IntegrationType::Sonarr,
    IntegrationType::Seerr,
    IntegrationType::Tautulli,
    IntegrationType::Bazarr,
    IntegrationType::Maintainerr,
    IntegrationType::Cleanuparr,
    IntegrationType::Qbittorrent,
    IntegrationType::Transmission,
    IntegrationType::Deluge,
    IntegrationType::Sabnzbd,
    IntegrationType::Nzbget,
    IntegrationType::Prowlarr,
    IntegrationType::Jackett,
    IntegrationType::Tdarr,
    IntegrationType::Jellyfin,
    IntegrationType::Emby,
];

/// The services that can be connected, by the id they are listed under.
pub fn known(service: &str) -> Option<&'static str> {
    [OPENSUBTITLES, WHISPER, AI, TMDB.id, TVDB.id]
        .into_iter()
        .chain(INTEGRATIONS.map(IntegrationType::as_str))
        .find(|id| *id == service)
}

/// Whether a service has one address of its own, which nobody enters.
pub fn has_own_address(id: &str) -> bool {
    id == OPENSUBTITLES || describes(id)
}

/// Whether a service describes titles and takes a key alone.
pub fn describes(id: &str) -> bool {
    id == TMDB.id || id == TVDB.id
}

/// The type of a service that is an integration of its type.
pub fn integration(id: &str) -> Option<IntegrationType> {
    INTEGRATIONS.into_iter().find(|kind| kind.as_str() == id)
}

/// Whether a service of this type signs in with a password. The others take an API key.
pub fn takes_password(kind: IntegrationType) -> bool {
    kind.manifest().secret.key == "password"
}

/// What a service is called with besides its address and names. Never printed.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Secrets {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
}

#[derive(Clone, sqlx::FromRow)]
pub struct Saved {
    pub installation: String,
    pub service: String,
    pub address: Option<String>,
    /// The user name of an account that signs in.
    pub account: Option<String>,
    pub model: Option<String>,
    pub revision: i64,
    /// None: it was disconnected.
    pub sealed: Option<Vec<u8>>,
}

impl Saved {
    /// What its secrets are sealed for. A restore check opens them through this context too
    /// (`backup`).
    pub fn context(&self) -> String {
        format!(
            "singularr/service/v1\0{}\0{}\0{}\0{}\0{}",
            self.installation,
            self.service,
            self.revision,
            self.address.as_deref().unwrap_or_default(),
            self.account.as_deref().unwrap_or_default()
        )
    }

    /// None: it is disconnected, or it does not open.
    pub fn open(&self, sealer: &Sealer) -> Option<Secrets> {
        let plain = sealer.open(&self.context(), self.sealed.as_deref()?)?;
        serde_json::from_slice(&plain).ok()
    }
}

const SELECT: &str = "SELECT installation::text,service,address,account,model,s.revision,sealed
    FROM service_connections s CROSS JOIN plex_connection p WHERE p.singleton";

pub async fn all(conn: &mut PgConnection) -> Result<Vec<Saved>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!("{SELECT} ORDER BY service")))
        .fetch_all(conn)
        .await
}

pub async fn read(conn: &mut PgConnection, service: &str) -> Result<Option<Saved>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!("{SELECT} AND service=$1")))
        .bind(service)
        .fetch_optional(conn)
        .await
}

/// One number for all that is saved. A row is never removed, so it only grows.
pub async fn revision(
    db: impl sqlx::Executor<'_, Database = sqlx::Postgres>,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT coalesce(sum(revision),0)::bigint FROM service_connections")
        .fetch_one(db)
        .await
}

/// Whether the environment names this service, all of it or a part.
pub fn pinned(config: &Config, id: &str) -> bool {
    !config.saved_services.contains(&id)
        && match id {
            OPENSUBTITLES => config.opensubtitles != SubtitleAccount::default(),
            WHISPER => config.whisper.is_some(),
            AI => config.ai.is_some(),
            _ if id == TMDB.id => config.tmdb_token.is_some(),
            _ if id == TVDB.id => config.tvdb_key.is_some(),
            _ => integration(id).is_none_or(|kind| {
                config
                    .integrations
                    .iter()
                    .any(|i| i.kind == kind || i.id == id)
            }),
        }
}

/// The configuration without this service.
pub fn without(config: &Config, id: &str) -> Config {
    let mut config = config.clone();
    match id {
        OPENSUBTITLES => config.opensubtitles = SubtitleAccount::default(),
        WHISPER => config.whisper = None,
        AI => config.ai = None,
        _ if id == TMDB.id => config.tmdb_token = None,
        _ if id == TVDB.id => config.tvdb_key = None,
        _ => {
            config.integrations.retain(|i| i.id != id);
            config.arrs.retain(|a| a.id != id);
            config.seerr.retain(|s| s.id != id);
            config.tautulli.take_if(|t| t.id == id);
            config.processors.retain(|p| p.id != id);
            config.media_servers.retain(|m| m.id != id);
            let clients = config.downloads.len();
            config.downloads.retain(|d| d.id != id);
            if config.downloads.is_empty() && clients > 0 {
                config.warnings.push(NO_DOWNLOAD_CLIENT.to_string());
            }
        }
    }
    config.saved_services.retain(|saved| *saved != id);
    config
}

/// Whether an address is no other connection's. One server can be the Whisper service and the AI
/// service.
pub fn free(config: &Config, id: &'static str, address: &str) -> bool {
    let mut others = without(config, id);
    if others.whisper.as_ref().is_some_and(|w| w.url == address) {
        others = without(&others, WHISPER);
    }
    if others.ai.as_ref().is_some_and(|a| a.url == address) {
        others = without(&others, AI);
    }
    super::service::reserved(&others).is_ok_and(|taken| !taken.overlaps(address))
}

/// Lay a saved service over the configuration.
pub fn lay(config: &mut Config, id: &'static str, row: &Saved, secrets: Secrets) {
    match (id, row.address.clone()) {
        (OPENSUBTITLES, _) => {
            config.opensubtitles = SubtitleAccount {
                key: secrets.key,
                user: row.account.clone(),
                password: secrets.password,
            }
        }
        _ if id == TMDB.id => config.tmdb_token = secrets.key,
        _ if id == TVDB.id => config.tvdb_key = secrets.key,
        (WHISPER, Some(url)) => {
            config.whisper = Some(WhisperService {
                url,
                key: secrets.key,
                model: row.model.clone().unwrap_or_else(|| WHISPER_MODEL.into()),
            })
        }
        (AI, Some(url)) => {
            config.ai = Some(AiService {
                url,
                key: secrets.key,
                model: row.model.clone(),
            })
        }
        (_, Some(url)) => match integration(id) {
            Some(kind) => integrate(config, kind, url, row.account.clone(), secrets),
            None => return,
        },
        _ => return,
    }
    if !config.saved_services.contains(&id) {
        config.saved_services.push(id);
    }
}

/// List a service as the environment would have: the integration of its type, and what each part of
/// the server takes from it.
fn integrate(
    config: &mut Config,
    kind: IntegrationType,
    url: String,
    user: Option<String>,
    secrets: Secrets,
) {
    let id = kind.as_str().to_string();
    *config = without(config, kind.as_str());
    let key = if takes_password(kind) {
        secrets.password
    } else {
        secrets.key
    };
    let user = user.filter(|_| kind.takes_user());
    let arr = match kind {
        IntegrationType::Radarr => Some(ArrKind::Radarr),
        IntegrationType::Sonarr => Some(ArrKind::Sonarr),
        _ => None,
    };
    let said = integration_warnings(config.management_path, &config.integrations);
    if let Some(kind) = arr {
        if !config.management_path_fixed {
            config.management_path = "connected";
        }
        config.arrs.push(ArrConfig {
            id: id.clone(),
            kind,
            library: id.clone(),
            url: Some(url.clone()),
            api_key: key.clone(),
        });
    }
    match kind {
        IntegrationType::Seerr => config.seerr.push(SeerrConfig {
            id: id.clone(),
            url: url.clone(),
            api_key: key.clone(),
        }),
        IntegrationType::Tautulli => {
            config.tautulli = Some(TautulliConfig {
                id: id.clone(),
                url: Some(url.clone()),
                api_key: key.clone(),
            })
        }
        IntegrationType::Tdarr => config.processors.push(ProcessorConfig {
            id: id.clone(),
            kind: ProcessorKind::Tdarr,
            url: Some(url.clone()),
            api_key: key.clone(),
        }),
        _ => {}
    }
    if let Some(server) = MediaServerKind::of(kind) {
        config.media_servers.push(MediaServerConfig {
            id: id.clone(),
            kind: server,
            url: Some(url.clone()),
            secret: key.clone(),
            web_url: None,
        });
    }
    if let Some(client) = kind.client() {
        config.warnings.retain(|w| w != NO_DOWNLOAD_CLIENT);
        config.downloads.push(DownloadClientConfig {
            id: id.clone(),
            kind: client,
            url: Some(url.clone()),
            user: user.clone(),
            secret: key.clone(),
        });
    }
    config.integrations.push(Integration {
        id,
        kind,
        name: kind.label().into(),
        role: kind.default_role().into(),
        url: Some(url),
        web_url: None,
        user,
        secret: key,
        secret_var: String::new(),
        url_var: String::new(),
        access: None,
        access_var: String::new(),
        source: "saved",
        secret_optional: kind.secret_optional(),
        workspace_key: None,
    });
    config.warnings.retain(|w| !said.contains(w));
    config.warnings.extend(integration_warnings(
        config.management_path,
        &config.integrations,
    ));
}

/// The configuration with what is saved, and the revision of all of it.
pub async fn apply(pool: &PgPool, mut config: Config) -> AppResult<(i64, Config)> {
    let rows = all(&mut *pool.acquire().await?).await?;
    let sealer = Sealer::of(&config);
    for row in rows.iter().filter(|r| r.sealed.is_some()) {
        let Some(id) = known(&row.service) else {
            continue;
        };
        if pinned(&config, id) {
            tracing::info!(
                service = id,
                "The environment names it. What is saved rests."
            );
            continue;
        }
        let Some(secrets) = row.open(&sealer) else {
            tracing::warn!(service = id, "What is saved for it does not open");
            config.resting_services.push(id);
            continue;
        };
        // Checked again as it was when it was saved: a restored row passes the same gate.
        let usable = row.address.as_deref().is_none_or(|address| {
            given_service_url(address).as_deref() == Some(address) && free(&config, id, address)
        });
        if !usable {
            tracing::warn!(service = id, "Its saved address cannot be used here");
            config.resting_services.push(id);
            continue;
        }
        lay(&mut config, id, row, secrets);
    }
    Ok((rows.iter().map(|r| r.revision).sum(), config))
}

/// How a service is connected. It holds no key and no password.
#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ServiceConnection {
    /// `opensubtitles`, `whisper`, `ai`, `tmdb`, `tvdb`, or the type of an integration: `radarr`,
    /// `qbittorrent`.
    pub id: String,
    pub source: ConnectionSource,
    /// Where the service is. Credentials in an address of the environment are withheld.
    pub address: Option<String>,
    /// The user name saved for a service that signs in with one.
    pub user: Option<String>,
    pub model: Option<String>,
    pub key_set: bool,
    pub password_set: bool,
    /// It has what it needs to be called. A test says whether it answers.
    pub connected: bool,
    /// False: the environment names it.
    pub editable: bool,
    /// What is saved no longer opens with this installation's key.
    pub unreadable: bool,
    /// The revision a change is made over: 0 while nothing was ever saved.
    pub revision: i64,
}

/// `config`: the environment's, before anything saved was laid over it.
pub fn view(config: &Config, id: &'static str, row: Option<&Saved>) -> ServiceConnection {
    let mut shown = ServiceConnection {
        id: id.to_string(),
        source: ConnectionSource::None,
        address: None,
        user: None,
        model: None,
        key_set: false,
        password_set: false,
        connected: false,
        editable: true,
        unreadable: false,
        revision: row.map_or(0, |r| r.revision),
    };
    if pinned(config, id) {
        shown.source = ConnectionSource::Deployment;
        shown.editable = false;
        shown.connected = true;
        match id {
            WHISPER => {
                if let Some(w) = &config.whisper {
                    shown.address = Some(crate::core::config::redact_url(&w.url));
                    shown.model = Some(w.model.clone());
                    shown.key_set = w.key.is_some();
                }
            }
            AI => {
                if let Some(a) = &config.ai {
                    shown.address = Some(crate::core::config::redact_url(&a.url));
                    shown.model = a.model.clone();
                    shown.key_set = a.key.is_some();
                }
            }
            _ if describes(id) => shown.key_set = true,
            _ if integration(id).is_some() => {
                let kind = integration(id);
                let of = |i: &&Integration| Some(i.kind) == kind || i.id == id;
                if let Some(i) = config.integrations.iter().find(of) {
                    let password = takes_password(i.kind);
                    shown.address = i.url.as_deref().map(crate::core::config::redact_url);
                    shown.key_set = i.secret.is_some() && !password;
                    shown.password_set = i.secret.is_some() && password;
                    shown.connected = i.configured();
                }
            }
            _ => {
                let account = &config.opensubtitles;
                shown.key_set = account.key.is_some();
                shown.password_set = account.password.is_some();
                shown.connected = account.missing().is_none();
            }
        }
        return shown;
    }
    let Some(row) = row.filter(|r| r.sealed.is_some()) else {
        return shown;
    };
    shown.source = ConnectionSource::Saved;
    shown.address = row.address.clone();
    shown.user = row.account.clone();
    shown.model = row.model.clone();
    match row.open(&Sealer::of(config)) {
        Some(secrets) => {
            shown.key_set = secrets.key.is_some();
            shown.password_set = secrets.password.is_some();
            shown.connected = true;
        }
        None => shown.unreadable = true,
    }
    shown
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn config(env: &[(&'static str, &'static str)]) -> Config {
        let mut all = BTreeMap::from([("DATABASE_URL", "postgres://x@127.0.0.1:1/x")]);
        all.extend(env.iter().copied());
        Config::from(&all).unwrap()
    }

    fn at(service: &str, address: Option<&str>) -> Saved {
        Saved {
            installation: "i".into(),
            service: service.into(),
            address: address.map(str::to_string),
            account: None,
            model: None,
            revision: 3,
            sealed: Some(vec![1]),
        }
    }

    #[test]
    fn a_seal_is_for_one_address_and_one_account() {
        let row = at(WHISPER, Some("http://a:9000"));
        for other in [
            at(WHISPER, Some("http://b:9000")),
            at(AI, Some("http://a:9000")),
            Saved {
                account: Some("someone".into()),
                ..row.clone()
            },
            Saved {
                revision: 4,
                ..row.clone()
            },
        ] {
            assert_ne!(row.context(), other.context());
        }
    }

    #[test]
    fn one_server_can_be_both_services_and_nothing_else() {
        let mut c = config(&[
            ("PLEX_URL", "http://plex:32400"),
            ("PLEX_TOKEN", "t"),
            ("SINGULARR_AI_URL", "http://both:8080/v1"),
        ]);
        assert!(free(&c, WHISPER, "http://both:8080"));
        assert!(!free(&c, WHISPER, "http://both:8080/whisper"));
        assert!(!free(&c, WHISPER, "http://plex:32400"));
        assert!(free(&c, AI, "http://other:8080"));
        lay(
            &mut c,
            WHISPER,
            &at(WHISPER, Some("http://both:8080")),
            Secrets::default(),
        );
        assert_eq!(c.saved_services, [WHISPER]);
        assert!(pinned(&c, AI) && !pinned(&c, WHISPER));
        // Each is asked under its own rule, with a permission of its own.
        let allow = super::super::service::allowlist(&c).unwrap();
        let labels: Vec<_> = allow
            .hosts()
            .filter(|(at, _)| at.contains("both"))
            .map(|(at, rule)| (at.as_str(), rule.label.as_str()))
            .collect();
        assert_eq!(
            labels,
            [
                ("http://both:8080", WHISPER),
                ("http://both:8080/v1/chat", AI)
            ]
        );
        assert!(allow.switch(AI).is_some() && allow.switch(WHISPER).is_some());
        let base = "http://both:8080";
        assert_eq!(
            allow.listed(&format!("{base}/v1/chat/completions")),
            Some(AI.to_string())
        );
        assert_eq!(
            allow.listed(&format!("{base}/v1/audio/transcriptions")),
            Some(WHISPER.to_string())
        );
    }

    #[test]
    fn a_saved_manager_is_what_the_environment_would_have_made_of_it() {
        let plain = |c: &Config| {
            let i = |i: &Integration| {
                (
                    i.id.clone(),
                    i.kind,
                    i.name.clone(),
                    i.role.clone(),
                    i.url.clone(),
                    i.secret.clone(),
                    i.secret_optional,
                )
            };
            (
                c.integrations.iter().map(i).collect::<Vec<_>>(),
                c.arrs.clone(),
                c.seerr.clone(),
                c.tautulli.clone(),
                (c.downloads.clone(), c.processors.clone()),
                c.management_path,
                c.warnings.clone(),
            )
        };
        let named: [(&str, &str, &str); 15] = [
            ("radarr", "RADARR_URL", "RADARR_API_KEY"),
            ("sonarr", "SONARR_URL", "SONARR_API_KEY"),
            ("seerr", "SEERR_URL", "SEERR_API_KEY"),
            ("tautulli", "TAUTULLI_URL", "TAUTULLI_API_KEY"),
            ("bazarr", "BAZARR_URL", "BAZARR_API_KEY"),
            ("maintainerr", "MAINTAINERR_URL", "MAINTAINERR_API_KEY"),
            ("cleanuparr", "CLEANUPARR_URL", "CLEANUPARR_API_KEY"),
            ("qbittorrent", "QBIT_URL", "QBIT_PASS"),
            ("transmission", "TRANSMISSION_URL", "TRANSMISSION_PASS"),
            ("deluge", "DELUGE_URL", "DELUGE_PASS"),
            ("sabnzbd", "SABNZBD_URL", "SABNZBD_API_KEY"),
            ("nzbget", "NZBGET_URL", "NZBGET_PASS"),
            ("prowlarr", "PROWLARR_URL", "PROWLARR_API_KEY"),
            ("jackett", "JACKETT_URL", "JACKETT_API_KEY"),
            ("tdarr", "TDARR_URL", "TDARR_API_KEY"),
        ];
        for (id, url, key) in named {
            let id = known(id).unwrap();
            let given = config(&[(url, "http://there:7000"), (key, "k")]);
            let mut saved = config(&[]);
            assert!(!pinned(&saved, id) && pinned(&given, id));
            assert!(free(&saved, id, "http://there:7000"));
            let word = takes_password(integration(id).unwrap());
            let secrets = Secrets {
                key: (!word).then(|| "k".to_string()),
                password: word.then(|| "k".to_string()),
            };
            let row = at(id, Some("http://there:7000"));
            lay(&mut saved, id, &row, secrets.clone());
            assert!(plain(&saved) == plain(&given), "{id}");
            assert!(!pinned(&saved, id) && !free(&saved, "ai", "http://there:7000"));
            // Given again it is still one, and without it nothing of it is left.
            lay(&mut saved, id, &row, secrets);
            assert!(plain(&saved) == plain(&given), "{id}");
            let none = without(&saved, id);
            assert!(none.integrations.is_empty() && none.arrs.is_empty());
            assert!(none.seerr.is_empty() && none.tautulli.is_none());
            assert!(none.downloads.is_empty() && none.processors.is_empty());
            // It is reached, and nothing in it can be changed by what only reads it.
            let allow = super::super::service::allowlist(&saved).unwrap();
            assert_eq!(
                allow.hosts().filter(|(at, _)| at.contains("there")).count(),
                1,
                "{id}"
            );
        }
    }

    #[test]
    fn a_manager_connected_on_the_page_leaves_a_fixed_path_alone() {
        for (fixed, then) in [(None, "connected"), (Some("native"), "native")] {
            let mut c = match fixed {
                Some(path) => config(&[("SINGULARR_MANAGEMENT_PATH", path)]),
                None => config(&[]),
            };
            let row = at("radarr", Some("http://there:7000"));
            let secrets = Secrets {
                key: Some("k".into()),
                password: None,
            };
            lay(&mut c, "radarr", &row, secrets);
            assert_eq!(c.management_path, then);
            assert_eq!(c.arrs.len(), 1);
        }
    }

    #[test]
    fn a_saved_source_that_rests_keeps_what_came_from_it() {
        let mut c = config(&[("QBIT_URL", "http://q:8080"), ("QBIT_PASS", "p")]);
        assert_eq!(c.catalog_keep(None).unwrap(), ["qbittorrent"]);
        c.resting_services.push("radarr");
        assert_eq!(c.catalog_keep(None).unwrap(), ["qbittorrent", "radarr"]);
        // Subtitles and cleanup hold no catalog of their own.
        let c = config(&[("BAZARR_URL", "http://b:6767"), ("BAZARR_API_KEY", "k")]);
        assert_eq!(c.catalog_keep(None), None);
    }

    #[test]
    fn what_the_environment_names_is_the_environment_s() {
        let c = config(&[("SINGULARR_OPENSUBTITLES_USER", "someone")]);
        let shown = view(&c, OPENSUBTITLES, Some(&at(OPENSUBTITLES, None)));
        assert_eq!(shown.source, ConnectionSource::Deployment);
        assert!(!shown.editable && !shown.connected);
        assert!(shown.user.is_none() && !shown.password_set);
        let c = config(&[("SINGULARR_WHISPER_URL", "http://me:secret@w:9000")]);
        let shown = view(&c, WHISPER, None);
        assert!(shown.connected && !shown.address.unwrap().contains("secret"));
        // Nothing anywhere: it can be connected.
        let shown = view(&c, AI, None);
        assert_eq!(
            (shown.source, shown.editable, shown.revision),
            (ConnectionSource::None, true, 0)
        );
    }
}
