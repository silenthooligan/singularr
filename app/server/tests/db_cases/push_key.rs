//! The installation's signing key for Web Push (#783): made once and sealed, the same for every
//! caller, and never replaced when it does not open.
use super::{Journal, TestDb, state_with};
use singularr::engines::feeds::Sealer;
use singularr::notify::push_key::{Saved, context, saved, signing_key};

/// The sealer of a start whose installation key lives in `dir`.
fn sealer_in(t: &TestDb, dir: &std::path::Path) -> Sealer {
    let env = [("SINGULARR_DATA_DIR", dir.to_str().unwrap())];
    Sealer::of(&state_with(&t.pool, Journal::new(), &env).config)
}

fn folder() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir(&dir).unwrap();
    dir
}

async fn stored(t: &TestDb) -> Option<Saved> {
    let mut conn = t.pool.acquire().await.unwrap();
    saved(&mut conn).await.unwrap()
}

#[tokio::test]
async fn the_push_signing_key_is_made_once_sealed_and_never_replaced() {
    let Some(t) = TestDb::new("push_key").await else {
        return;
    };
    let dir = folder();
    let sealer = sealer_in(&t, &dir);

    // Nothing is made until it is asked for.
    assert!(stored(&t).await.is_none());

    // Callers that race agree on one key.
    let asking: Vec<_> = (0..8)
        .map(|_| {
            let (pool, sealer) = (t.pool.clone(), sealer.clone());
            tokio::spawn(async move { signing_key(&pool, &sealer).await.map(|key| key.public()) })
        })
        .collect();
    let mut publics = Vec::new();
    for task in asking {
        publics.push(task.await.unwrap().unwrap());
    }
    publics.dedup();
    assert_eq!(publics.len(), 1, "one key for every caller");
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM push_signing_key")
        .fetch_one(&t.pool)
        .await
        .unwrap();
    assert_eq!(rows, 1);

    // What is stored is the public half as a browser takes it, and the private half sealed for
    // this installation and this public half.
    let (installation, public_key, sealed) = stored(&t).await.unwrap();
    assert_eq!(public_key, publics[0]);
    assert_eq!(public_key.len(), 87);
    let document = sealer
        .open(&context(&installation, &public_key), &sealed)
        .unwrap();
    assert!(
        !sealed.windows(16).any(|part| part == &document[..16]),
        "the private half is not stored in the clear"
    );
    assert!(
        sealer
            .open(&context("another-installation", &public_key), &sealed)
            .is_none()
    );
    assert!(
        sealer
            .open(&context(&installation, "another-key"), &sealed)
            .is_none()
    );

    // A later start reads the same key.
    let again = signing_key(&t.pool, &sealer_in(&t, &dir)).await.unwrap();
    assert_eq!(again.public(), public_key);

    // A key that does not open is an error. Another is never made in its place: every device was
    // subscribed with this one.
    let elsewhere = folder();
    assert!(
        signing_key(&t.pool, &sealer_in(&t, &elsewhere))
            .await
            .is_err()
    );
    let (_, kept, kept_sealed) = stored(&t).await.unwrap();
    assert_eq!((kept, kept_sealed), (public_key, sealed));
}
