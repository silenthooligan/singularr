//! The step runner's rules: what each step of a flow does to a file, for the steps Tdarr's own
//! plugins cannot make.
//!
//! The rules read and write nothing. A plugin on the Tdarr node ([`plugin`]) holds the run's
//! folder and calls [`advance`] with the run file, the evidence of the steps before, and what it
//! has seen so far ([`Ask`]). The answer is the next thing to do ([`Act`]: start a program, ask a
//! size, give a finished file its name) or the step's end ([`Done`]: its evidence, and
//! `result.json` when the run ends with it). The plugin does it, adds what came of it to `seen`,
//! and asks again. Each call starts from the beginning and walks through what was seen, so the
//! rules keep no state, and the same answers always lead to the same next act.
//!
//! The evidence and `result.json` are the toolkit's (contract 2 of
//! `.agent/topics/processing-controller.md`), so the hand-back, a run's page and a repeated pass
//! read both alike.
//!
//! A step that confirms a language by its speech reads what was heard from `run.json`. Nobody listens
//! on the node: Singularr asks [`unheard`] which track to listen to next, before it hands the run over,
//! so the tracks it listens to are the ones the choice looks at.
//!
//! What a file may do to a command: nothing. A setting is typed ([`singularr_core::flow`]); a path
//! is one argument of a list, never part of a line a shell or a parser splits; mkvmerge gets its
//! arguments through a JSON file, where no argument is taken for the name of another file.

mod audio;
mod join;
mod media;
mod plugin;
mod step;
mod subtitles;
mod verify;
mod video;
#[cfg(target_arch = "wasm32")]
mod wasm;

pub use audio::unheard;
pub use plugin::{NAME, PLUGIN, plugin};
pub use step::{Act, Ask, Done, Got, Keep, Node, Reply, Seen, Tool, advance};

/// The runner's version: the plugin's folder on the Tdarr server, and what a node of a flow names.
/// It moves when a rule or the plugin changes (`tests/version.rs` holds the two together), not with
/// every release of Singularr: an installation installs the plugin again only when it changed.
pub const VERSION: &str = "1.0.0";

/// The oldest installed version this build's flows run on: the first that reads every setting this
/// build writes into `run.json`. It moves only when an older runner would make a step another way
/// than the flow says.
pub const OLDEST: &str = "1.0.0";

/// Whether flows of this build run on an installed step runner of this version: as new as
/// [`OLDEST`], and of the same first number (another first number reads another `run.json`).
pub fn fits(version: &str) -> bool {
    let read = |v: &str| -> Option<[u64; 3]> {
        let mut parts = v.trim().split('.').map(|p| p.parse::<u64>().ok());
        let out = [parts.next()??, parts.next()??, parts.next()??];
        parts.next().is_none().then_some(out)
    };
    match (read(version), read(OLDEST)) {
        (Some(v), Some(oldest)) => v[0] == oldest[0] && v >= oldest,
        _ => false,
    }
}

/// What a step's evidence and `result.json` name as the tool that made them.
pub fn made_by() -> String {
    format!("step runner {VERSION}")
}

#[cfg(test)]
mod tests;
