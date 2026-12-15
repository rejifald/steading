//! An app started from Finder or at login gets launchd's `PATH`, `/usr/bin:/bin:/usr/sbin:/sbin`.
//! Neither Homebrew folder is on it, so whatever the app starts misses the tools installed
//! there: `gh`, the `git-lfs` filter that `git` runs to check out or save a file under LFS, a
//! credential helper, a hook's or a script's own commands. A login shell has them, which is
//! why the CLI works from a terminal and the menu-bar app does not.
//!
//! [`extend_for_children`] adds the missing folders to the process's own `PATH` once, at
//! startup, so every child and grandchild inherits them. [`find`] looks a tool up the same way
//! without touching the environment.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// Where Homebrew puts its commands, on Apple silicon and on Intel, in that order. They go after
/// what `PATH` already has, so a folder the user put first still wins.
pub const TOOL_FOLDERS: &[&str] = &["/opt/homebrew/bin", "/opt/homebrew/sbin", "/usr/local/bin"];

/// `path` with each of `folders` it lacks added at the end, in order. An unset or empty `path`
/// becomes the folders alone.
#[must_use]
pub fn extended(path: Option<&OsStr>, folders: &[&str]) -> OsString {
    let mut entries: Vec<PathBuf> = path
        .filter(|path| !path.is_empty())
        .map(|path| std::env::split_paths(path).collect())
        .unwrap_or_default();
    for folder in folders {
        if !entries.iter().any(|entry| entry == Path::new(folder)) {
            entries.push(PathBuf::from(folder));
        }
    }
    // Only a folder name holding the separator fails to join; keep `path` as it was then.
    std::env::join_paths(entries)
        .unwrap_or_else(|_| path.map(OsStr::to_os_string).unwrap_or_default())
}

/// The first `name` that is a file in a folder of `path` extended with [`TOOL_FOLDERS`].
#[must_use]
pub fn find(name: &str, path: Option<&OsStr>) -> Option<PathBuf> {
    std::env::split_paths(&extended(path, TOOL_FOLDERS))
        .map(|folder| folder.join(name))
        .find(|candidate| candidate.is_file())
}

/// Adds [`TOOL_FOLDERS`] to this process's `PATH` where it lacks them.
///
/// Call it first thing in `main`, before any thread starts: it writes the environment, which
/// is safe only while no other thread reads it.
pub fn extend_for_children() {
    let path = extended(std::env::var_os("PATH").as_deref(), TOOL_FOLDERS);
    // SAFETY: `main` calls this before it starts a thread (see above), so nothing else reads
    // or writes the environment at the same time.
    unsafe { std::env::set_var("PATH", path) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launchd_path_gains_the_homebrew_folders_at_the_end() {
        let path = extended(
            Some(OsStr::new("/usr/bin:/bin:/usr/sbin:/sbin")),
            TOOL_FOLDERS,
        );
        assert_eq!(
            path,
            "/usr/bin:/bin:/usr/sbin:/sbin:/opt/homebrew/bin:/opt/homebrew/sbin:/usr/local/bin"
        );
    }

    #[test]
    fn a_folder_already_on_path_keeps_its_place_and_is_not_repeated() {
        let path = extended(Some(OsStr::new("/opt/homebrew/bin:/usr/bin")), TOOL_FOLDERS);
        assert_eq!(
            path,
            "/opt/homebrew/bin:/usr/bin:/opt/homebrew/sbin:/usr/local/bin"
        );
    }

    #[test]
    fn an_unset_or_empty_path_becomes_the_folders_alone() {
        let expected = "/opt/homebrew/bin:/opt/homebrew/sbin:/usr/local/bin";
        assert_eq!(extended(None, TOOL_FOLDERS), expected);
        assert_eq!(extended(Some(OsStr::new("")), TOOL_FOLDERS), expected);
    }

    #[test]
    fn find_prefers_path_then_falls_back_to_the_tool_folders() {
        let dir = tempfile::tempdir().unwrap();
        let tool = dir.path().join("some-tool");
        std::fs::write(&tool, "").unwrap();

        assert_eq!(find("some-tool", Some(dir.path().as_os_str())), Some(tool));
        assert_eq!(
            find("no-such-tool-anywhere", Some(dir.path().as_os_str())),
            None
        );
    }
}
