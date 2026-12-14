//! What Tdarr holds against what the controller wrote (`.agent/topics/processing-controller.md`,
//! section 7): the places a document differs, for Show difference, for Apply's read back and for
//! the setup pass that finds a flow changed in Tdarr.
//!
//! A document is compared over what was written: every member of every object written, every
//! item of every list. A member Tdarr holds that was not written is a difference that changes
//! nothing written (it does not count): Tdarr's screen adds the fields it knows when a library
//! is saved there, and an update cannot take a member away. A list is compared item by item, so
//! a node more or fewer in a flow counts. Numbers compare by value (`1` is `1.0`). A library is
//! compared without the fields Tdarr writes into it itself ([`TDARR_OWN`]).

use serde::Serialize;
use serde_json::Value;

/// What Tdarr writes into a library itself, as it runs and as its screen is used: its counters,
/// the words of its last scan, when it was made, the panel its screen shows. A library is
/// compared without them.
pub const TDARR_OWN: [&str; 6] = [
    "totalTranscodeCount",
    "totalHealthCheckCount",
    "sizeDiff",
    "scanFound",
    "createdAt",
    "navItemSelected",
];

/// One place a document Tdarr holds differs from the one written.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Difference {
    /// Where, as a JSON pointer into the document: `/flowPlugins/3/inputsDB/cliArguments`.
    /// Empty for the document as a whole.
    pub at: String,
    /// What was written there. `None`: nothing was, Tdarr holds more.
    pub written: Option<Value>,
    /// What Tdarr holds there. `None`: nothing, Tdarr holds less.
    pub live: Option<Value>,
    /// It changes what was written: every difference but a member only Tdarr holds.
    pub counts: bool,
}

/// A member's name as a JSON pointer writes it.
fn escaped(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

fn walk(at: &str, written: &Value, live: &Value, leave_out: &[&str], out: &mut Vec<Difference>) {
    match (written, live) {
        (Value::Object(w), Value::Object(l)) => {
            for (key, wv) in w.iter().filter(|(k, _)| !leave_out.contains(&k.as_str())) {
                let here = format!("{at}/{}", escaped(key));
                match l.get(key) {
                    Some(lv) => walk(&here, wv, lv, &[], out),
                    None => out.push(Difference {
                        at: here,
                        written: Some(wv.clone()),
                        live: None,
                        counts: true,
                    }),
                }
            }
            for (key, lv) in l
                .iter()
                .filter(|(k, _)| !leave_out.contains(&k.as_str()) && !w.contains_key(*k))
            {
                out.push(Difference {
                    at: format!("{at}/{}", escaped(key)),
                    written: None,
                    live: Some(lv.clone()),
                    counts: false,
                });
            }
        }
        (Value::Array(w), Value::Array(l)) => {
            for (i, (wv, lv)) in w.iter().zip(l).enumerate() {
                walk(&format!("{at}/{i}"), wv, lv, &[], out);
            }
            for (i, wv) in w.iter().enumerate().skip(l.len()) {
                out.push(Difference {
                    at: format!("{at}/{i}"),
                    written: Some(wv.clone()),
                    live: None,
                    counts: true,
                });
            }
            for (i, lv) in l.iter().enumerate().skip(w.len()) {
                out.push(Difference {
                    at: format!("{at}/{i}"),
                    written: None,
                    live: Some(lv.clone()),
                    counts: true,
                });
            }
        }
        (Value::Number(a), Value::Number(b)) if a.as_f64() == b.as_f64() => {}
        _ if written == live => {}
        _ => out.push(Difference {
            at: at.to_string(),
            written: Some(written.clone()),
            live: Some(live.clone()),
            counts: true,
        }),
    }
}

/// Every place `live` differs from `written`, the members of `leave_out` aside at the top of the
/// document, in the order of the written document's members.
pub fn differences(written: &Value, live: &Value, leave_out: &[&str]) -> Vec<Difference> {
    let mut out = Vec::new();
    walk("", written, live, leave_out, &mut out);
    out
}

/// The places a flow Tdarr holds differs from the one written.
pub fn flow_differences(written: &Value, live: &Value) -> Vec<Difference> {
    differences(written, live, &[])
}

/// The places a library Tdarr holds differs from the one written, Tdarr's own fields aside.
pub fn library_differences(written: &Value, live: &Value) -> Vec<Difference> {
    differences(written, live, &TDARR_OWN)
}

/// No difference counts: Tdarr holds what was written.
pub fn same(differences: &[Difference]) -> bool {
    differences.iter().all(|d| !d.counts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_document_is_compared_over_what_was_written() {
        let written = json!({
            "_id": "singularr-a", "name": "A (Singularr)", "priority": 1,
            "flowPlugins": [{"id": "input", "inputsDB": {"x": "true"}}, {"id": "step-0-video"}],
        });
        // The same, with numbers written otherwise and a member of Tdarr's own: no difference
        // counts.
        let mut live = written.clone();
        live["priority"] = json!(1.0);
        live["flowPlugins"][0]["inputsDB"]["added"] = json!("");
        let found = flow_differences(&written, &live);
        assert_eq!(
            found,
            vec![Difference {
                at: "/flowPlugins/0/inputsDB/added".into(),
                written: None,
                live: Some(json!("")),
                counts: false,
            }]
        );
        assert!(same(&found));
        // A value changed, a node more, a member gone: each counts, at its place.
        let mut changed = written.clone();
        changed["flowPlugins"][0]["inputsDB"]["x"] = json!(true);
        changed["flowPlugins"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id": "extra"}));
        changed.as_object_mut().unwrap().remove("name");
        let found = flow_differences(&written, &changed);
        let at: Vec<(&str, bool)> = found.iter().map(|d| (d.at.as_str(), d.counts)).collect();
        assert_eq!(
            at,
            vec![
                ("/flowPlugins/0/inputsDB/x", true),
                ("/flowPlugins/2", true),
                ("/name", true)
            ]
        );
        assert_eq!(found[0].written, Some(json!("true")));
        assert_eq!(found[0].live, Some(json!(true)));
        assert_eq!(found[2].live, None);
        assert!(!same(&found));
        // A node fewer counts too.
        let mut fewer = written.clone();
        fewer["flowPlugins"].as_array_mut().unwrap().pop();
        let found = flow_differences(&written, &fewer);
        assert_eq!(found.len(), 1);
        assert_eq!(
            (found[0].at.as_str(), found[0].live.is_none()),
            ("/flowPlugins/1", true)
        );
        // Another kind of value is another value; a pointer escapes its names.
        let found = differences(
            &json!({"a/b": {"c~d": 1}}),
            &json!({"a/b": {"c~d": "1"}}),
            &[],
        );
        assert_eq!(found[0].at, "/a~1b/c~0d");
    }

    #[test]
    fn a_library_is_compared_without_tdarr_s_own_fields() {
        let written = json!({"_id": "singularr-a-plex", "folder": "/q/a", "navItemSelected": "navSourceFolder",
                             "schedule": [{"_id": "Sun:00-01", "checked": true}]});
        let mut live = written.clone();
        live["totalTranscodeCount"] = json!(106.0);
        live["sizeDiff"] = json!(3.5);
        live["scanFound"] = json!("Files found:3");
        live["createdAt"] = json!(1_675_837_380_368_i64);
        live["navItemSelected"] = json!("navFlows");
        assert!(library_differences(&written, &live).is_empty());
        // A flow is compared whole: there the same names are fields like any other.
        assert!(!flow_differences(&written, &live).is_empty());
        live["schedule"][0]["checked"] = json!(false);
        let found = library_differences(&written, &live);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].at, "/schedule/0/checked");
        assert!(!same(&found));
    }
}
