//! The host owns each manager's credentials, approved transport and grants.
use crate::core::config::ArrConfig;
use crate::core::outbound::{
    AccessSwitch, Body, CallKind, Class, Method, OutRequest, OutResponse, Outbound, SendCheck,
    expect_ok,
};
use serde_json::Value;
pub use singularr_connector_managers::*;
use singularr_sdk::{
    async_trait,
    kinds::{EngineError, LibraryEngine},
};
use std::sync::Arc;

struct Configured {
    id: String,
    base: String,
    api_key: String,
    out: Outbound,
}

fn configured(config: &ArrConfig, out: Outbound) -> Option<Arc<dyn Endpoint>> {
    let endpoint = Configured {
        id: config.id.clone(),
        base: config.url.clone()?,
        api_key: config.api_key.clone()?,
        out,
    };
    Some(Arc::new(endpoint))
}

pub fn connect(config: &ArrConfig, out: Outbound) -> Option<ArrClient> {
    Some(ArrClient::new(
        config.id.clone(),
        config.library.clone(),
        config.kind,
        configured(config, out)?,
    ))
}

pub fn adapter(config: &ArrConfig, out: &Outbound) -> Option<Arc<dyn LibraryEngine>> {
    Some((registration(config.kind).connect)(
        config.id.clone(),
        config.library.clone(),
        configured(config, out.clone())?,
    ))
}

struct FolderAuthority {
    access: AccessSwitch,
    assigning: bool,
}

#[async_trait]
impl SendCheck for FolderAuthority {
    async fn allows(&self) -> bool {
        self.granted_at_dispatch()
    }

    fn granted_at_dispatch(&self) -> bool {
        if self.assigning {
            self.access.allows_all(&[FOLDERS, EDIT])
        } else {
            self.access.allows(FOLDERS)
        }
    }
}

struct Authority<'a> {
    access: AccessSwitch,
    check: &'a dyn SendCheck,
}

impl Authority<'_> {
    fn granted(&self) -> bool {
        self.access.allows_all(&[EDIT, IMPORT_EDIT])
    }
}

#[async_trait]
impl SendCheck for Authority<'_> {
    async fn allows(&self) -> bool {
        self.granted() && self.check.allows().await && self.granted()
    }

    fn granted_at_dispatch(&self) -> bool {
        self.check.granted_at_dispatch() && self.granted()
    }
}

impl Configured {
    fn refused(&self) -> EngineError {
        EngineError::NotSent {
            engine: self.id.clone(),
            message: "Check the manager, import settings and permissions.".into(),
        }
    }

    fn request(
        &self,
        method: Method,
        path: &str,
        body: Body,
        class: Class,
    ) -> Result<OutRequest, EngineError> {
        if !path.starts_with("/api/v3/") || path.contains(['#', '\\']) {
            return Err(self.refused());
        }
        let req = OutRequest {
            method,
            url: format!("{}{path}", self.base),
            body,
            headers: vec![],
            timeout: None,
            kind: CallKind::Other,
        };
        self.out
            .admit_integration(&req, &self.id, &self.base, Some(class))?;
        Ok(req.header("X-Api-Key", self.api_key.clone()))
    }
}

#[async_trait]
impl Endpoint for Configured {
    async fn read(&self, path: &str, kind: Read) -> Result<OutResponse, EngineError> {
        let mut req = self.request(Method::Get, path, Body::None, Class::Read)?;
        if kind == Read::Interactive {
            req = req.timeout(SEARCH_TIMEOUT);
        }
        let url = req.url.clone();
        let mut res = self.out.send(req).await?;
        if kind != Read::Optional || res.status != 404 {
            expect_ok(&url, &res)?;
        }
        if path == "/api/v3/system/status" {
            // Both Test and scheduled reads publish this status. Keep the key
            // at the transport boundary, even if the server echoes it in JSON.
            #[derive(serde::Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Status {
                app_name: Option<String>,
                version: Option<String>,
            }
            let status: Status =
                serde_json::from_slice(&res.body).map_err(|_| EngineError::Decode {
                    engine: self.id.clone(),
                    what: "system status",
                    message: "Invalid manager status".into(),
                })?;
            let version = status.version.filter(|v| {
                !v.is_empty()
                    && v.len() <= 48
                    && v.bytes().all(|c| c.is_ascii_digit() || c == b'.')
                    && !v.contains(&self.api_key)
            });
            let app = status.app_name.map(|name| {
                if name.eq_ignore_ascii_case("radarr") {
                    "Radarr"
                } else if name.eq_ignore_ascii_case("sonarr") {
                    "Sonarr"
                } else {
                    "Unknown manager"
                }
            });
            res.body = serde_json::json!({"appName":app,"version":version})
                .to_string()
                .into_bytes();
        }
        res.headers.clear();
        Ok(res)
    }

    async fn act(
        &self,
        action: &'static str,
        method: Method,
        path: &str,
        body: Body,
    ) -> Result<OutResponse, EngineError> {
        if matches!(action, DELETE_FILE | MARK_FAILED | IMPORT_EDIT | FOLDERS) {
            return Err(self.refused());
        }
        let req = self.request(method, path, body, Class::Act(action))?;
        let url = req.url.clone();
        let mut res = self.out.send(req).await?;
        if !matches!(res.status, 400 | 404 | 409 | 422) {
            expect_ok(&url, &res)?;
        }
        res.headers.clear();
        Ok(res)
    }

    async fn save_folder(&self, movie: Option<i64>, record: Value) -> Result<(), EngineError> {
        let guard = FolderAuthority {
            access: self
                .out
                .allowlist()
                .switch_at(&self.id, &self.base)
                .ok_or_else(|| self.refused())?,
            assigning: movie.is_some(),
        };
        let (action, method, path) = match movie {
            Some(id) => (
                EDIT,
                Method::Put,
                format!("/api/v3/movie/{id}?moveFiles=false"),
            ),
            None => (FOLDERS, Method::Post, "/api/v3/rootfolder".to_owned()),
        };
        if !guard.granted_at_dispatch() {
            return Err(self.refused());
        }
        let req = self.request(
            method,
            &path,
            Body::Json(record.to_string()),
            Class::Act(action),
        )?;
        let url = req.url.clone();
        let res = self.out.send_checked(req, &guard).await?;
        expect_ok(&url, &res)?;
        Ok(())
    }

    fn may_edit_import(&self) -> bool {
        self.out
            .allowlist()
            .switch_at(&self.id, &self.base)
            .is_some_and(|access| access.allows_all(&[EDIT, IMPORT_EDIT]))
    }

    async fn edit_import(
        &self,
        path: &str,
        record: Value,
        check: &dyn SendCheck,
    ) -> Result<(), EngineError> {
        let access = self
            .out
            .allowlist()
            .switch_at(&self.id, &self.base)
            .ok_or_else(|| self.refused())?;
        let guard = Authority { access, check };
        if !guard.granted() {
            return Err(self.refused());
        }
        let req = self.request(
            Method::Put,
            path,
            Body::Json(record.to_string()),
            Class::Act(EDIT),
        )?;
        let url = req.url.clone();
        let res = self.out.send_checked(req, &guard).await?;
        expect_ok(&url, &res)?;
        Ok(())
    }

    fn may_recover(&self, action: &'static str, method: Method, path: &str) -> bool {
        matches!(action, DELETE_FILE | MARK_FAILED)
            && self
                .request(method, path, Body::None, Class::Act(action))
                .is_ok()
    }

    async fn recover(
        &self,
        action: &'static str,
        method: Method,
        path: &str,
        check: &dyn SendCheck,
    ) -> Result<u16, EngineError> {
        if !matches!(action, DELETE_FILE | MARK_FAILED) {
            return Err(self.refused());
        }
        let req = self.request(method, path, Body::None, Class::Act(action))?;
        let url = req.url.clone();
        let res = self.out.send_checked(req, check).await?;
        expect_ok(&url, &res)?;
        Ok(res.status)
    }
}

#[cfg(test)]
mod tests;
