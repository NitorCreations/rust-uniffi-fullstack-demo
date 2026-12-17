//! Lifetime of the disposable Postgres container, which is also removed when the run is interrupted.

use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use anyhow::{Context as _, Result};

/// How many times to try removing a container that Docker may still be creating.
const REMOVE_ATTEMPTS: usize = 20;

/// Delay between two attempts to remove the container.
const REMOVE_RETRY_DELAY: Duration = Duration::from_millis(100);

/// Removes the container with the reserved name when dropped, and when Ctrl-C or SIGTERM ends the process.
///
/// Reserving the name before the container exists means that an interrupt during `docker run` finds it too.
pub struct DisposablePostgres {
    name: String,
    removed: Arc<AtomicBool>,
}

impl DisposablePostgres {
    /// Reserve a container name and start watching for an interrupt, before the container is created.
    ///
    /// # Errors
    ///
    /// Returns an error if the signal handlers cannot be installed.
    pub fn reserve(token: &str) -> Result<Self> {
        let name = format!("fieldlog-live-rust-tests-{token}");
        let removed = Arc::new(AtomicBool::new(false));
        exit_after_removal(name.clone(), Arc::clone(&removed)).context("Failed to watch for interrupts")?;
        Ok(Self { name, removed })
    }

    /// The name to give the container.
    pub fn name(&self) -> &str {
        &self.name
    }
}

impl Drop for DisposablePostgres {
    fn drop(&mut self) {
        remove_container(&self.name);
        self.removed.store(true, Ordering::Release);
    }
}

/// On the first Ctrl-C or SIGTERM, remove the container unless that is already done, and end the process.
fn exit_after_removal(name: String, removed: Arc<AtomicBool>) -> Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_io().build()?;
    let interrupt = {
        let _context = runtime.enter();
        interrupt()?
    };
    thread::Builder::new().name("interrupt".to_owned()).spawn(move || {
        let exit_code = runtime.block_on(interrupt);
        if !removed.load(Ordering::Acquire) {
            eprintln!("Interrupted, removing the disposable Postgres container...");
            remove_container(&name);
        }
        #[expect(clippy::exit, reason = "ends the process like the signal would without a handler")]
        std::process::exit(exit_code);
    })?;
    Ok(())
}

/// Install the handlers now, and wait for a signal in the returned future, which gives the exit code for it.
#[cfg(unix)]
fn interrupt() -> std::io::Result<impl Future<Output = i32>> {
    use tokio::signal::unix::{SignalKind, signal};

    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    Ok(async move {
        tokio::select! {
            _ = interrupt.recv() => 130,
            _ = terminate.recv() => 143,
        }
    })
}

/// Install the handler now, and wait for Ctrl-C in the returned future, which gives the exit code for it.
#[cfg(windows)]
fn interrupt() -> std::io::Result<impl Future<Output = i32>> {
    let mut interrupt = tokio::signal::windows::ctrl_c()?;
    Ok(async move {
        interrupt.recv().await;
        130
    })
}

/// Remove the container, waiting a moment for one that an interrupted `docker run` is still creating.
fn remove_container(name: &str) {
    retry(REMOVE_ATTEMPTS, REMOVE_RETRY_DELAY, || {
        // Docker prints the name only when it removed a container, whatever its exit status is.
        Command::new("docker")
            .args(["rm", "-fv", name])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .is_ok_and(|output| String::from_utf8_lossy(&output.stdout).trim() == name)
    });
}

/// Call `action` until it succeeds, at most `attempts` times, with `delay` after each failure.
fn retry(attempts: usize, delay: Duration, mut action: impl FnMut() -> bool) {
    for _ in 0..attempts {
        if action() {
            return;
        }
        thread::sleep(delay);
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::retry;

    #[test]
    fn retry_stops_at_the_first_success_or_the_last_attempt() {
        for (succeeds_on, expected_calls) in [(1, 1), (3, 3), (5, 5), (9, 5)] {
            let mut calls = 0;
            retry(5, Duration::ZERO, || {
                calls += 1;
                calls == succeeds_on
            });
            assert_eq!(calls, expected_calls, "success on call {succeeds_on}");
        }
    }
}
