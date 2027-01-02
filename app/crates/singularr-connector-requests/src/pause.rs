//! Asking turned off and on again, for the guide that takes the requests over. Seerr has no switch
//! for it: what someone may ask for is a permission of their account, and new accounts get the
//! site's default. The bits that allow asking are taken from both and given back as they were.
//! Every other bit stays. An administrator may ask whatever their bits say, so they are left alone.
use super::{API, RawMain, Seerr};
use serde_json::json;
use singularr_sdk::async_trait;
use singularr_sdk::http::{BodyRule, Calls, Method};
use singularr_sdk::kinds::EngineError;
use singularr_sdk::upkeep::{Pausable, Work};

/// The action that turns asking off and on.
pub const PAUSE_REQUESTS: &str = "pause-requests";

const ADMIN: u32 = 2;
/// Asking, in general and by kind, in HD and in 4K, by hand and from a watchlist.
const ASK: u32 =
    32 | 1_024 | 2_048 | 4_096 | 262_144 | 524_288 | 8_388_608 | 16_777_216 | 33_554_432;
/// The default of new accounts, beside the accounts by their numbers.
const NEW: &str = "new";
const MAIN: &str = "/settings/main";

pub(super) fn calls(calls: Calls) -> Calls {
    let one = |field: &str| {
        BodyRule::new()
            .only("", &[field])
            .whole(&format!("/{field}"))
    };
    calls
        .act_with_query(
            PAUSE_REQUESTS,
            Method::Post,
            &format!("{API}/user/{{id}}/settings/permissions"),
            one("permissions"),
            &[],
        )
        .act_with_query(
            PAUSE_REQUESTS,
            Method::Post,
            &format!("{API}{MAIN}"),
            one("defaultPermissions"),
            &[],
        )
}

/// One account or the default, by its id, with everything it may do.
struct Right {
    id: String,
    name: String,
    may: u32,
}

impl Right {
    fn work(self) -> Work {
        Work {
            on: self.may & ASK != 0,
            also: None,
            set: json!({"ask": self.may & ASK}),
            id: self.id,
            name: self.name,
        }
    }
}

impl Seerr {
    async fn rights(&self) -> Result<Vec<Right>, EngineError> {
        let main: RawMain = self.get("settings", MAIN).await?;
        let accounts = self.members().await?;
        Ok(accounts
            .into_iter()
            .filter(|(m, _)| m.seerr_user_id != 1 && m.permissions & ADMIN == 0)
            .map(|(m, name)| Right {
                id: m.seerr_user_id.to_string(),
                name,
                may: m.permissions,
            })
            .chain((main.default_permissions & ADMIN == 0).then(|| Right {
                id: NEW.into(),
                name: "People who sign in for the first time".into(),
                may: main.default_permissions,
            }))
            .collect())
    }
}

#[async_trait]
impl Pausable for Seerr {
    fn action(&self) -> &'static str {
        PAUSE_REQUESTS
    }

    async fn work(&self) -> Result<Vec<Work>, EngineError> {
        Ok(self.rights().await?.into_iter().map(Right::work).collect())
    }

    async fn turn(&self, of: &[Work], on: bool) -> Result<Vec<String>, EngineError> {
        // What it should be, over what it is now: a bit changed there meanwhile stays changed.
        let wanted = |r: &Right| {
            let asked = of.iter().find(|w| w.id == r.id)?;
            let was = asked.set["ask"].as_u64().unwrap_or_default();
            // In range: only these bits of it count.
            let was = (was & u64::from(ASK)) as u32;
            Some(if on { r.may | was } else { r.may & !ASK })
        };
        for r in self.rights().await? {
            let Some(to) = wanted(&r).filter(|to| *to != r.may) else {
                continue;
            };
            let (path, body) = if r.id == NEW {
                (MAIN.to_string(), json!({"defaultPermissions": to}))
            } else {
                let path = format!("/user/{}/settings/permissions", r.id);
                (path, json!({"permissions": to}))
            };
            // The settings come back with the site's key in them. Nothing of the answer is read.
            let status = self.endpoint.pause(&path, &body).await?.status;
            if !(200..300).contains(&status) {
                return Err(EngineError::NotSent {
                    engine: self.id.clone(),
                    message: format!("The site answered {status}"),
                });
            }
        }
        Ok(self
            .rights()
            .await?
            .into_iter()
            .filter(|r| wanted(r).is_some_and(|to| to != r.may))
            .map(|r| r.name)
            .collect())
    }
}
