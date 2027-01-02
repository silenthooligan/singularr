//! Finding the services that run beside Singularr already (#845), so a new installation starts from
//! a list and not from a settings file.
//!
//! - It runs on the owner's press alone, and asks a fixed list: the usual names and ports of the
//!   services that can be connected, on the network Singularr is on, on the machine it runs on, and
//!   on the hosts of the page and of what is connected. One GET each, without a key. A name that
//!   leads outside the owner's own network is not asked.
//! - A service is named by what it answers, never by its port.
//! - A connected service can name others (Prowlarr its applications, Radarr its download clients).
//!   Those are passed on as they were said and are not asked.
//! - Nothing is saved and nothing connects. The owner picks one and enters its key.
use super::service_connection::{self as services, takes_password};
use crate::core::config::{
    Config, Integration, IntegrationType, forbidden_plex_ip, given_service_url,
};
use crate::core::outbound::{Allowlist, Outbound};
use crate::engines::connection;
use futures::future::BoxFuture;
use futures::{FutureExt, StreamExt};
use serde::Serialize;
use serde_json::Value;
use singularr_sdk::ai::{AI, AI_NAME};
use singularr_sdk::http::{Breaker, Calls, HttpProfile, OutRequest, OutResponse, Retry};
use singularr_sdk::whisper::{WHISPER, WHISPER_NAME};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;
use utoipa::ToSchema;

const LABEL: &str = "finder";
/// How long one address has to answer.
const PATIENCE: Duration = Duration::from_secs(2);
/// How long all of it may take.
const AT_MOST: Duration = Duration::from_secs(12);
const AT_ONCE: usize = 24;
/// A page that names itself does so at its top.
const MAX_BODY: usize = 256 * 1024;
const PROFILE: HttpProfile = HttpProfile {
    max_body: MAX_BODY,
    in_flight: AT_ONCE as u16,
    retry: Retry {
        attempts: 1,
        ..HttpProfile::DEFAULT.retry
    },
    // Most of the addresses are silent. That says nothing about the next one.
    breaker: Breaker {
        failures: u16::MAX,
        ..HttpProfile::DEFAULT.breaker
    },
    ..HttpProfile::DEFAULT
};

/// A service that was found, ready to be connected once its key is known.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FoundService {
    /// The id it is connected under: `radarr`.
    pub id: String,
    pub name: String,
    /// Where the server reaches it, or where the service that names it does.
    pub address: String,
    /// The connected service that names it. Null: it answered at this address itself.
    pub named_by: Option<String>,
    /// It asks for a password instead of an API key.
    pub password: bool,
}

/// How one service is known: where it is by default, and what it answers without a key.
struct Look {
    id: &'static str,
    /// The names it usually has on a container network.
    names: &'static [&'static str],
    port: u16,
    path: &'static str,
    itself: fn(&OutResponse) -> bool,
}

fn title(res: &OutResponse, name: &str) -> bool {
    let text = String::from_utf8_lossy(&res.body).to_ascii_lowercase();
    let Some((_, rest)) = text.split_once("<title") else {
        return false;
    };
    let said = rest.split("</title").next().unwrap_or_default();
    res.ok() && said.contains(name)
}

fn json(res: &OutResponse, holds: fn(&Value) -> bool) -> bool {
    res.ok() && serde_json::from_slice::<Value>(&res.body).is_ok_and(|v| holds(&v))
}

fn realm(res: &OutResponse, name: &str) -> bool {
    let asked = res.header("www-authenticate").unwrap_or_default();
    res.status == 401 && asked.to_ascii_lowercase().contains(name)
}

const LOOKS: [Look; 19] = [
    Look {
        id: "radarr",
        names: &["radarr"],
        port: 7878,
        path: "/login",
        itself: |r| title(r, "radarr"),
    },
    Look {
        id: "sonarr",
        names: &["sonarr"],
        port: 8989,
        path: "/login",
        itself: |r| title(r, "sonarr"),
    },
    Look {
        id: "prowlarr",
        names: &["prowlarr", "gluetun"],
        port: 9696,
        path: "/login",
        itself: |r| title(r, "prowlarr"),
    },
    Look {
        id: "jackett",
        names: &["jackett", "gluetun"],
        port: 9117,
        path: "/UI/Login",
        itself: |r| title(r, "jackett"),
    },
    Look {
        id: "qbittorrent",
        names: &["qbittorrent", "gluetun"],
        port: 8080,
        path: "/",
        itself: |r| title(r, "qbittorrent"),
    },
    Look {
        id: "transmission",
        names: &["transmission", "gluetun"],
        port: 9091,
        path: "/transmission/rpc",
        itself: |r| {
            realm(r, "transmission")
                || (r.status == 409 && r.header("x-transmission-session-id").is_some())
        },
    },
    Look {
        id: "deluge",
        names: &["deluge", "gluetun"],
        port: 8112,
        path: "/",
        itself: |r| title(r, "deluge"),
    },
    Look {
        id: "sabnzbd",
        names: &["sabnzbd", "gluetun"],
        port: 8080,
        path: "/api?mode=version&output=json",
        // It refuses a host name it was not told of, in words of its own.
        itself: |r| {
            json(r, |v| {
                v["version"].is_string() && v.as_object().is_some_and(|all| all.len() == 1)
            }) || (r.status == 403
                && String::from_utf8_lossy(&r.body).contains("Hostname verification failed"))
        },
    },
    Look {
        id: "nzbget",
        names: &["nzbget", "gluetun"],
        port: 6789,
        path: "/",
        itself: |r| realm(r, "nzbget") || title(r, "nzbget"),
    },
    Look {
        id: "seerr",
        names: &["seerr", "overseerr", "jellyseerr"],
        port: 5055,
        path: "/api/v1/status",
        itself: |r| {
            json(r, |v| {
                v["version"].is_string()
                    && v.get("commitTag").is_some()
                    && v.get("status").is_none()
            })
        },
    },
    Look {
        id: "tautulli",
        names: &["tautulli"],
        port: 8181,
        path: "/status",
        itself: |r| {
            json(r, |v| {
                v["result"] == "success" && v.get("message").is_some()
            })
        },
    },
    Look {
        id: "bazarr",
        names: &["bazarr"],
        port: 6767,
        path: "/",
        itself: |r| title(r, "bazarr"),
    },
    Look {
        id: "maintainerr",
        names: &["maintainerr"],
        port: 6246,
        path: "/api/app/status",
        itself: |r| {
            json(r, |v| {
                v["status"] == 1 && v["version"].is_string() && v.get("commitTag").is_some()
            })
        },
    },
    Look {
        id: "cleanuparr",
        names: &["cleanuparr"],
        port: 11011,
        path: "/",
        itself: |r| title(r, "cleanuparr"),
    },
    Look {
        id: "tdarr",
        names: &["tdarr", "tdarr-server"],
        port: 8265,
        path: "/api/v2/status",
        itself: |r| {
            json(r, |v| {
                v["version"].is_string() && v.get("isProduction").is_some()
            })
        },
    },
    Look {
        id: "jellyfin",
        names: &["jellyfin"],
        port: 8096,
        path: "/System/Info/Public",
        itself: |r| json(r, |v| v["ProductName"] == "Jellyfin Server"),
    },
    // Emby answers the same, and does not name its product.
    Look {
        id: "emby",
        names: &["emby", "embyserver"],
        port: 8096,
        path: "/System/Info/Public",
        itself: |r| {
            json(r, |v| {
                v["Id"].is_string() && v["Version"].is_string() && v.get("ProductName").is_none()
            })
        },
    },
    Look {
        id: WHISPER,
        names: &["whisper", "whisper-asr-webservice"],
        port: 9000,
        path: "/openapi.json",
        itself: |r| {
            json(r, |v| {
                let paths = &v["paths"];
                paths.get("/asr").is_some() || paths.get("/v1/audio/transcriptions").is_some()
            })
        },
    },
    Look {
        id: AI,
        names: &["ollama"],
        port: 11434,
        path: "/",
        itself: |r| r.ok() && r.body.starts_with(b"Ollama is running"),
    },
];

fn name_of(id: &str) -> &'static str {
    match id {
        WHISPER => WHISPER_NAME,
        AI => AI_NAME,
        _ => services::integration(id).map_or("", |kind| kind.label()),
    }
}

/// Whether this service is connected already, on the page or by the environment.
fn connected(config: &Config, id: &str) -> bool {
    match id {
        WHISPER => config.whisper.is_some(),
        AI => config.ai.is_some(),
        _ => {
            let kind = services::integration(id);
            let same = |i: &Integration| Some(i.kind) == kind;
            config
                .integrations
                .iter()
                .any(|i| same(i) && i.configured())
        }
    }
}

/// An address the page would take for this service: `None` for one that is another connection's.
fn usable(config: &Config, id: &'static str, address: &str) -> Option<String> {
    let address = given_service_url(address)?;
    services::free(config, id, &address).then_some(address)
}

fn found(id: &str, address: String, named_by: Option<&str>) -> FoundService {
    FoundService {
        id: id.to_string(),
        name: name_of(id).to_string(),
        address,
        named_by: named_by.map(str::to_string),
        password: services::integration(id).is_some_and(takes_password),
    }
}

/// The host of an address as it is written in one: an IPv6 address keeps its brackets.
fn host_of(address: &str) -> Option<String> {
    let url = reqwest::Url::parse(address).ok()?;
    url.host_str().map(str::to_ascii_lowercase)
}

fn loops_back(host: &str) -> bool {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    bare.eq_ignore_ascii_case("localhost")
        || bare.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// Whether an address is on the owner's own network, or on this machine.
fn own_network(ip: IpAddr) -> bool {
    let own = match ip {
        IpAddr::V4(ip) => {
            // 100.64/10: a tailnet.
            let [a, b, ..] = ip.octets();
            ip.is_private() || ip.is_loopback() || (a == 100 && b & 0xc0 == 64)
        }
        IpAddr::V6(ip) => match ip.to_ipv4_mapped() {
            Some(ip) => return own_network(IpAddr::V4(ip)),
            None => ip.is_unique_local() || ip.is_loopback(),
        },
    };
    own && !forbidden_plex_ip(ip)
}

/// The gateway of the default route: on a container network, the machine the containers run on.
/// `routes`: `/proc/net/route`, its addresses in hexadecimal with the last part first.
fn gateway(routes: &str) -> Option<Ipv4Addr> {
    routes.lines().skip(1).find_map(|line| {
        let mut parts = line.split_whitespace().skip(1);
        let (to, via) = (parts.next()?, parts.next()?);
        let via = u32::from_str_radix(via, 16).ok()?;
        (to == "00000000" && via != 0).then(|| Ipv4Addr::from(via.swap_bytes()))
    })
}

/// The hosts every service is looked for on, beside its own names: where something is connected
/// already, the host of the page, and the machine the server runs on.
pub fn shared_hosts(config: &Config, page: Option<&str>) -> Vec<String> {
    let routes = std::fs::read_to_string("/proc/net/route").unwrap_or_default();
    let connected = config.integrations.iter().filter_map(|i| i.url.as_deref());
    let connected = connected.filter_map(host_of);
    let page = page.and_then(|host| host_of(&format!("http://{host}")));
    let page = page.filter(|host| !loops_back(host));
    let machine = [
        Some("host.docker.internal".to_string()),
        gateway(&routes).map(|ip| ip.to_string()),
        // A server that runs without a container has the others beside it.
        Some("127.0.0.1".to_string()),
    ];
    let mut hosts: Vec<String> = Vec::new();
    for host in connected.chain(page).chain(machine.into_iter().flatten()) {
        if !hosts.contains(&host) {
            hosts.push(host);
        }
    }
    hosts
}

/// These calls, so many at once, and what came of each in their order.
async fn together<T: Send>(calls: Vec<BoxFuture<'_, T>>) -> Vec<T> {
    let calls = futures::stream::iter(calls);
    calls.buffered(AT_ONCE).collect().await
}

/// The addresses of a host on the owner's own network. None: it has none, or one outside it.
async fn addresses(out: &Outbound, host: &str) -> Vec<IpAddr> {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    let asked = tokio::time::timeout(PATIENCE, out.resolve(bare, 80)).await;
    let ips = asked.ok().and_then(Result::ok).unwrap_or_default();
    let ips: Vec<IpAddr> = ips.iter().map(|a| a.ip()).collect();
    if ips.iter().all(|ip| own_network(*ip)) {
        ips
    } else {
        Vec::new()
    }
}

/// Whether this service answers at this address.
async fn answers(out: &Outbound, look: &Look, address: &str, ips: &[IpAddr]) -> bool {
    let addrs: Vec<SocketAddr> = ips.iter().map(|ip| (*ip, look.port).into()).collect();
    let mut req = OutRequest::get(format!("{address}{}", look.path));
    req.timeout = Some(PATIENCE);
    let res = out.send_pinned(req, &addrs, LABEL).await;
    res.is_ok_and(|res| (look.itself)(&res))
}

/// Ask the list. The first host in its order that answers as a service stands for it.
pub async fn look(config: &Config, out: &Outbound, shared: &[String]) -> Vec<FoundService> {
    let looks: Vec<&'static Look> = LOOKS.iter().filter(|l| !connected(config, l.id)).collect();
    let mut asks: Vec<(usize, &'static Look, String)> = Vec::new();
    for look in looks {
        let own = look.names.iter().map(|n| n.to_string());
        let mut hosts: Vec<String> = Vec::new();
        for host in own.chain(shared.iter().cloned()) {
            if !hosts.contains(&host) {
                hosts.push(host);
            }
        }
        for (at, host) in hosts.into_iter().enumerate() {
            asks.push((at, look, host));
        }
    }
    let mut allow = Allowlist::default();
    let base = |look: &Look, host: &str| format!("http://{host}:{}", look.port);
    for (_, look, host) in &asks {
        let same = asks
            .iter()
            .filter(|(_, l, h)| l.port == look.port && h == host);
        let calls = same.fold(Calls::default(), |calls, (_, l, _)| {
            calls.get(l.path.split('?').next().unwrap_or(l.path))
        });
        // A host that does not fit in an address is not asked.
        let _ = allow.allow_integration(LABEL, &base(look, host), calls);
    }
    allow.set_profile(LABEL, PROFILE);
    let out = out.relisted(allow);
    let mut hosts: Vec<&String> = asks.iter().map(|(_, _, host)| host).collect();
    hosts.sort();
    hosts.dedup();
    let all = async {
        // Each name is looked up once, and only the addresses that were judged are connected to.
        let calls = hosts.iter().map(|host| addresses(&out, host).boxed());
        let ips = together(calls.collect()).await;
        let known: HashMap<&String, Vec<IpAddr>> = hosts.into_iter().zip(ips).collect();
        let at: Vec<(usize, &'static Look, String, &Vec<IpAddr>)> = asks
            .iter()
            .filter_map(|(at, look, host)| {
                let ips = known.get(host).filter(|ips| !ips.is_empty())?;
                Some((*at, *look, base(look, host), ips))
            })
            .collect();
        let calls = at.iter().map(|(_, look, address, ips)| {
            let call = answers(&out, look, address, ips);
            call.boxed()
        });
        let yes = together(calls.collect()).await;
        let each = at.iter().zip(yes).filter(|(_, yes)| *yes);
        each.map(|((at, look, address, _), _)| (*at, *look, address.clone()))
            .collect::<Vec<_>>()
    };
    let mut answers = tokio::time::timeout(AT_MOST, all).await.unwrap_or_default();
    answers.sort_by_key(|(at, look, _)| (look.id, *at));
    answers.dedup_by_key(|(_, look, _)| look.id);
    LOOKS
        .iter()
        .filter_map(|look| {
            let (.., address) = answers.iter().find(|(_, l, _)| l.id == look.id)?;
            Some(found(look.id, usable(config, look.id, address)?, None))
        })
        .collect()
}

/// An address as a service keeps it: in parts.
fn built(host: &Value, port: &Value, secure: &Value, below: &Value) -> Option<String> {
    let host = host.as_str().map(str::trim).filter(|h| !h.is_empty())?;
    let port = port
        .as_u64()
        .or_else(|| port.as_str().and_then(|p| p.trim().parse().ok()))?;
    let scheme = if secure.as_bool() == Some(true) {
        "https"
    } else {
        "http"
    };
    let below = below.as_str().unwrap_or_default().trim_matches('/');
    let slash = if below.is_empty() { "" } else { "/" };
    Some(format!("{scheme}://{host}:{port}{slash}{below}"))
}

/// A field of a Radarr, Sonarr or Prowlarr resource: `{"fields": [{"name": .., "value": ..}]}`.
fn field<'a>(resource: &'a Value, name: &str) -> &'a Value {
    let fields = resource["fields"].as_array();
    fields
        .and_then(|all| all.iter().find(|f| f["name"] == name))
        .map_or(&Value::Null, |f| &f["value"])
}

fn known(implementation: &Value, among: &[IntegrationType]) -> Option<&'static str> {
    let word = implementation.as_str()?;
    let kind = among
        .iter()
        .find(|k| k.as_str().eq_ignore_ascii_case(word))?;
    Some(kind.as_str())
}

fn clients(list: &Value) -> Vec<(&'static str, String)> {
    const KINDS: [IntegrationType; 5] = [
        IntegrationType::Qbittorrent,
        IntegrationType::Transmission,
        IntegrationType::Deluge,
        IntegrationType::Sabnzbd,
        IntegrationType::Nzbget,
    ];
    let each = list.as_array().into_iter().flatten().filter_map(|c| {
        let id = known(&c["implementation"], &KINDS)?;
        // Transmission's own path is no part of its address here.
        let below = (id != "transmission").then(|| field(c, "urlBase"));
        let address = built(
            field(c, "host"),
            field(c, "port"),
            field(c, "useSsl"),
            below.unwrap_or(&Value::Null),
        )?;
        Some((id, address))
    });
    each.collect()
}

/// The indexer managers behind the indexers of a Radarr or a Sonarr: Prowlarr gives each indexer an
/// address that ends in its number, Jackett one below `/api/v2.0/indexers/`.
fn indexer_managers(list: &Value) -> Vec<(&'static str, String)> {
    let each = list.as_array().into_iter().flatten().filter_map(|i| {
        let at = field(i, "baseUrl").as_str()?.trim_end_matches('/');
        if let Some((base, _)) = at.split_once("/api/v2.0/indexers/") {
            return Some(("jackett", base.to_string()));
        }
        let (base, last) = at.rsplit_once('/')?;
        let number = !last.is_empty() && last.bytes().all(|b| b.is_ascii_digit());
        let by = i["name"].as_str().is_some_and(|n| n.contains("(Prowlarr)"));
        (number && by).then(|| ("prowlarr", base.to_string()))
    });
    each.collect()
}

fn applications(list: &Value) -> Vec<(&'static str, String)> {
    const KINDS: [IntegrationType; 2] = [IntegrationType::Radarr, IntegrationType::Sonarr];
    let each = list.as_array().into_iter().flatten().filter_map(|a| {
        let id = known(&a["implementation"], &KINDS)?;
        Some((id, field(a, "baseUrl").as_str()?.to_string()))
    });
    each.collect()
}

/// What Seerr keeps of each of its Radarrs, its Sonarrs and its Tautulli.
fn seerr_servers(id: &'static str, said: &Value) -> Vec<(&'static str, String)> {
    let one = std::slice::from_ref(said);
    let list = said.as_array().map_or(one, Vec::as_slice);
    let each = list.iter().filter_map(|s| {
        let below = s.get("baseUrl").or_else(|| s.get("urlBase"));
        let below = below.unwrap_or(&Value::Null);
        Some((id, built(&s["hostname"], &s["port"], &s["useSsl"], below)?))
    });
    each.collect()
}

fn bazarr_services(said: &Value) -> Vec<(&'static str, String)> {
    let mut all = Vec::new();
    for (id, on) in [("radarr", "use_radarr"), ("sonarr", "use_sonarr")] {
        if said["general"][on].as_bool() == Some(true) {
            let s = &said[id];
            all.extend(built(&s["ip"], &s["port"], &s["ssl"], &s["base_url"]).map(|a| (id, a)));
        }
    }
    let used = said["general"]["enabled_providers"].as_array();
    if used.is_some_and(|p| p.iter().any(|p| p == "whisperai"))
        && let Some(at) = said["whisperai"]["endpoint"].as_str()
    {
        all.push((WHISPER, at.to_string()));
    }
    all
}

type Read = fn(&Value) -> Vec<(&'static str, String)>;

/// What a connected service is asked for the addresses it keeps of others.
fn names(kind: IntegrationType) -> &'static [(&'static str, Read)] {
    match kind {
        IntegrationType::Radarr | IntegrationType::Sonarr => &[
            ("/api/v3/downloadclient", clients),
            ("/api/v3/indexer", indexer_managers),
        ],
        IntegrationType::Prowlarr => &[
            ("/api/v1/applications", applications),
            ("/api/v1/downloadclient", clients),
        ],
        IntegrationType::Seerr => &[
            ("/api/v1/settings/radarr", |v| seerr_servers("radarr", v)),
            ("/api/v1/settings/sonarr", |v| seerr_servers("sonarr", v)),
            ("/api/v1/settings/tautulli", |v| {
                seerr_servers("tautulli", v)
            }),
        ],
        IntegrationType::Bazarr => &[("/api/system/settings", bazarr_services)],
        _ => &[],
    }
}

/// An address that a service on `host` has for itself (`localhost`) is on that host from here.
fn from_there(address: &str, host: &str) -> String {
    match host_of(address) {
        Some(own) if loops_back(&own) => address.replacen(&own, host, 1),
        _ => address.to_string(),
    }
}

/// What one connected service says where it keeps the addresses of others.
async fn said(out: &Outbound, by: &Integration, path: &str) -> Option<Value> {
    let key = by.secret.as_deref().unwrap_or_default();
    let endpoint = out.api_key_endpoint(&by.id, by.url.as_deref()?, path, key);
    let asked = tokio::time::timeout(PATIENCE * 2, endpoint.get(&[])).await;
    serde_json::from_slice(&asked.ok()?.ok()?.body).ok()
}

/// What the connected services name that is not connected, each service once. They are not asked.
pub async fn named(config: &Config, out: &Outbound) -> Vec<FoundService> {
    let mut allow = Allowlist::default();
    for i in &config.integrations {
        let calls = names(i.kind).iter();
        let calls = calls.fold(Calls::default(), |calls, (path, _)| calls.get(path));
        if let (Some(base), false) = (i.url.as_deref(), names(i.kind).is_empty()) {
            let _ = allow.allow_integration(&i.id, base, calls);
        }
    }
    let Ok(out) = connection::direct(out.relisted(allow), config) else {
        return Vec::new();
    };
    let asks: Vec<(&Integration, &str, Read)> = config
        .integrations
        .iter()
        .flat_map(|i| {
            names(i.kind)
                .iter()
                .map(move |(path, read)| (i, *path, *read))
        })
        .collect();
    let calls = asks
        .iter()
        .map(|(by, path, _)| said(&out, by, path).boxed());
    let docs = together(calls.collect()).await;
    let mut all: Vec<FoundService> = Vec::new();
    for ((by, _, read), doc) in asks.iter().zip(docs) {
        let host = by.url.as_deref().and_then(host_of).unwrap_or_default();
        for (id, address) in doc.map(|doc| read(&doc)).unwrap_or_default() {
            if connected(config, id) || all.iter().any(|f| f.id == id) {
                continue;
            }
            if let Some(address) = usable(config, id, &from_there(&address, &host)) {
                all.push(found(id, address, Some(&by.name)));
            }
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn page(text: &str) -> OutResponse {
        OutResponse {
            status: 200,
            headers: Vec::new(),
            body: text.as_bytes().to_vec(),
        }
    }

    fn look_of(id: &str) -> &'static Look {
        LOOKS.iter().find(|l| l.id == id).unwrap()
    }

    #[test]
    fn a_service_is_known_by_what_it_answers() {
        let login = |name: &str| page(&format!("<html><title>Login - {name}</title>{name}"));
        for (id, res) in [
            ("radarr", login("Radarr")),
            ("sonarr", login("Sonarr")),
            ("prowlarr", login("Prowlarr")),
            ("qbittorrent", page("<title>qBittorrent WebUI</title>")),
            ("deluge", page("<title>Deluge: Web UI 2.2</title>")),
            ("sabnzbd", page(r#"{"version": "4.5"}"#)),
            (
                "seerr",
                page(r#"{"version":"3.5.2","commitTag":"x","commitsBehind":0}"#),
            ),
            ("tautulli", page(r#"{"result":"success","message":"Ok"}"#)),
            ("bazarr", page("<title>Bazarr</title>")),
            (
                "maintainerr",
                page(r#"{"status":1,"version":"3","commitTag":"x"}"#),
            ),
            ("cleanuparr", page("<title>Cleanuparr</title>")),
            (
                "tdarr",
                page(r#"{"status":"good","isProduction":true,"version":"2"}"#),
            ),
            (
                "jellyfin",
                page(r#"{"ProductName":"Jellyfin Server","Version":"10.11.5","Id":"x"}"#),
            ),
            (
                "emby",
                page(r#"{"ServerName":"Home","Version":"4.9.1.0","Id":"x"}"#),
            ),
            (WHISPER, page(r#"{"paths":{"/asr":{}}}"#)),
            (AI, page("Ollama is running")),
        ] {
            assert!((look_of(id).itself)(&res), "{id}");
            // No other service is taken for it by the same answer.
            let others = LOOKS.iter().filter(|l| l.id != id && (l.itself)(&res));
            assert_eq!(others.count(), 0, "{id}");
        }
        let asks = |status: u16, name: &str, value: &str| OutResponse {
            status,
            headers: vec![(name.into(), value.into())],
            body: Vec::new(),
        };
        let basic = "www-authenticate";
        assert!((look_of("nzbget").itself)(&asks(
            401,
            basic,
            "Basic realm=\"NZBGet\""
        )));
        let transmission = look_of("transmission").itself;
        assert!(transmission(&asks(409, "x-transmission-session-id", "s")));
        assert!(transmission(&asks(
            401,
            basic,
            "Basic realm=\"Transmission\""
        )));
        assert!(!transmission(&asks(401, basic, "Basic realm=\"NZBGet\"")));
        // A page that only talks of a service is not it.
        assert!(!(look_of("radarr").itself)(&page(
            "<title>Home</title><a>Radarr</a>"
        )));
    }

    #[test]
    fn each_look_is_a_service_the_page_can_connect() {
        for look in &LOOKS {
            assert_eq!(services::known(look.id), Some(look.id));
            assert!(!name_of(look.id).is_empty());
            if let Some(kind) = services::integration(look.id) {
                let usual = format!("http://{}:{}", look.names[0], look.port);
                assert_eq!(kind.manifest().default_address, usual);
            }
        }
        // And every service with an address of its own is looked for.
        for kind in services::INTEGRATIONS {
            assert!(LOOKS.iter().any(|l| l.id == kind.as_str()), "{kind:?}");
        }
    }

    #[test]
    fn only_the_owners_own_network_is_asked() {
        for (ip, own) in [
            ([192, 168, 1, 9], true),
            ([100, 101, 2, 3], true),
            // The address a cloud answers its machines on.
            ([100, 100, 100, 200], false),
        ] {
            assert_eq!(own_network(IpAddr::from(ip)), own, "{ip:?}");
        }
        for (ip, own) in [
            ("172.19.0.4", true),
            ("127.0.0.1", true),
            ("fd12::4", true),
            ("::ffff:10.0.0.2", true),
            ("203.0.113.1", false),
            ("100.128.0.1", false),
            ("169.254.169.254", false),
            ("2001:db8::1", false),
            ("::ffff:8.8.8.8", false),
        ] {
            assert_eq!(own_network(ip.parse().unwrap()), own, "{ip}");
        }
    }

    #[test]
    fn the_machine_is_the_gateway_of_the_default_route() {
        let routes = "Iface\tDestination\tGateway\tFlags\n\
                      eth0\t000013AC\t00000000\t0001\n\
                      eth0\t00000000\t010013AC\t0003\n";
        assert_eq!(gateway(routes), Some(Ipv4Addr::new(172, 19, 0, 1)));
        assert_eq!(gateway("Iface\tDestination\tGateway\n"), None);
    }

    #[test]
    fn the_others_a_service_keeps_are_read_from_its_settings() {
        let fields = |pairs: Value| {
            let pairs = pairs.as_object().unwrap().clone().into_iter();
            pairs
                .map(|(name, value)| json!({"name": name, "value": value}))
                .collect::<Vec<_>>()
        };
        let list = json!([
            {"implementation": "QBittorrent", "fields":
                fields(json!({"host": "gluetun", "port": 8091, "useSsl": false, "urlBase": ""}))},
            {"implementation": "Transmission", "fields":
                fields(json!({"host": "t", "port": 9091, "urlBase": "/transmission/"}))},
            {"implementation": "Sabnzbd", "fields":
                fields(json!({"host": "s", "port": 8080, "useSsl": true, "urlBase": "/sabnzbd"}))},
            {"implementation": "TorrentBlackhole", "fields": fields(json!({"torrentFolder": "/x"}))},
        ]);
        let text = |all: Vec<(&'static str, String)>| {
            let all = all.iter().map(|(id, at)| format!("{id} {at}"));
            all.collect::<Vec<_>>()
        };
        assert_eq!(
            text(clients(&list)),
            [
                "qbittorrent http://gluetun:8091",
                "transmission http://t:9091",
                "sabnzbd https://s:8080/sabnzbd"
            ]
        );
        let indexers = json!([
            {"name": "One (Prowlarr)", "fields": fields(json!({"baseUrl": "http://p:9696/3/"}))},
            {"name": "Two", "fields":
                fields(json!({"baseUrl": "http://j:9117/api/v2.0/indexers/two/results/torznab/"}))},
            {"name": "Three", "fields": fields(json!({"baseUrl": "https://three.example/7"}))},
        ]);
        assert_eq!(
            text(indexer_managers(&indexers)),
            ["prowlarr http://p:9696", "jackett http://j:9117"]
        );
        let apps = json!([
            {"implementation": "Radarr", "fields": fields(json!({"baseUrl": "http://r:7979"}))},
            {"implementation": "Lidarr", "fields": fields(json!({"baseUrl": "http://l:8686"}))},
        ]);
        assert_eq!(text(applications(&apps)), ["radarr http://r:7979"]);
        let servers =
            json!([{"hostname": "r", "port": 7878, "useSsl": false, "baseUrl": "/radarr"}]);
        assert_eq!(
            text(seerr_servers("radarr", &servers)),
            ["radarr http://r:7878/radarr"]
        );
        let bazarr = json!({
            "general": {"use_radarr": true, "use_sonarr": false, "enabled_providers": ["whisperai"]},
            "radarr": {"ip": "127.0.0.1", "port": 7878, "ssl": false, "base_url": "/"},
            "sonarr": {"ip": "s", "port": 8989, "ssl": false, "base_url": "/"},
            "whisperai": {"endpoint": "http://w:9000"},
        });
        assert_eq!(
            text(bazarr_services(&bazarr)),
            ["radarr http://127.0.0.1:7878", "whisper http://w:9000"]
        );
        assert_eq!(
            from_there("http://127.0.0.1:7878", "nas"),
            "http://nas:7878"
        );
        assert_eq!(from_there("http://r:7878", "nas"), "http://r:7878");
    }
}
