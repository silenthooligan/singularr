//! Import rules share Radarr's single movie edit form. Derive the
//! change here from a fresh read and check the additional grant at send.
use super::*;
use crate::core::outbound::{AccessSwitch, CallKind, SendCheck};
use singularr_sdk::kinds::{ImportEdit, ImportMovie};
use std::collections::HashSet;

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

pub(super) fn id(n: i64) -> bool {
    (1..=i64::from(i32::MAX)).contains(&n)
}

fn name(s: &str) -> bool {
    !s.is_empty() && s.trim() == s && !s.chars().any(char::is_control)
}

pub(super) fn folder(path: &str) -> bool {
    path.strip_prefix('/').is_some_and(|s| {
        s.split('/')
            .all(|part| name(part) && !matches!(part, "." | "..") && !part.contains('\\'))
    })
}

fn change_tags(
    current: &mut Vec<i64>,
    add: &[(i64, String)],
    remove: &[(i64, String)],
) -> Option<()> {
    if current.len() > TAGS_MAX
        || !current.iter().copied().all(id)
        || current.iter().collect::<HashSet<_>>().len() != current.len()
        || add.len() > TAGS_MAX
        || remove.len() > TAGS_MAX
        || (add.is_empty() && remove.is_empty())
    {
        return None;
    }
    let mut names = HashSet::new();
    let mut ids = HashSet::new();
    for (number, label) in add.iter().chain(remove) {
        if !id(*number)
            || !crate::catalog::manager_rules::valid_tag(label)
            || !names.insert(label.to_ascii_lowercase())
            || !ids.insert(*number)
        {
            return None;
        }
    }
    if remove.iter().any(|(n, _)| !current.contains(n))
        || add.iter().any(|(n, _)| current.contains(n))
    {
        return None;
    }
    current.retain(|n| !ids.contains(n));
    current.extend(add.iter().map(|(n, _)| *n));
    Some(())
}

// A move can change the root alone. It cannot introduce a new name,
// pick a nested directory or move an entire root.
fn target(before: &ImportMovie, edit: &ImportEdit) -> Option<ImportMovie> {
    if !id(before.movie_id)
        || !id(before.tmdb_id)
        || !(before.file_id == 0 || id(before.file_id))
        || (before.file_id == 0) != before.relative_path.is_none()
        || !id(before.profile_id)
        || !folder(&before.root)
        || !folder(&before.path)
    {
        return None;
    }
    let leaf = before.path.strip_prefix(&before.root)?.strip_prefix('/')?;
    if leaf.contains('/') {
        return None;
    }
    let mut after = before.clone();
    match edit {
        ImportEdit::Monitor => after.monitored = true,
        ImportEdit::AddTags(add) => change_tags(&mut after.tags, add, &[])?,
        ImportEdit::ChangeTags { add, remove } => change_tags(&mut after.tags, add, remove)?,
        ImportEdit::Folder { root, profile } => {
            if !folder(root)
                || root.starts_with(&format!("{}/", before.root))
                || before.root.starts_with(&format!("{root}/"))
            {
                return None;
            }
            after.root.clone_from(root);
            after.path = format!("{root}/{leaf}");
            if let Some((profile, _)) = profile {
                after.profile_id = *profile;
            }
        }
    }
    if !id(after.profile_id)
        || after.tags.len() > TAGS_MAX
        || !after.tags.iter().copied().all(id)
        || after.tags.iter().collect::<HashSet<_>>().len() != after.tags.len()
        || after == *before
    {
        return None;
    }
    Some(after)
}

fn known(rows: &[Record], field: &str, (expected, label): &(i64, String)) -> bool {
    if !id(*expected) || !name(label) {
        return false;
    }
    let mut ids = HashSet::new();
    let mut names = HashSet::new();
    let mut found = false;
    for Record(row) in rows {
        let (Some(n), Some(s)) = (row["id"].as_i64(), row[field].as_str()) else {
            return false;
        };
        if !id(n) || !name(s) || !ids.insert(n) || !names.insert(s.to_lowercase()) {
            return false;
        }
        found |= n == *expected && s == label;
    }
    found
}

// Read the full record, keeping unrelated fields. Never accept a
// duplicate property, including a case variant of a writable field.
pub(super) struct Record(pub(super) Value);

impl<'de> Deserialize<'de> for Record {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Object;
        impl<'de> serde::de::Visitor<'de> for Object {
            type Value = Record;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a manager record")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Record, A::Error> {
                let mut keys = HashSet::new();
                let mut fields = serde_json::Map::new();
                while let Some(key) = map.next_key::<String>()? {
                    if !keys.insert(key.to_lowercase()) {
                        return Err(serde::de::Error::custom("duplicate property"));
                    }
                    let value = if key.eq_ignore_ascii_case("movieFile")
                        || key.eq_ignore_ascii_case("data")
                    {
                        if key != "movieFile" && key != "data" {
                            return Err(serde::de::Error::custom("unexpected file property"));
                        }
                        map.next_value::<Option<Record>>()?
                            .map_or(Value::Null, |file| file.0)
                    } else {
                        map.next_value::<Value>()?
                    };
                    fields.insert(key, value);
                }
                Ok(Record(Value::Object(fields)))
            }
        }
        d.deserialize_map(Object)
    }
}

impl Record {
    pub(super) fn matches(&self, expected: &ImportMovie) -> bool {
        let row = &self.0;
        let Some(tags) = row["tags"].as_array() else {
            return false;
        };
        if tags.len() != expected.tags.len()
            || !expected.tags.iter().all(|tag| tags.contains(&json!(tag)))
            || row["id"] != expected.movie_id
            || row["tmdbId"] != expected.tmdb_id
            || row["qualityProfileId"] != expected.profile_id
            || row["path"].as_str() != Some(&expected.path)
            || row["rootFolderPath"].as_str() != Some(&expected.root)
            || row["monitored"] != expected.monitored
            || row["movieFileId"] != expected.file_id
            || row["hasFile"] != (expected.file_id != 0)
        {
            return false;
        }
        let file = &row["movieFile"];
        if expected.file_id == 0 {
            return file.is_null();
        }
        if file["id"] != expected.file_id || file["movieId"] != expected.movie_id {
            return false;
        }
        let (Some(path), Some(relative)) = (file["path"].as_str(), file["relativePath"].as_str())
        else {
            return false;
        };
        expected.relative_path.as_deref() == Some(relative)
            && folder(path)
            && path == format!("{}/{relative}", expected.path)
    }
}

impl Radarr {
    // A more specific integration path can override the manager's
    // normal base address. Check before sending a key to any such path.
    pub(super) async fn read_import<T: DeserializeOwned>(
        &self,
        what: &'static str,
        path: &str,
        limit: usize,
    ) -> Result<T, EngineError> {
        use crate::core::outbound::Class;
        let url = format!("{}/api/v3{path}", self.client.base);
        let (_, host, class) =
            self.client
                .out
                .allowlist()
                .classify(Method::Get, &url, &Body::None)?;
        if host.label != self.client.engine.id || class != Class::Read {
            return Err(self.stale());
        }
        self.client.get_limited(what, path, limit).await
    }

    async fn available(&self, edit: &ImportEdit) -> Result<bool, EngineError> {
        match edit {
            ImportEdit::Monitor => Ok(true),
            ImportEdit::AddTags(tags) | ImportEdit::ChangeTags { add: tags, .. } => {
                let rows = self
                    .read_import::<Vec<Record>>("tags", "/tag", 1024 * 1024)
                    .await?;
                let removed = match edit {
                    ImportEdit::ChangeTags { remove, .. } => remove.as_slice(),
                    _ => &[],
                };
                Ok(tags.iter().chain(removed).all(|t| known(&rows, "label", t)))
            }
            ImportEdit::Folder { root, profile } => {
                if let Some(p) = profile {
                    let rows = self
                        .read_import::<Vec<Record>>(
                            "quality profiles",
                            "/qualityprofile",
                            1024 * 1024,
                        )
                        .await?;
                    if !known(&rows, "name", p) {
                        return Ok(false);
                    }
                }
                let roots: Vec<Record> = self
                    .read_import("root folders", "/rootfolder", 1024 * 1024)
                    .await?;
                let mut current = roots
                    .iter()
                    .filter(|Record(r)| r["path"].as_str() == Some(root.as_str()));
                Ok(current
                    .next()
                    .is_some_and(|Record(r)| r["accessible"] == true)
                    && current.next().is_none())
            }
        }
    }

    fn stale(&self) -> EngineError {
        EngineError::NotSent {
            engine: self.client.engine.id.clone(),
            message: "Check the movie, import settings and permissions.".into(),
        }
    }

    async fn checked_record(
        &self,
        expected: &ImportMovie,
        edit: &ImportEdit,
    ) -> Result<Option<Record>, EngineError> {
        if self.client.engine.id != expected.integration || !self.available(edit).await? {
            return Ok(None);
        }
        let row: Record = self
            .read_import(
                "import movie",
                &format!("/movie/{}", expected.movie_id),
                2 * 1024 * 1024,
            )
            .await?;
        Ok(row.matches(expected).then_some(row))
    }

    pub(super) async fn submit_edit(
        &self,
        before: &ImportMovie,
        edit: &ImportEdit,
        check: &dyn SendCheck,
    ) -> Result<ManagerActed, EngineError> {
        let after = target(before, edit).ok_or_else(|| self.stale())?;
        let access = self
            .client
            .out
            .allowlist()
            .switch(&self.client.engine.id)
            .ok_or_else(|| self.stale())?;
        let guard = Authority { access, check };
        if !guard.granted() {
            return Err(self.stale());
        }
        let Record(mut body) = self
            .checked_record(before, edit)
            .await
            .map_err(|_| self.stale())?
            .ok_or_else(|| self.stale())?;
        match edit {
            ImportEdit::Monitor => body["monitored"] = json!(true),
            ImportEdit::AddTags(tags) | ImportEdit::ChangeTags { add: tags, .. } => {
                let current = body["tags"].as_array_mut().ok_or_else(|| self.stale())?;
                current.retain(|value| value.as_i64().is_some_and(|n| after.tags.contains(&n)));
                current.extend(tags.iter().map(|t| json!(t.0)));
            }
            ImportEdit::Folder { .. } => {
                body["path"] = json!(after.path);
                body["rootFolderPath"] = json!(after.root);
                body["qualityProfileId"] = json!(after.profile_id);
            }
        }
        let url = format!(
            "{}/api/v3/movie/{}?moveFiles={}",
            self.client.base,
            before.movie_id,
            after.path != before.path
        );
        let request = OutRequest {
            method: Method::Put,
            url: url.clone(),
            headers: vec![("X-Api-Key".into(), self.client.api_key.clone())],
            body: Body::Json(body.to_string()),
            timeout: None,
            kind: CallKind::Other,
        };
        let (_, host, class) =
            self.client
                .out
                .allowlist()
                .classify(request.method, &url, &request.body)?;
        if host.label != before.integration || class != crate::core::outbound::Class::Act(EDIT) {
            return Err(self.stale());
        }
        let res = self.client.out.send_checked(request, &guard).await?;
        expect_ok(&url, &res)?;
        Ok(ManagerActed::Done { command: None })
    }

    pub(super) async fn verify_edit(
        &self,
        before: &ImportMovie,
        edit: &ImportEdit,
    ) -> Result<bool, EngineError> {
        let Some(after) = target(before, edit) else {
            return Ok(false);
        };
        self.checked_record(&after, edit)
            .await
            .map(|record| record.is_some())
            .map_err(|_| EngineError::Decode {
                engine: self.client.engine.id.clone(),
                what: "import edit",
                message: "The manager did not confirm the movie change.".into(),
            })
    }
}
