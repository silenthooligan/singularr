//! Search over what the library has (movies, shows, collections, albums and artists), behind
//! one port with two providers:
//!
//! - **Built in** (`builtin`): PostgreSQL over the module's own copy of the documents
//!   (`search_documents`), matching words and word prefixes, and similar words where the
//!   database has the trigram extension. Always written, always there: it needs nothing a plain
//!   install does not have.
//! - **Meilisearch** (`meili`): used when `SINGULARR_SEARCH_URL` and `SINGULARR_SEARCH_KEY` are
//!   set. Typo tolerant and ranked by Meilisearch. Its index is `<SINGULARR_SEARCH_PREFIX>library`.
//!
//! The index pass (`index`) writes the documents to both, in full at start and again after the
//! catalog or the music changes (and every `SINGULARR_SEARCH_INDEX_SECS`). A search Meilisearch
//! cannot answer is answered built in, and the status says so; nothing fails without it.
//!
//! The module sits between `homemovies` and `face` in the layer order: it reads the catalog,
//! the music read model and the metadata cache through their own functions, and keeps its SQL
//! in `store.rs`.

pub mod model;

#[cfg(feature = "ssr")]
pub mod builtin;
#[cfg(feature = "ssr")]
pub mod index;
#[cfg(feature = "ssr")]
pub mod meili;
#[cfg(feature = "ssr")]
pub mod store;

#[cfg(feature = "ssr")]
pub use service::*;

#[cfg(feature = "ssr")]
mod service {
    use super::builtin::Builtin;
    use super::meili::Meili;
    use super::model::{SearchDoc, SearchStatus};
    use super::store;
    use crate::core::config::Config;
    use crate::core::error::{AppError, AppResult};
    use crate::core::outbound::{Outbound, OutboundError};
    use async_trait::async_trait;
    use sqlx::PgPool;
    use std::sync::Mutex;

    pub const BUILTIN: &str = "postgresql";
    pub const MEILISEARCH: &str = "meilisearch";

    /// The kinds of document, in the order a search answer lists them.
    pub const KINDS: [&str; 5] = ["movie", "show", "collection", "album", "artist"];

    #[derive(Debug, thiserror::Error)]
    pub enum SearchError {
        #[error("the search index could not be read or written: {0}")]
        Database(#[from] sqlx::Error),
        #[error(transparent)]
        Outbound(#[from] OutboundError),
        #[error("Meilisearch answered: {0}")]
        Meili(String),
    }

    /// A document found, with the provider's score (compared only within one answer).
    #[derive(Debug, Clone, PartialEq)]
    pub struct Hit {
        pub doc: SearchDoc,
        pub score: f64,
    }

    #[async_trait]
    pub trait SearchProvider: Send + Sync {
        /// `postgresql` or `meilisearch`.
        fn id(&self) -> &'static str;
        /// Replace every document with these. Returns the documents the index holds now.
        async fn replace(&self, docs: &[SearchDoc]) -> Result<u64, SearchError>;
        /// The best documents for the words, at most `limit` of each kind asked, best first
        /// within a kind.
        async fn search(
            &self,
            query: &str,
            kinds: &[String],
            limit: usize,
        ) -> Result<Vec<Hit>, SearchError>;
        /// Documents in the index.
        async fn documents(&self) -> Result<i64, SearchError>;
    }

    /// Hits and the provider that found them.
    pub struct Found {
        pub hits: Vec<Hit>,
        pub provider: &'static str,
    }

    /// What one index pass did, per provider.
    #[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
    pub struct IndexReport {
        pub documents: usize,
        pub builtin: Result<u64, String>,
        pub meilisearch: Option<Result<u64, String>>,
    }

    /// The search service: the built-in provider, and Meilisearch in front of it when it is
    /// configured.
    pub struct Search {
        pool: PgPool,
        builtin: Builtin,
        meili: Option<Meili>,
        prefix_warning: Option<&'static str>,
        /// The last failure of Meilisearch, cleared by its next success.
        meili_error: Mutex<Option<String>>,
        /// The first media server, whose albums and artists have the short ids.
        first_server: Option<String>,
    }

    impl Search {
        pub fn new(pool: PgPool, config: &Config, out: &Outbound) -> Search {
            let search = &config.search;
            Search {
                builtin: Builtin::new(pool.clone()),
                meili: search
                    .meilisearch()
                    .map(|(url, key)| Meili::new(url, key, &search.prefix, out.clone())),
                pool,
                prefix_warning: if search.url.is_some() && search.key.is_some() {
                    search.prefix_warning()
                } else {
                    None
                },
                meili_error: Mutex::new(None),
                first_server: config.first_media_server().map(str::to_string),
            }
        }

        /// The first media server's id: its albums and artists are `album-<key>`, any other
        /// server's `album-<server>_<key>` (`music::model::server_music_id`).
        pub async fn index_releases(&self) -> AppResult<()> {
            use sqlx::Row;
            let Some(meili) = &self.meili else {
                return Ok(());
            };
            // Periodically repair an independently restored or rebuilt search index from PostgreSQL.
            let mut tx = self.pool.begin().await?;
            let refresh=sqlx::query("INSERT INTO release_projection_check VALUES(true,now()) ON CONFLICT(id) DO UPDATE SET refreshed=now() WHERE release_projection_check.refreshed<now()-interval '24 hours' RETURNING id").fetch_optional(&mut *tx).await?.is_some();
            if refresh {
                sqlx::query("INSERT INTO release_projection(doc,source_id,item_key) SELECT source_id::text||'_'||item_key,source_id,item_key FROM release_observations ON CONFLICT(doc) DO NOTHING").execute(&mut *tx).await?;
            }
            tx.commit().await?;
            let rows=sqlx::query("SELECT q.doc,q.generation,o.evidence->>'name' AS title,n.name AS source FROM release_projection q LEFT JOIN native_indexers n ON n.id=q.source_id AND n.enabled LEFT JOIN release_observations o ON o.source_id=n.id AND o.item_key=q.item_key ORDER BY q.generation LIMIT 1000").fetch_all(&self.pool).await?;
            let mut docs = Vec::new();
            let mut removed = Vec::new();
            let mut versions = Vec::new();
            for r in rows {
                let id: String = r.get("doc");
                versions.push(r.get::<i64, _>("generation"));
                if let Some(title) = r.get::<Option<String>, _>("title") {
                    docs.push(serde_json::json!({"id":id,"title":title,"source":r.get::<String,_>("source")}));
                } else {
                    removed.push(id)
                }
            }
            if !versions.is_empty() {
                meili
                    .release_batch(docs, removed)
                    .await
                    .map_err(|e| AppError::Internal(e.to_string()))?;
                sqlx::query("DELETE FROM release_projection WHERE generation=ANY($1)")
                    .bind(versions)
                    .execute(&self.pool)
                    .await?;
            }
            Ok(())
        }

        pub async fn browse_releases(&self, q: &str) -> AppResult<serde_json::Value> {
            if q.chars().count() > 240 {
                return Err(AppError::bad_request("Search up to 240 characters."));
            }
            if !q.is_empty()
                && let Some(meili) = &self.meili
                && !sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM release_projection)")
                    .fetch_one(&self.pool)
                    .await?
                && let Ok(ids) = meili.release_ids(q).await
            {
                let rows:Vec<serde_json::Value>=sqlx::query_scalar("SELECT jsonb_build_object('source',n.name,'name',o.evidence->>'name','seen',o.last_seen) FROM unnest($1::text[]) WITH ORDINALITY h(doc,pos) JOIN release_observations o ON o.source_id::text=split_part(h.doc,'_',1) AND o.item_key=split_part(h.doc,'_',2) JOIN native_indexers n ON n.id=o.source_id AND n.enabled ORDER BY h.pos").bind(ids).fetch_all(&self.pool).await?;
                if !rows.is_empty() {
                    return Ok(serde_json::json!({"provider":"meilisearch","releases":rows}));
                }
            }
            let rows:Vec<serde_json::Value>=sqlx::query_scalar("SELECT jsonb_build_object('source',n.name,'name',o.evidence->>'name','seen',o.last_seen) FROM release_observations o JOIN native_indexers n ON n.id=o.source_id AND n.enabled WHERE $1='' OR strpos(lower(o.evidence->>'name'),lower($1))>0 ORDER BY o.last_seen DESC,o.item_key LIMIT 100").bind(q).fetch_all(&self.pool).await?;
            Ok(serde_json::json!({"provider":"postgresql","releases":rows}))
        }

        pub fn first_server(&self) -> Option<&str> {
            self.first_server.as_deref()
        }

        /// The provider the configuration asks for.
        pub fn configured(&self) -> &'static str {
            if self.meili.is_some() || self.prefix_warning.is_some() {
                MEILISEARCH
            } else {
                BUILTIN
            }
        }

        fn failing(&self) -> Option<String> {
            self.meili_error.lock().ok().and_then(|e| e.clone())
        }

        fn remember(&self, error: Option<String>) {
            if let Ok(mut slot) = self.meili_error.lock() {
                *slot = error;
            }
        }

        /// The provider answering now: Meilisearch when it is configured and its last call
        /// went through, else built in.
        pub fn provider(&self) -> &'static str {
            if self.meili.is_some() && self.failing().is_none() {
                MEILISEARCH
            } else {
                BUILTIN
            }
        }

        /// Search Meilisearch when it is configured, else (or when it fails) built in.
        pub async fn find(&self, query: &str, kinds: &[String], limit: usize) -> AppResult<Found> {
            if let Some(m) = &self.meili {
                match m.search(query, kinds, limit).await {
                    Ok(hits) => {
                        self.remember(None);
                        return Ok(Found {
                            hits,
                            provider: MEILISEARCH,
                        });
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "Meilisearch did not answer; built-in search answers");
                        self.remember(Some(e.to_string()));
                    }
                }
            }
            let hits = self
                .builtin
                .search(query, kinds, limit)
                .await
                .map_err(|e| AppError::Internal(e.to_string()))?;
            Ok(Found {
                hits,
                provider: BUILTIN,
            })
        }

        /// Write these documents to every provider, and record how each went.
        pub async fn index(&self, docs: &[SearchDoc]) -> IndexReport {
            let builtin = self.builtin.replace(docs).await.map_err(|e| e.to_string());
            let recorded = match &builtin {
                Ok(n) => {
                    store::write_state(
                        &self.pool,
                        BUILTIN,
                        Some(i64::try_from(*n).unwrap_or(i64::MAX)),
                        true,
                        "ok",
                        None,
                    )
                    .await
                }
                Err(e) => {
                    store::write_state(&self.pool, BUILTIN, None, false, "down", Some(e)).await
                }
            };
            if let Err(e) = recorded {
                tracing::warn!(error = %e, "the search state could not be recorded");
            }
            let meilisearch = match &self.meili {
                None => None,
                Some(m) => {
                    let result = m.replace(docs).await.map_err(|e| e.to_string());
                    let recorded = match &result {
                        Ok(n) => {
                            self.remember(None);
                            store::write_state(
                                &self.pool,
                                MEILISEARCH,
                                Some(i64::try_from(*n).unwrap_or(i64::MAX)),
                                true,
                                "ok",
                                None,
                            )
                            .await
                        }
                        Err(e) => {
                            self.remember(Some(e.clone()));
                            store::write_state(
                                &self.pool,
                                MEILISEARCH,
                                None,
                                false,
                                "down",
                                Some(e),
                            )
                            .await
                        }
                    };
                    if let Err(e) = recorded {
                        tracing::warn!(error = %e, "the search state could not be recorded");
                    }
                    Some(result)
                }
            };
            IndexReport {
                documents: docs.len(),
                builtin,
                meilisearch,
            }
        }

        /// Which search is in force and how its index stands.
        pub async fn status(&self) -> AppResult<SearchStatus> {
            let typo_tolerant = self.builtin.trigram().await;
            let provider = self.provider();
            let row = store::read_state(&self.pool, provider).await?;
            let documents = match provider {
                BUILTIN => store::count(&self.pool).await?,
                _ => row.as_ref().map(|r| r.documents).unwrap_or(0),
            };
            let (state, detail) = match (&self.meili, self.failing(), &row) {
                (Some(_), Some(why), _) => (
                    "warn".to_string(),
                    Some(format!(
                        "Meilisearch offline ({why}); built-in search in use"
                    )),
                ),
                (None, _, Some(r)) if r.state == "down" => (r.state.clone(), r.detail.clone()),
                (None, _, _) if self.prefix_warning.is_some() => {
                    ("warn".to_string(), self.prefix_warning.map(str::to_string))
                }
                (_, _, None) => ("warn".to_string(), Some("Index not written".to_string())),
                (_, _, Some(r)) => (r.state.clone(), r.detail.clone()),
            };
            Ok(SearchStatus {
                provider: provider.to_string(),
                configured: self.configured().to_string(),
                documents,
                last_indexed: row.and_then(|r| r.last_indexed),
                state,
                detail,
                typo_tolerant,
            })
        }
    }
}
