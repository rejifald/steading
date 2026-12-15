//! One binary (ADR 0001 rule 10): with a subcommand it is the CLI, without one
//! it is the menu-bar app.

mod commands;
mod logic;
mod osascript;
mod state;
mod tray;
mod window;
mod worker;

fn main() {
    // Before any thread: launchd's PATH lacks Homebrew, so git could not run the git-lfs
    // filter, a credential helper or a script's own commands.
    launch_path::extend_for_children();
    // Finder and launchd may pass `-psn_…`; anything else is a CLI call.
    let args: Vec<_> = std::env::args_os().collect();
    let cli = args
        .iter()
        .skip(1)
        .any(|a| !a.to_string_lossy().starts_with("-psn_"));
    if cli {
        std::process::exit(tether_core::cli::run(args));
    }
    tray::run();
}
