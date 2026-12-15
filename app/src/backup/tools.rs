//! `pg_dump` and `pg_restore`: where they are, their versions, and their runs. A run reaches the
//! database through its environment, as sqlx reads DATABASE_URL: PGHOST (the socket's folder or
//! the host), PGPORT, PGUSER, PGDATABASE, PGSSLMODE and the certificate files. The password is
//! in PGPASSWORD alone: no argument holds it. A run's environment is those variables and PATH,
//! HOME, LANG and TZ: none of this process's other variables (DATABASE_URL, the connection key,
//! the integrations' keys, a PG variable of its own).

use sqlx::ConnectOptions;
use sqlx::postgres::PgConnectOptions;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::str::FromStr;
use tokio::process::{Child, Command};

/// A database as the commands and the tools reach it. No `Debug`: it holds the password.
#[derive(Clone)]
pub struct Target {
    pub options: PgConnectOptions,
    env: Vec<(&'static str, String)>,
    /// The database's name.
    pub database: String,
    /// `<database> on <host>:<port> as <login>`, for the owner's lines. No password.
    pub shown: String,
}

impl Target {
    /// Whether the address holds a password.
    pub fn has_password(&self) -> bool {
        self.env.iter().any(|(name, _)| *name == "PGPASSWORD")
    }

    /// The database of a connection address, as sqlx reads it.
    pub fn parse(url: &str) -> Result<Target, String> {
        let options = PgConnectOptions::from_str(url)
            .map_err(|e| format!("The database address is not one PostgreSQL reads: {e}"))?;
        let lossy = options.to_url_lossy();
        let host = match options.get_socket() {
            Some(dir) => dir.display().to_string(),
            None => options.get_host().to_string(),
        };
        let user = options.get_username().to_string();
        let database = options.get_database().unwrap_or(&user).to_string();
        let mut env: Vec<(&'static str, String)> = vec![
            ("PGHOST", host.clone()),
            ("PGPORT", options.get_port().to_string()),
            ("PGUSER", user.clone()),
            ("PGDATABASE", database.clone()),
            ("PGAPPNAME", "singularrd".to_string()),
            ("PGCONNECT_TIMEOUT", "10".to_string()),
        ];
        if let Some(o) = options.get_options() {
            env.push(("PGOPTIONS", o.to_string()));
        }
        for (name, value) in lossy.query_pairs() {
            let var = match name.as_ref() {
                "sslmode" => "PGSSLMODE",
                "sslrootcert" => "PGSSLROOTCERT",
                "sslcert" => "PGSSLCERT",
                "sslkey" => "PGSSLKEY",
                "hostaddr" => "PGHOSTADDR",
                _ => continue,
            };
            if value.starts_with("-----BEGIN") {
                return Err("pg_dump and pg_restore read certificates from files: give their paths in DATABASE_URL, not their contents".to_string());
            }
            env.push((var, value.into_owned()));
        }
        if let Some(encoded) = lossy.password() {
            let password = percent_decoded(encoded)
                .ok_or("The database address holds a password that is not UTF-8")?;
            env.push(("PGPASSWORD", password));
        }
        let shown = format!("{database} on {host}:{} as {user}", options.get_port());
        Ok(Target {
            options,
            env,
            database,
            shown,
        })
    }
}

/// A URL's percent-encoding taken off.
fn percent_decoded(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = text.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// A tool found, with its version.
#[derive(Debug, Clone)]
pub struct Tool {
    pub name: &'static str,
    pub path: PathBuf,
    /// As it prints it: `18.1`.
    pub version: String,
    pub major: u32,
}

/// `name` in `bin` (SINGULARR_PG_BIN), else the first on PATH.
pub fn locate(bin: Option<&Path>, name: &str) -> Result<PathBuf, String> {
    match bin {
        Some(dir) => {
            let path = dir.join(name);
            if path.is_file() {
                Ok(path)
            } else {
                Err(format!(
                    "{name} is not in SINGULARR_PG_BIN ({}): set it to the folder of PostgreSQL's client programs",
                    dir.display()
                ))
            }
        }
        None => std::env::var_os("PATH")
            .and_then(|paths| {
                std::env::split_paths(&paths)
                    .map(|dir| dir.join(name))
                    .find(|path| path.is_file())
            })
            .ok_or_else(|| {
                format!(
                    "{name} is not on PATH: install PostgreSQL's client programs, or set SINGULARR_PG_BIN to their folder"
                )
            }),
    }
}

/// The version a tool's `--version` prints (`pg_dump (PostgreSQL) 18.1 (Debian 18.1-1)`), and
/// its major number.
pub fn version_of(printed: &str) -> Option<(String, u32)> {
    let rest = printed.lines().next()?.split_once("(PostgreSQL) ")?.1;
    let version = rest.split_whitespace().next()?.to_string();
    let digits: String = version.chars().take_while(|c| c.is_ascii_digit()).collect();
    let major = digits.parse().ok()?;
    Some((version, major))
}

/// `name` found and asked its version.
pub async fn tool(bin: Option<&Path>, name: &'static str) -> Result<Tool, String> {
    let path = locate(bin, name)?;
    let out = bare(&path)
        .arg("--version")
        .stdout(Stdio::piped())
        .output()
        .await
        .map_err(|e| format!("{} did not run: {e}", path.display()))?;
    let printed = String::from_utf8_lossy(&out.stdout);
    let (version, major) = version_of(&printed).ok_or_else(|| {
        format!(
            "{} printed no PostgreSQL version: {}",
            path.display(),
            printed.trim()
        )
    })?;
    Ok(Tool {
        name,
        path,
        version,
        major,
    })
}

/// A tool as new as the server's major version at least (`server_version_num`), else a line
/// naming both versions.
pub fn new_enough(tool: &Tool, server_num: i32, server: &str) -> Result<(), String> {
    let server_major = u32::try_from(server_num / 10_000).unwrap_or(0);
    if tool.major >= server_major {
        return Ok(());
    }
    Err(format!(
        "{} {} ({}) is older than the database server, PostgreSQL {server}: it needs {} {server_major} or newer. Set SINGULARR_PG_BIN to the folder of PostgreSQL {server_major}'s client programs.",
        tool.name,
        tool.version,
        tool.path.display(),
        tool.name
    ))
}

/// The variables of this process a run keeps. The connection's own are set by [`against`].
const KEPT: &[&str] = &["PATH", "HOME", "LANG", "TZ"];

/// A command with none of this process's variables but [`KEPT`], stdin closed, stdout dropped
/// and stderr kept.
fn bare(path: &Path) -> Command {
    let mut c = Command::new(path);
    c.env_clear();
    for name in KEPT {
        if let Some(value) = std::env::var_os(name) {
            c.env(name, value);
        }
    }
    c.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    c
}

/// A run of `tool` against `target`: the connection in the environment, `--no-password` so that
/// it never asks.
fn against(tool: &Tool, target: &Target) -> Command {
    let mut c = bare(&tool.path);
    c.envs(
        target
            .env
            .iter()
            .map(|(name, value)| (*name, value.as_str())),
    )
    .arg("--no-password");
    c
}

/// `pg_dump` of the exported `snapshot` into the open file `out`, its standard output, in the
/// custom format, started: the data of the tables `left_out` stays out, their definitions are
/// in. No path goes to pg_dump: it writes the file the backup made (review 2, finding 1). A
/// regular file can be sought, so the custom format writes its table of contents as it does to
/// a path.
pub fn start_dump(
    tool: &Tool,
    target: &Target,
    snapshot: &str,
    left_out: &[String],
    out: std::fs::File,
) -> Result<Child, String> {
    let mut c = against(tool, target);
    c.arg("--format=custom")
        .arg(format!("--snapshot={snapshot}"))
        .stdout(Stdio::from(out));
    for table in left_out {
        c.arg(format!("--exclude-table-data=public.\"{table}\""));
    }
    c.spawn()
        .map_err(|e| format!("pg_dump did not start ({}): {e}", tool.path.display()))
}

/// A run that failed: how it ended, and the last lines it printed (printable, cut short).
#[derive(Debug, Clone)]
pub struct Failed {
    /// `<name> failed (exit status: N)`: what a record holds.
    pub head: String,
    /// What it printed last. It may quote a row a COPY stopped on: printed, never recorded.
    pub said: String,
}

impl std::fmt::Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.head, self.said)
    }
}

/// The end of a run: `Err` with how it ended and the last lines it printed when it failed.
pub async fn finished(child: Child, name: &str) -> Result<(), Failed> {
    let out = child.wait_with_output().await.map_err(|e| Failed {
        head: format!("{name} could not be followed"),
        said: e.to_string(),
    })?;
    if out.status.success() {
        return Ok(());
    }
    let printed = String::from_utf8_lossy(&out.stderr);
    let lines: Vec<String> = printed
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(super::manifest::shown)
        .collect();
    let last = lines[lines.len().saturating_sub(4)..].join(" | ");
    Err(Failed {
        head: format!("{name} failed ({})", out.status),
        said: last,
    })
}

/// `pg_restore` of the open `dump` into the database of `target`, in one transaction that a
/// failure undoes whole: no owner and no grant of the dump (they name the roles of the cluster
/// the backup came from), and no comment (the dump's comment on an extension a superuser made
/// in the target is the extension owner's to write, and no migration writes one; review 2,
/// finding 7). The dump is its standard input, at the start the caller hashed it from: no path
/// is opened again. A regular file on stdin can be sought, so the custom format loads as it does
/// from a path.
pub async fn restore(tool: &Tool, target: &Target, dump: std::fs::File) -> Result<(), Failed> {
    let mut c = against(tool, target);
    c.args([
        "--no-owner",
        "--no-acl",
        "--no-comments",
        "--exit-on-error",
        "--single-transaction",
    ])
    .arg(format!("--dbname={}", conninfo_dbname(&target.database)))
    .stdin(Stdio::from(dump));
    let child = c.spawn().map_err(|e| Failed {
        head: format!("pg_restore did not start ({})", tool.path.display()),
        said: e.to_string(),
    })?;
    finished(child, "pg_restore").await
}

/// A database's name as a connection string, so that no name reads as another parameter.
fn conninfo_dbname(name: &str) -> String {
    format!(
        "dbname='{}'",
        name.replace('\\', "\\\\").replace('\'', "\\'")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_version_is_read_from_what_the_tool_prints() {
        assert_eq!(
            version_of("pg_dump (PostgreSQL) 18.1 (Debian 18.1-1.pgdg13+2)\n"),
            Some(("18.1".to_string(), 18))
        );
        assert_eq!(
            version_of("pg_restore (PostgreSQL) 17.6"),
            Some(("17.6".to_string(), 17))
        );
        assert_eq!(version_of("pg_dump 18.1"), None);
    }

    #[test]
    fn a_tool_older_than_the_server_is_refused_with_both_versions() {
        let old = Tool {
            name: "pg_dump",
            path: PathBuf::from("/usr/bin/pg_dump"),
            version: "17.6".to_string(),
            major: 17,
        };
        let words = new_enough(&old, 180_001, "18.1").unwrap_err();
        assert!(words.contains("17.6") && words.contains("18.1"), "{words}");
        assert!(new_enough(&old, 170_002, "17.2").is_ok());
        let newer = Tool {
            version: "19.0".to_string(),
            major: 19,
            ..old
        };
        assert!(new_enough(&newer, 180_001, "18.1").is_ok());
    }

    #[test]
    fn the_password_goes_in_the_environment_and_nowhere_else() {
        let t = Target::parse(
            "postgres://owner:p%40ss%2Fword@db.example.org:6543/singularr?sslmode=require",
        )
        .unwrap();
        let get = |name: &str| {
            t.env
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(get("PGPASSWORD"), Some("p@ss/word"));
        assert_eq!(get("PGHOST"), Some("db.example.org"));
        assert_eq!(get("PGPORT"), Some("6543"));
        assert_eq!(get("PGUSER"), Some("owner"));
        assert_eq!(get("PGDATABASE"), Some("singularr"));
        assert_eq!(get("PGSSLMODE"), Some("require"));
        assert_eq!(t.database, "singularr");
        assert!(!t.shown.contains("p@ss"), "{}", t.shown);
        let socket = Target::parse("postgres://singularr@%2Frun%2Fpg:55432/mq").unwrap();
        assert_eq!(
            socket
                .env
                .iter()
                .find(|(n, _)| *n == "PGHOST")
                .map(|(_, v)| v.as_str()),
            Some("/run/pg")
        );
        assert!(socket.env.iter().all(|(n, _)| *n != "PGPASSWORD"));
        assert_eq!(conninfo_dbname("it's"), "dbname='it\\'s'");
    }
}
