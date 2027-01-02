use super::TestDb;
use singularr::acquire::inbox::{self, Budgeted, CollectorSettings};
use singularr_sdk::{
    async_trait,
    error::OutboundError,
    http::{OutResponse, QueryEndpoint},
};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

struct Count(AtomicUsize);
#[async_trait]
impl QueryEndpoint for Count {
    async fn get(&self, _: &[(&str, String)]) -> Result<OutResponse, OutboundError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(OutResponse {
            status: 200,
            body: vec![],
            headers: vec![],
        })
    }
}
struct Protocol(AtomicUsize);
#[async_trait]
impl QueryEndpoint for Protocol {
    async fn get(&self, params: &[(&str, String)]) -> Result<OutResponse, OutboundError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        let body = if params
            .iter()
            .any(|(key, value)| *key == "t" && value == "caps")
        {
            r#"<caps><limits max="25"/><searching><movie-search available="yes" supportedParams="q"/></searching></caps>"#
        } else {
            assert!(params.iter().any(|(key, _)| *key == "q"));
            "<rss><channel/></rss>"
        };
        Ok(OutResponse {
            status: 200,
            body: body.as_bytes().to_vec(),
            headers: vec![],
        })
    }
}

struct Timeout;
#[async_trait]
impl QueryEndpoint for Timeout {
    async fn get(&self, _: &[(&str, String)]) -> Result<OutResponse, OutboundError> {
        Err(OutboundError::Transport {
            host: "feed.example".into(),
            message: "timeout".into(),
        })
    }
}
struct Limited;
#[async_trait]
impl QueryEndpoint for Limited {
    async fn get(&self, _: &[(&str, String)]) -> Result<OutResponse, OutboundError> {
        Ok(OutResponse {
            status: 429,
            body: vec![],
            headers: vec![("retry-after".into(), "1800".into())],
        })
    }
}

#[tokio::test]
async fn overlapping_sources_keep_the_manual_reserve_and_survive_restart() {
    let Some(t) = TestDb::new("inbox_budget").await else {
        return;
    };
    let upstream = Arc::new(Count(AtomicUsize::new(0)));
    let mut sources = vec![];
    for endpoint in ["https://one.example/api", "https://two.example/api"] {
        let id:String=sqlx::query_scalar("INSERT INTO native_indexers(name,protocol,endpoint) VALUES('Fixture','torznab',$1) RETURNING id::text").bind(endpoint).fetch_one(&t.pool).await.unwrap();
        assert!(
            inbox::configure(
                &t.pool,
                &id,
                CollectorSettings {
                    mode: "recent".into(),
                    account: "shared-account".into(),
                    daily_limit: 4,
                    hourly_limit: None,
                    manual_reserve: 2,
                    interval_minutes: 1,
                    revision: 0
                }
            )
            .await
            .unwrap()
        );
        sources.push(Budgeted {
            standalone: false,
            source: id,
            pool: t.pool.clone(),
            endpoint: upstream.clone(),
        });
    }
    let requests = (0..10).map(|i| {
        let s = &sources[i % 2];
        async move { s.get(&[("offset", "0".into())]).await }
    });
    let answers = futures::future::join_all(requests).await;
    assert_eq!(answers.into_iter().filter(Result::is_ok).count(), 2);
    let state = super::state_on(&t.pool, super::Journal::new(), &[], super::Recorded::new());
    let preview = inbox::source_routes(&t.pool, &state.config, true)
        .await
        .unwrap();
    assert_eq!(preview.len(), 2);
    assert!(preview.iter().all(|s| s.background_budget == Some(false)
        && s.configured_for_search
        && s.live_search.is_none()));
    let encoded = serde_json::to_string(&preview).unwrap();
    assert!(!encoded.contains("shared-account") && !encoded.contains("example/api"));
    assert_eq!(inbox::status(&t.pool).await.unwrap()[0]["used"], 2);
    assert_eq!(upstream.0.load(Ordering::SeqCst), 2);
    let s = Budgeted {
        standalone: false,
        source: sources[0].source.clone(),
        pool: t.pool.clone(),
        endpoint: upstream.clone(),
    };
    assert!(s.get(&[("q", "one".into())]).await.is_ok());
    assert!(s.get(&[("q", "two".into())]).await.is_ok());
    assert!(s.get(&[("q", "three".into())]).await.is_err());
    assert_eq!(upstream.0.load(Ordering::SeqCst), 4);
    let statuses = inbox::status(&t.pool).await.unwrap();
    assert_eq!(statuses[0]["used"], 4);
    assert!(
        inbox::source_routes(&t.pool, &state.config, true)
            .await
            .unwrap()
            .iter()
            .all(|s| s.live_search == Some(false) && s.cooldown_until.is_none())
    );
    // Move the rolling window forward without making any requests to a real indexer.
    sqlx::query("UPDATE release_query_usage SET requested_at=now()-interval '25 hours'")
        .execute(&t.pool)
        .await
        .unwrap();
    let limited = Budgeted {
        standalone: false,
        source: sources[0].source.clone(),
        pool: t.pool.clone(),
        endpoint: Arc::new(Limited),
    };
    assert!(limited.get(&[("offset", "0".into())]).await.is_err());
    let remaining: i64 = sqlx::query_scalar("SELECT ceil(extract(epoch from until_at-now()))::bigint FROM release_cooldowns WHERE account_key='shared-account'").fetch_one(&t.pool).await.unwrap();
    assert!((1790..=1800).contains(&remaining));
    assert!(
        inbox::source_routes(&t.pool, &state.config, true)
            .await
            .unwrap()
            .iter()
            .all(|s| s.live_search == Some(false) && s.cooldown_until.is_some())
    );
    assert!(sources[1].get(&[("q", "another".into())]).await.is_err());
    assert_eq!(upstream.0.load(Ordering::SeqCst), 4);
    assert_eq!(inbox::status(&t.pool).await.unwrap()[0]["used"], 1);
    sqlx::query("DELETE FROM release_cooldowns")
        .execute(&t.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE release_collectors SET hourly_limit=1")
        .execute(&t.pool)
        .await
        .unwrap();
    assert!(
        sources[0]
            .get(&[("q", "at-hour-limit".into())])
            .await
            .is_err()
    );
    sqlx::query("UPDATE release_query_usage SET requested_at=now()-interval '61 minutes' WHERE requested_at>now()-interval '1 hour'").execute(&t.pool).await.unwrap();
    assert!(sources[0].get(&[("offset", "50".into())]).await.is_err());
    assert!(sources[1].get(&[("q", "window-open".into())]).await.is_ok());
    assert!(
        sources[0]
            .get(&[("q", "hourly-cross-source".into())])
            .await
            .is_err()
    );
    assert_eq!(inbox::status(&t.pool).await.unwrap()[0]["hourlyUsed"], 1);
    // Two feeds race a later page against the first page on a shared
    // account. Keep a capabilities read and a live lookup after restart.
    sqlx::query("UPDATE release_query_usage SET requested_at=now()-interval '25 hours'")
        .execute(&t.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE release_collectors SET daily_limit=20,hourly_limit=3")
        .execute(&t.pool)
        .await
        .unwrap();
    let first = [("offset", "0".into())];
    let next = [("offset", "50".into())];
    let (a, b) = tokio::join!(sources[0].get(&first), sources[1].get(&next));
    assert_ne!(a.is_ok(), b.is_ok());
    let statuses = inbox::status(&t.pool).await.unwrap();
    assert_eq!(statuses.len(), 2);
    assert!(
        statuses.iter().all(|r| r["hourlyUsed"] == 1
            && r["liveRemaining"] == 2
            && r["collectionRemaining"] == 0)
    );
    let preview = inbox::source_routes(&t.pool, &state.config, true)
        .await
        .unwrap();
    assert!(
        preview
            .iter()
            .all(|s| s.background_budget == Some(false) && s.configured_for_search)
    );
    let restarted = Budgeted {
        standalone: false,
        source: sources[1].source.clone(),
        pool: t.pool.clone(),
        endpoint: upstream.clone(),
    };
    assert!(restarted.get(&next).await.is_err());
    use singularr_sdk::indexers::{IndexerQuery, IndexerSource, SearchBy};
    // Cold caches on both feeds. The account must fund one full lookup
    // even when the second inventory is fetched before any title lookup.
    let counter = Arc::new(Protocol(AtomicUsize::new(0)));
    let new_feed = |i: usize| {
        singularr_connector_znab::Feed::new(
            format!("fixture-{i}"),
            "Feed".into(),
            true,
            Arc::new(Budgeted {
                standalone: false,
                source: sources[i].source.clone(),
                pool: t.pool.clone(),
                endpoint: counter.clone(),
            }),
        )
    };
    let (left, right) = (new_feed(0), new_feed(1));
    let (a, b) = tokio::join!(left.inventory(), right.inventory());
    assert_ne!(a.is_ok(), b.is_ok());
    let chosen = if a.is_ok() { left } else { right };
    let query = IndexerQuery {
        season: false,
        indexer: 1,
        text: "Film".into(),
        title: "Film".into(),
        year: None,
        episode: None,
        tmdb: 603,
        tvdb: None,
        imdb: None,
        movie: true,
        by: SearchBy::Words,
        offset: 0,
        limit: 25,
    };
    chosen.search(&query).await.unwrap();
    assert_eq!(counter.0.load(Ordering::SeqCst), 2);
    assert_eq!(inbox::status(&t.pool).await.unwrap()[0]["liveRemaining"], 0);
    sqlx::query("UPDATE release_query_usage SET requested_at=now()-interval '61 minutes' WHERE requested_at>now()-interval '1 hour'").execute(&t.pool).await.unwrap();
    let timeout = Budgeted {
        standalone: false,
        source: sources[0].source.clone(),
        pool: t.pool.clone(),
        endpoint: Arc::new(Timeout),
    };
    assert!(matches!(
        timeout.get(&first).await,
        Err(OutboundError::Transport { .. })
    ));
    assert!(restarted.get(&next).await.is_err());
    assert_eq!(inbox::status(&t.pool).await.unwrap()[0]["liveRemaining"], 2);
    sqlx::query("UPDATE release_collectors SET manual_reserve=0")
        .execute(&t.pool)
        .await
        .unwrap();
    assert!(restarted.get(&next).await.is_ok());
    assert!(restarted.get(&first).await.is_ok());
    assert!(restarted.get(&first).await.is_err());
    sqlx::query("UPDATE release_query_usage SET requested_at=now()-interval '25 hours'")
        .execute(&t.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE release_collectors SET hourly_limit=2,manual_reserve=1")
        .execute(&t.pool)
        .await
        .unwrap();
    assert!(restarted.get(&first).await.is_err());
    new_feed(0).search(&query).await.unwrap();
    assert_eq!(counter.0.load(Ordering::SeqCst), 4);
    sqlx::query("UPDATE release_query_usage SET requested_at=now()-interval '25 hours'")
        .execute(&t.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE release_collectors SET hourly_limit=1,manual_reserve=0")
        .execute(&t.pool)
        .await
        .unwrap();
    assert!(new_feed(0).inventory().await.is_err());
    let probe = Budgeted {
        standalone: true,
        source: sources[0].source.clone(),
        pool: t.pool.clone(),
        endpoint: counter.clone(),
    };
    let caps = [("t", "caps".into())];
    assert!(probe.get(&caps).await.is_ok());
    assert!(probe.get(&caps).await.is_err());
    assert_eq!(counter.0.load(Ordering::SeqCst), 5);
    t.drop_db().await;
}

/// An indexer manager has no pass of its own: what the reads of its indexers say is its state (#834).
#[tokio::test]
async fn an_indexer_manager_is_up_while_its_indexers_are_read() {
    let Some(t) = TestDb::new("manager_states").await else {
        return;
    };
    let of_manager = || async {
        let mut rows = singularr::engines::service::states(&t.pool).await.unwrap();
        rows.retain(|r| r.engine == "prowlarr");
        rows
    };
    for (n, mode) in [(1_i64, "recent"), (2, "recent"), (3, "off")] {
        sqlx::query(
            "WITH i AS (INSERT INTO native_indexers(name,protocol,endpoint,connector,connector_indexer)
                        VALUES($1,'torznab',$2,'prowlarr',$3) RETURNING id)
             INSERT INTO release_collectors(source_id,mode,account_key,daily_limit,manual_reserve,interval_minutes)
             SELECT id,$4,id::text,100,0,30 FROM i",
        )
        .bind(format!("Indexer {n}"))
        .bind(format!("prowlarr#{n}"))
        .bind(n)
        .bind(mode)
        .execute(&t.pool)
        .await
        .unwrap();
    }
    // Never read: nothing is known of the manager.
    assert!(of_manager().await.is_empty());
    // One read lately, one long ago, one that is off: up, by the one.
    sqlx::query(
        "UPDATE release_collectors c SET last_ok = now() - CASE n.connector_indexer
             WHEN 1 THEN interval '20 minutes' ELSE interval '5 hours' END
         FROM native_indexers n WHERE n.id = c.source_id",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let rows = of_manager().await;
    assert_eq!(rows.len(), 1);
    assert!(rows[0].ok);
    assert_eq!(rows[0].counts["indexersRead"], 1);
    assert_eq!(rows[0].last_error, None);
    // None lately: down, and since when is kept.
    sqlx::query("UPDATE release_collectors SET last_ok = now() - interval '5 hours'")
        .execute(&t.pool)
        .await
        .unwrap();
    let rows = of_manager().await;
    assert!(!rows[0].ok);
    assert_eq!(rows[0].counts["indexersRead"], 0);
    assert!(rows[0].last_ok_at.is_some() && rows[0].last_error.is_some());
    // A row its own pass left comes first.
    sqlx::query("INSERT INTO engine_state(engine,kind,ok) VALUES('prowlarr','prowlarr',true)")
        .execute(&t.pool)
        .await
        .unwrap();
    let rows = of_manager().await;
    assert_eq!((rows.len(), rows[0].kind.as_str()), (1, "prowlarr"));
}
