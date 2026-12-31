//! The `singularrd` binary: the server, and the `doctor` and `health` subcommands.
//!
//!   singularrd           start the server
//!   singularrd doctor    check the database, the migrations, the policy file and every engine
//!   singularrd health    ask the server at SINGULARR_LISTEN whether it is ready: exit 0 or 1
//!   singularrd version   print the version
//!   singularrd setup-code       a new setup code for the owner account
//!   singularrd reset-password   a reset code for the owner's password
//!
//!   singularrd backup                    back up the database into SINGULARR_BACKUP_DIR
//!   singularrd restore <folder>          restore a backup into the empty database of DATABASE_URL
//!   SINGULARR_RESTORE_CHECK_DATABASE_URL=<scratch> singularrd restore-check <folder>
//!                                        restore a backup into a scratch database and check it
//!                                        (or --database-url <scratch>, which puts its password
//!                                        in the process list)
#![forbid(unsafe_code)]
#![recursion_limit = "512"]

#[cfg(feature = "ssr")]
mod boot;
#[cfg(feature = "ssr")]
mod doctor;

/// The allocator: mimalloc. It gives freed memory back to the system after a short delay, so
/// what a full pass or a large answer took does not stay resident (#228). glibc's allocator
/// kept up to one arena per thread, each holding what it once held.
#[cfg(feature = "ssr")]
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[cfg(feature = "ssr")]
#[tokio::main]
async fn main() -> std::process::ExitCode {
    use std::process::ExitCode;

    let command = std::env::args().nth(1);
    match command.as_deref() {
        None | Some("serve") => match boot::serve().await {
            Ok(()) => ExitCode::SUCCESS,
            Err(message) => {
                eprintln!("singularrd: {message}");
                ExitCode::FAILURE
            }
        },
        #[cfg(target_os = "linux")]
        Some("placement-worker" | "placement-health") => {
            use singularr_platform::placement::{WriterRoots, socket};
            let path = std::path::PathBuf::from(
                std::env::var_os("SINGULARR_PLACEMENT_SOCKET")
                    .unwrap_or_else(|| "/run/singularr-placement/worker.sock".into()),
            );
            let result = if command.as_deref() == Some("placement-health") {
                socket::ping(&path)
            } else {
                boot::init_logging();
                let config = std::env::var_os("SINGULARR_PLACEMENT_CONFIG")
                    .unwrap_or_else(|| "/etc/singularr-placement/roots.json".into());
                std::fs::read(config)
                    .and_then(|b| Ok(serde_json::from_slice::<WriterRoots>(&b)?))
                    .and_then(|roots| socket::serve(&path, roots))
            };
            match result {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("placement worker: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        Some("doctor") => doctor::run().await,
        // A new one-time code for the owner account, printed here and nowhere else.
        Some(command @ ("setup-code" | "reset-password")) => {
            match boot::owner_code(command == "reset-password").await {
                Ok(text) => {
                    println!("{text}");
                    ExitCode::SUCCESS
                }
                Err(message) => {
                    eprintln!("singularrd: {message}");
                    ExitCode::FAILURE
                }
            }
        }
        // Backups (singularr::backup): a backup of the database, its restore into an empty
        // database, and the check of a backup's restore into a scratch database.
        Some("backup" | "restore" | "restore-check") => {
            let args: Vec<String> = std::env::args().skip(1).collect();
            singularr::backup::run(&args).await
        }
        // The images' health check. The binary asks itself: the public image holds no curl.
        Some("health") => {
            let listen =
                std::env::var("SINGULARR_LISTEN").unwrap_or_else(|_| "0.0.0.0:3000".to_string());
            match singularr::core::http::check_health(&listen, std::time::Duration::from_secs(4))
                .await
            {
                Ok(()) => {
                    println!("ready");
                    ExitCode::SUCCESS
                }
                Err(reason) => {
                    eprintln!("singularrd: not ready: {reason}");
                    ExitCode::FAILURE
                }
            }
        }
        Some("version") | Some("--version") | Some("-V") => {
            println!(
                "singularrd {} (build {})",
                env!("CARGO_PKG_VERSION"),
                env!("SINGULARR_BUILD_ID")
            );
            ExitCode::SUCCESS
        }
        Some("help") | Some("--help") | Some("-h") => {
            println!("singularrd           start the server");
            println!("singularrd placement-worker    run the dedicated Linux library writer");
            println!("singularrd placement-health    check the local placement worker");
            println!(
                "singularrd doctor    check the database, the migrations, the policy file and every engine"
            );
            println!(
                "singularrd health    ask the server at SINGULARR_LISTEN whether it is ready: exit 0 or 1"
            );
            println!("singularrd version   print the version");
            println!("singularrd setup-code       print a new setup code for the owner account");
            println!(
                "singularrd reset-password   print a reset code: a new password, every session ended"
            );
            // Backups.
            println!(
                "singularrd backup    back up the database into SINGULARR_BACKUP_DIR (default /backups)"
            );
            println!(
                "singularrd restore <folder>    restore a backup into the empty database of DATABASE_URL"
            );
            println!(
                "SINGULARR_RESTORE_CHECK_DATABASE_URL=<scratch> singularrd restore-check <folder>    restore a backup into a scratch database and check it (or --database-url <scratch>, which puts its password in the process list)"
            );
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!("singularrd: `{other}` is not a command. Try `singularrd help`.");
            ExitCode::from(2)
        }
    }
}

#[cfg(not(feature = "ssr"))]
pub fn main() {
    // The browser side is the library, started by `hydrate()`.
}
