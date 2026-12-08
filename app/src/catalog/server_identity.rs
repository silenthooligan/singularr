//! Validate the external identities in a complete server snapshot before choosing catalog rows.
//! Several editions can share one provider id and contribute different secondary ids. If those
//! observations contradict each other, no member of that group can establish a holding. An item
//! the server lists with two ids for one provider stands alone: it joins no group, so it cannot
//! change how another item matches.
use super::store::TitleServerWrite;
use std::collections::{HashMap, HashSet};

pub(super) fn imdb_id(id: Option<&str>) -> Option<&str> {
    id.filter(|s| {
        s.strip_prefix("tt").is_some_and(|n| {
            (1..=16).contains(&n.len())
                && n.bytes().all(|b| b.is_ascii_digit())
                && n.bytes().any(|b| b != b'0')
        })
    })
}

/// The valid IMDb ids of a list.
pub(super) fn imdb_ids(ids: &[String]) -> Vec<&str> {
    ids.iter()
        .filter_map(|id| imdb_id(Some(id.as_str())))
        .collect()
}

/// Whether the server listed two or more valid ids for one of the row's providers. Such a row
/// stands alone and only links: to a title whose id for that provider, if it has one, is listed.
pub(super) fn lists_ids(row: &TitleServerWrite) -> bool {
    !row.listed.tmdb.is_empty()
        || !row.listed.tvdb.is_empty()
        || !imdb_ids(&row.listed.imdb).is_empty()
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Provider<'a> {
    Tmdb(i64),
    Tvdb(i64),
    Imdb(&'a str),
}

fn root(parents: &mut [usize], mut i: usize) -> usize {
    while parents[i] != i {
        parents[i] = parents[parents[i]];
        i = parents[i];
    }
    i
}

fn agree<T: Copy + Eq>(left: &mut Option<T>, right: Option<T>) -> bool {
    match (*left, right) {
        (Some(a), Some(b)) => a == b,
        (None, _) => {
            *left = right;
            true
        }
        _ => true,
    }
}

#[derive(Clone, Copy)]
pub(super) struct Identity<'a> {
    pub tmdb: Option<i64>,
    pub tvdb: Option<i64>,
    pub imdb: Option<&'a str>,
    pub description: &'a TitleServerWrite,
}

/// Resolve a component once, including secondary aliases supplied by a different edition.
/// Choose metadata by stable Plex key so a listing order change cannot rename a title.
pub(super) fn identities(rows: &[TitleServerWrite]) -> Vec<Option<Identity<'_>>> {
    let mut parents: Vec<_> = (0..rows.len()).collect();
    let mut providers = HashMap::new();
    for (i, row) in rows.iter().enumerate() {
        if lists_ids(row) {
            continue;
        }
        for id in [
            row.tmdb.filter(|n| *n > 0).map(Provider::Tmdb),
            row.tvdb.filter(|n| *n > 0).map(Provider::Tvdb),
            imdb_id(row.imdb.as_deref()).map(Provider::Imdb),
        ]
        .into_iter()
        .flatten()
        {
            if let Some(other) = providers.insert((row.kind.as_str(), id), i) {
                let a = root(&mut parents, i);
                let b = root(&mut parents, other);
                parents[a] = b;
            }
        }
    }
    let mut identities = HashMap::new();
    let mut bad = HashSet::new();
    let mut keys = HashMap::new();
    let mut conflicts = HashSet::new();
    for (i, row) in rows.iter().enumerate() {
        let group = root(&mut parents, i);
        let identity = identities.entry(group).or_insert(Identity {
            tmdb: None,
            tvdb: None,
            imdb: None,
            description: row,
        });
        if row.rating_key < identity.description.rating_key {
            identity.description = row;
        }
        let Identity {
            tmdb, tvdb, imdb, ..
        } = identity;
        if !agree(tmdb, row.tmdb.filter(|n| *n > 0))
            || !agree(tvdb, row.tvdb.filter(|n| *n > 0))
            || !agree(imdb, imdb_id(row.imdb.as_deref()))
        {
            bad.insert(group);
        }
        if let Some(other) = keys.insert(row.rating_key.as_str(), i) {
            conflicts.extend([other, i]);
        }
    }
    (0..rows.len())
        .map(|i| {
            let group = root(&mut parents, i);
            if bad.contains(&group) || conflicts.contains(&i) {
                return None;
            }
            identities.get(&group).copied()
        })
        .collect()
}
