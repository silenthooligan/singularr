//! Only this display projection crosses from the receipt query to the inbox.
use super::super::model::{By, RequestItem, RuleLine, TitleCard};
use super::super::{labels, requests};
use chrono::{DateTime, Utc};

#[derive(serde::Deserialize)]
pub(super) struct Receipt {
    pub id: i64,
    kind: String,
    tmdb_id: i64,
    title: String,
    year: Option<i32>,
    person: String,
    person_id: i64,
    at: DateTime<Utc>,
    seasons: Vec<i32>,
    status: String,
    label: String,
    detail: Option<String>,
}

impl Receipt {
    pub(super) fn item(self) -> RequestItem {
        let title = TitleCard {
            id: labels::title_id(&self.kind, Some(self.tmdb_id)),
            kind: self.kind.clone(),
            title: self.title,
            year: self.year,
            poster: None,
            rating: None,
            rating_sources: Vec::new(),
            state: None,
        };
        let by = By {
            id: Some(format!("u-{}", self.person_id)),
            name: self.person,
        };
        let rules = self
            .detail
            .into_iter()
            .map(|detail| RuleLine {
                label: "Season decisions".into(),
                result: "skip".into(),
                detail,
            })
            .collect();
        RequestItem {
            id: format!("connected-{}", self.id),
            title,
            what: requests::what(&self.kind, &self.seasons),
            target: "HD".into(),
            by,
            at: self.at,
            status: self.status,
            withdrawn: false,
            progress: None,
            note: Some(self.label),
            rules,
            counts: None,
            queue: Vec::new(),
        }
    }
}
