//! The context every operation runs in: where things live, whether this is a
//! dry run, and a log of what was (or would be) done.
//!
//! Reads go straight to git. Every command that changes a clone, its refs or
//! its objects goes through [`Ctx::write`], which in a dry run prints the
//! command instead of running it (rule 14).

use std::cell::RefCell;
use std::ffi::OsStr;
use std::io;
use std::path::Path;
use std::process::Output;
use std::sync::Arc;

use anyhow::{Context, Result, bail};

use crate::disk_usage::Sizes;
use crate::git;
use crate::paths::Paths;
use crate::volume::{self, ReadVolume, Volume};

pub struct Ctx {
    pub paths: Paths,
    pub dry_run: bool,
    log: RefCell<Vec<String>>,
    /// Reads a folder's volume and its free space; tests replace it (rule 17).
    volumes: Box<ReadVolume>,
    /// The worktree sizes measured so far.
    sizes: Arc<Sizes>,
}

impl Ctx {
    #[must_use]
    pub fn new(paths: Paths, dry_run: bool) -> Self {
        Self {
            paths,
            dry_run,
            log: RefCell::new(Vec::new()),
            volumes: Box::new(volume::read),
            sizes: Arc::default(),
        }
    }

    /// Shares the sizes earlier passes measured, so this one does not measure them again.
    #[must_use]
    pub fn with_sizes(mut self, sizes: Arc<Sizes>) -> Self {
        self.sizes = sizes;
        self
    }

    #[must_use]
    pub fn sizes(&self) -> &Sizes {
        &self.sizes
    }

    /// Replaces the free-space reader, so a test can fake a low volume.
    #[must_use]
    pub fn with_volumes(
        mut self,
        reader: impl Fn(&Path) -> io::Result<Volume> + Send + Sync + 'static,
    ) -> Self {
        self.volumes = Box::new(reader);
        self
    }

    /// The volume `path` is on, as it is now.
    ///
    /// # Errors
    ///
    /// Fails when `path` cannot be read.
    pub fn volume_of(&self, path: &Path) -> io::Result<Volume> {
        (self.volumes)(path)
    }

    /// The free-space reader, for code that has no `Ctx`.
    #[must_use]
    pub fn reader(&self) -> &ReadVolume {
        &*self.volumes
    }

    pub fn note(&self, line: impl Into<String>) {
        self.log.borrow_mut().push(line.into());
    }

    #[must_use]
    pub fn take_log(&self) -> Vec<String> {
        std::mem::take(&mut self.log.borrow_mut())
    }

    /// A mutating git command: logged, and only printed in a dry run. Returns
    /// the raw output (a dry run returns `None`) so callers can read a refusal.
    ///
    /// # Errors
    ///
    /// Fails when git cannot be started.
    pub fn write_output(&self, dir: &Path, args: &[&str]) -> Result<Option<Output>> {
        self.write_output_with(dir, args, &[])
    }

    /// Like [`Ctx::write_output`], with `env` set for git (a `GIT_INDEX_FILE`, say).
    ///
    /// # Errors
    ///
    /// Fails when git cannot be started.
    pub fn write_output_with(
        &self,
        dir: &Path,
        args: &[&str],
        env: &[(&str, &OsStr)],
    ) -> Result<Option<Output>> {
        if self.announce(dir, args, env) {
            return Ok(None);
        }
        git::command(&self.paths.git, dir, args)
            .envs(env.iter().copied())
            .output()
            .with_context(|| format!("running git {}", args.join(" ")))
            .map(Some)
    }

    /// Logs a mutating git command as `run: ...`, or `would run: ...` in a dry run, and says
    /// whether it is a dry run. For a caller that starts the command itself, off this thread.
    pub(crate) fn announce(&self, dir: &Path, args: &[&str], env: &[(&str, &OsStr)]) -> bool {
        let mut words: Vec<String> = env
            .iter()
            .map(|(name, value)| format!("{name}={}", self.paths.tilde(Path::new(value))))
            .collect();
        words.push(format!("git -C {}", self.paths.tilde(dir)));
        words.extend(args.iter().map(|arg| (*arg).to_string()));
        let shown = words.join(" ");
        if self.dry_run {
            self.note(format!("would run: {shown}"));
            return true;
        }
        self.note(format!("run: {shown}"));
        false
    }

    /// Like [`Ctx::write_output`] but a non-zero exit is an error.
    ///
    /// # Errors
    ///
    /// Fails when git cannot be started or exits non-zero.
    pub fn write(&self, dir: &Path, args: &[&str]) -> Result<()> {
        if let Some(output) = self.write_output(dir, args)?
            && !output.status.success()
        {
            bail!(
                "git {} failed in {}: {}",
                args.join(" "),
                dir.display(),
                git::first_error_line(&output)
            );
        }
        Ok(())
    }
}
