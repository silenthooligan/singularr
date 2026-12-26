use crate::core::config::{
    Config, Integration, IntegrationType, MediaServerConfig, MediaServerKind,
};

/// Add a complete saved Plex connection to a copy of the deployment settings. The
/// adapter, strict outbound transport, Settings and the scheduler all consume this
/// same effective configuration. A deployment connection always keeps its authority.
pub fn with_saved_plex(config: &Config, server: &MediaServerConfig) -> Result<Config, String> {
    if server.kind != MediaServerKind::Plex || !server.configured() {
        return Err("A saved Plex connection needs its address and token.".into());
    }
    if super::pinned_server(config).is_some() {
        return Err("Plex is configured by the deployment.".into());
    }
    let url = server.url.as_deref().expect("configured server");
    // Literal addresses bypass DNS in the HTTP connector. Check restored connections at
    // the same boundary as new ones before giving them to any adapter.
    if crate::core::config::plex_base_url(url).is_none() {
        return Err("This address cannot be used for Plex.".into());
    }
    let mut reserved = crate::engines::service::allowlist(config).map_err(|e| e.to_string())?;
    // A listed connection may still await its key or have no adapter yet.
    for i in &config.integrations {
        if let Some(base) = &i.url {
            reserved
                .allow_engine(&i.id, base, &[])
                .map_err(|e| e.to_string())?;
        }
    }
    if reserved.overlaps(url) {
        return Err("The Plex address overlaps another configured service.".into());
    }
    let mut effective = config.clone();
    let kind = IntegrationType::Plex;
    let manifest = kind.manifest();
    let integration = match effective
        .integrations
        .iter()
        .position(|i| i.id == server.id)
    {
        Some(at) if effective.integrations[at].kind == kind => &mut effective.integrations[at],
        Some(_) => return Err("The Plex connection id is already in use.".into()),
        None => {
            effective.integrations.push(Integration {
                id: server.id.clone(),
                kind,
                name: manifest.name.into(),
                role: manifest.role.into(),
                url: None,
                web_url: None,
                user: None,
                secret: None,
                secret_var: String::new(),
                url_var: String::new(),
                access: None,
                access_var: String::new(),
                source: "saved",
                secret_optional: false,
                workspace_key: None,
            });
            effective.integrations.last_mut().expect("added Plex")
        }
    };
    integration.url.clone_from(&server.url);
    integration.secret.clone_from(&server.secret);
    integration.source = "saved";
    if let Some(existing) = effective
        .media_servers
        .iter_mut()
        .find(|m| m.kind == server.kind)
    {
        existing.clone_from(server);
    } else {
        effective.media_servers.push(server.clone());
    }
    Ok(effective)
}
