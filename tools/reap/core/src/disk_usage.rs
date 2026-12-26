//! How much disk a worktree's folder takes: the space removing it would give back.
//!
//! A file hard-linked from outside the folder (a package manager's shared store) stays on disk
//! after the removal, so it counts only when every one of its links lies inside the folder.
//! Space shared through APFS clones cannot be seen this way and counts in full.
//!
//! Measuring reads the metadata of every file, which for a worktree with its dependencies
//! installed is hundreds of thousands of them. So a size is kept in [`Sizes`] and measured again
//! only once it is old, and only a few folders are walked at once.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use chrono::{DateTime, Duration, Utc};

/// `st_blocks` counts 512-byte units on every Unix, whatever the file system's block size.
const BLOCK_SIZE: u64 = 512;

/// How many folders are walked at once. The walks compete for the same disk and the same kernel
/// locks, so more of them mostly take processor time from everything else that runs.
const PARALLEL_WALKS: usize = 4;

/// How old a size may be and still be shown.
pub const SHOWN_MAX_AGE: Duration = Duration::hours(6);

/// The bytes freed by deleting the folder at `root`: the blocks allocated to everything under
/// it, each file once, without following symlinks.
///
/// # Errors
///
/// Fails when any folder or file under `root` cannot be read, since a partial sum would claim
/// less than the folder holds.
pub fn bytes_freed_by_removing(root: &Path) -> io::Result<u64> {
    let mut total = 0;
    // (device, inode) of a file with several links, to the links not yet seen.
    let mut unseen_links: HashMap<(u64, u64), u64> = HashMap::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        // A build or test run deletes files under a live worktree: what vanished mid-walk no
        // longer takes space, but a missing `root` is still an error.
        let Some(metadata) = skip_vanished(fs::symlink_metadata(&folder), folder != root)? else {
            continue;
        };
        total += metadata.blocks() * BLOCK_SIZE;
        let Some(entries) = skip_vanished(fs::read_dir(&folder), folder != root)? else {
            continue;
        };
        for entry in entries {
            let Some(entry) = skip_vanished(entry, true)? else {
                continue;
            };
            let Some(metadata) = skip_vanished(entry.metadata(), true)? else {
                continue;
            };
            if metadata.is_dir() {
                folders.push(entry.path());
                continue;
            }
            if metadata.nlink() <= 1 {
                total += metadata.blocks() * BLOCK_SIZE;
                continue;
            }
            let unseen = unseen_links
                .entry((metadata.dev(), metadata.ino()))
                .or_insert(metadata.nlink());
            *unseen -= 1;
            if *unseen == 0 {
                total += metadata.blocks() * BLOCK_SIZE;
            }
        }
    }
    Ok(total)
}

/// `None` for a `NotFound` error when `may_vanish`; every other error is passed on.
fn skip_vanished<T>(result: io::Result<T>, may_vanish: bool) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(e) if may_vanish && e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// A folder's size as last measured.
#[derive(Debug, Clone, Copy)]
struct Measured {
    /// The folder's device and inode: another folder made at the same path is measured anew.
    folder: (u64, u64),
    at: DateTime<Utc>,
    /// `None` when it could not be measured, which is kept too: trying again costs a walk.
    bytes: Option<u64>,
}

impl Measured {
    fn is_within(&self, max_age: Duration, now: DateTime<Utc>) -> bool {
        let age = now - self.at;
        // A negative age means the clock was set back: the real age is unknown.
        age >= Duration::zero() && age <= max_age
    }
}

/// The sizes measured so far. The tray app keeps one for as long as it runs, so its passes share
/// them; a CLI run starts with an empty one.
#[derive(Debug, Default)]
pub struct Sizes(Mutex<HashMap<PathBuf, Measured>>);

impl Sizes {
    /// [`bytes_freed_by_removing`] for each of `folders`, in the same order; `None` where a
    /// folder could not be measured. Walks only the folders with no size measured within
    /// `max_age` before `now`; zero reuses only what was measured at `now` itself, by the same
    /// pass.
    ///
    /// # Panics
    ///
    /// Panics when another thread panicked while it held the sizes.
    #[must_use]
    pub fn measure(
        &self,
        folders: &[PathBuf],
        now: DateTime<Utc>,
        max_age: Duration,
    ) -> Vec<Option<u64>> {
        let ids: Vec<Option<(u64, u64)>> = folders
            .iter()
            .map(|folder| {
                let metadata = fs::symlink_metadata(folder).ok()?;
                Some((metadata.dev(), metadata.ino()))
            })
            .collect();
        let due: Vec<(&PathBuf, (u64, u64))> = {
            let known = self.0.lock().unwrap();
            folders
                .iter()
                .zip(&ids)
                .filter_map(|(folder, id)| Some((folder, (*id)?)))
                .filter(|(folder, id)| {
                    !known.get(*folder).is_some_and(|measured| {
                        measured.folder == *id && measured.is_within(max_age, now)
                    })
                })
                .collect()
        };
        // The lock is not held during the walk, which can take minutes.
        let walked = in_parallel(&due, PARALLEL_WALKS, |(folder, _)| {
            bytes_freed_by_removing(folder).ok()
        });
        let mut known = self.0.lock().unwrap();
        for ((folder, id), bytes) in due.into_iter().zip(walked) {
            let measured = Measured {
                folder: id,
                at: now,
                bytes: bytes.flatten(),
            };
            known.insert(folder.clone(), measured);
        }
        let sizes = folders
            .iter()
            .zip(&ids)
            .map(|(folder, id)| id.and_then(|_| known.get(folder)?.bytes))
            .collect();
        // Forgets the worktrees that are gone; the others are measured again by now anyway.
        known.retain(|_, measured| measured.is_within(SHOWN_MAX_AGE, now));
        sizes
    }
}

/// Runs `work` on every item, at most `limit` at once, and answers in the items' order; `None`
/// where `work` panicked.
fn in_parallel<Item: Sync, Answer: Send>(
    items: &[Item],
    limit: usize,
    work: impl Fn(&Item) -> Answer + Sync,
) -> Vec<Option<Answer>> {
    let next = AtomicUsize::new(0);
    let mut answers: Vec<Option<Answer>> = items.iter().map(|_| None).collect();
    thread::scope(|scope| {
        let workers: Vec<_> = (0..limit.min(items.len()))
            .map(|_| {
                scope.spawn(|| {
                    let mut done = Vec::new();
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some(item) = items.get(index) else {
                            return done;
                        };
                        done.push((index, work(item)));
                    }
                })
            })
            .collect();
        for worker in workers {
            for (index, answer) in worker.join().unwrap_or_default() {
                answers[index] = Some(answer);
            }
        }
    });
    answers
}

#[cfg(test)]
mod tests {
    use super::*;

    const KIB: usize = 1024;

    fn write(path: &Path, size: usize) {
        fs::write(path, vec![b'x'; size]).unwrap();
    }

    #[test]
    fn counts_files_in_nested_folders() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("a/b")).unwrap();
        write(&root.path().join("a/b/big"), 64 * KIB);

        let bytes = bytes_freed_by_removing(root.path()).unwrap();

        assert!(bytes >= 64 * 1024, "{bytes}");
    }

    #[test]
    fn counts_a_file_linked_twice_inside_once() {
        let root = tempfile::tempdir().unwrap();
        write(&root.path().join("one"), 64 * KIB);
        let once = bytes_freed_by_removing(root.path()).unwrap();
        fs::hard_link(root.path().join("one"), root.path().join("two")).unwrap();

        assert_eq!(bytes_freed_by_removing(root.path()).unwrap(), once);
    }

    #[test]
    fn leaves_out_a_file_also_linked_from_outside() {
        let outside = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let empty = bytes_freed_by_removing(root.path()).unwrap();
        write(&outside.path().join("store"), 64 * KIB);
        fs::hard_link(outside.path().join("store"), root.path().join("linked")).unwrap();

        assert_eq!(bytes_freed_by_removing(root.path()).unwrap(), empty);
    }

    #[test]
    fn does_not_follow_a_symlink() {
        let outside = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        write(&outside.path().join("big"), 256 * KIB);
        std::os::unix::fs::symlink(outside.path(), root.path().join("link")).unwrap();

        assert!(bytes_freed_by_removing(root.path()).unwrap() < 256 * 1024);
    }

    #[test]
    fn something_that_vanished_mid_walk_is_skipped_but_a_missing_root_is_not() {
        let gone = io::Error::from(io::ErrorKind::NotFound);
        assert!(skip_vanished::<()>(Err(gone), true).unwrap().is_none());
        let gone = io::Error::from(io::ErrorKind::NotFound);
        assert!(skip_vanished::<()>(Err(gone), false).is_err());
        let denied = io::Error::from(io::ErrorKind::PermissionDenied);
        assert!(skip_vanished::<()>(Err(denied), true).is_err());
    }

    #[test]
    fn a_folder_that_is_gone_has_no_size() {
        let root = tempfile::tempdir().unwrap();
        let folders = [root.path().join("gone"), root.path().to_path_buf()];

        let sizes = Sizes::default().measure(&folders, Utc::now(), SHOWN_MAX_AGE);

        assert_eq!(sizes[0], None);
        assert!(sizes[1].is_some());
    }

    #[test]
    fn a_size_is_reused_until_it_is_too_old() {
        let root = tempfile::tempdir().unwrap();
        let folders = [root.path().to_path_buf()];
        let sizes = Sizes::default();
        let start = Utc::now();
        let before = sizes.measure(&folders, start, SHOWN_MAX_AGE);
        write(&root.path().join("new"), 64 * KIB);

        let later = start + Duration::minutes(5);
        assert_eq!(sizes.measure(&folders, later, SHOWN_MAX_AGE), before);
        // The pass that measured it reuses it even when it asks for a fresh size.
        assert_eq!(sizes.measure(&folders, start, Duration::zero()), before);
        // A later pass that asks for a fresh one gets it, and so does everyone once it is old.
        assert!(sizes.measure(&folders, later, Duration::zero()) > before);
        let fresh = sizes.measure(&folders, later, SHOWN_MAX_AGE);
        write(&root.path().join("newer"), 64 * KIB);
        let old = later + SHOWN_MAX_AGE + Duration::seconds(1);
        assert!(sizes.measure(&folders, old, SHOWN_MAX_AGE) > fresh);
    }

    #[test]
    fn another_folder_at_the_same_path_is_measured_anew() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("feat");
        fs::create_dir(&folder).unwrap();
        let sizes = Sizes::default();
        let now = Utc::now();
        let first = sizes.measure(std::slice::from_ref(&folder), now, SHOWN_MAX_AGE);
        // Moved, not deleted, so its inode cannot be given to the new folder.
        fs::rename(&folder, root.path().join("old")).unwrap();
        fs::create_dir(&folder).unwrap();
        write(&folder.join("big"), 64 * KIB);

        assert!(sizes.measure(&[folder], now, SHOWN_MAX_AGE) > first);
    }

    #[test]
    fn at_most_the_limit_runs_at_once_and_the_answers_keep_their_order() {
        let items: Vec<usize> = (0..40).collect();
        let running = AtomicUsize::new(0);
        let most = AtomicUsize::new(0);

        let answers = in_parallel(&items, 3, |item| {
            most.fetch_max(running.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            thread::sleep(std::time::Duration::from_millis(1));
            running.fetch_sub(1, Ordering::SeqCst);
            item * 2
        });

        assert!(most.load(Ordering::SeqCst) <= 3);
        let expected: Vec<_> = items.iter().map(|item| Some(item * 2)).collect();
        assert_eq!(answers, expected);
    }
}
