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
    assert!(sources[1].get(&[("q", "window-open".into())]).await.is_ok());
    assert!(
        sources[0]
            .get(&[("q", "hourly-cross-source".into())])
            .await
            .is_err()
    );
    assert_eq!(inbox::status(&t.pool).await.unwrap()[0]["hourlyUsed"], 1);
    t.drop_db().await;
}
