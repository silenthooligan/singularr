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
    t.drop_db().await;
}
