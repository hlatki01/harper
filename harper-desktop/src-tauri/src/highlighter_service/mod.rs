mod highlighter_process;
mod highlighter_worker;

use crate::config::Config;
use highlighter_worker::HighlighterWorker;
use std::{
    io,
    sync::{
        Arc, Mutex as StdMutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

/// A highlighter that keeps dying is started again at most this often.
const REVIVE_INTERVAL: Duration = Duration::from_secs(5);

/// Wraps around a [`HighlighterWorker`] and turns it into a service that is easier to manage.
/// We can start and stop it and simply provide a shared `Config` object that we can update whenever.
/// The service will sync the changes to the underlying highlighter process.
pub struct HighlighterService {
    config: Arc<Mutex<Config>>,
    app: tauri::AppHandle,
    worker: StdMutex<Option<HighlighterWorker>>,
    restarting: AtomicBool,
    /// When the worker was last started, while it is meant to be running. `None` once stopped.
    started_at: StdMutex<Option<Instant>>,
}

impl HighlighterService {
    /// Create a new highlighter process service, without starting it.
    /// The provided config pointer will be automatically synced to the new process when changes are
    /// made.
    pub fn new(config: Arc<Mutex<Config>>, app: tauri::AppHandle) -> Self {
        Self {
            config,
            app,
            worker: StdMutex::new(None),
            restarting: AtomicBool::new(false),
            started_at: StdMutex::new(None),
        }
    }

    /// Starts the highlighter worker if it is not already running.
    pub fn start(&self) -> io::Result<bool> {
        self.reap_finished_worker();

        let mut worker = self
            .worker
            .lock()
            .expect("highlighter service lock poisoned");
        if self.restarting.load(Ordering::SeqCst) {
            return Ok(false);
        }
        if worker.is_some() {
            return Ok(true);
        }

        // Recorded before spawning, so a failed start is also retried by `revive`.
        *self
            .started_at
            .lock()
            .expect("highlighter service lock poisoned") = Some(Instant::now());
        *worker = Some(HighlighterWorker::spawn(
            self.config.clone(),
            self.app.clone(),
        )?);

        Ok(true)
    }

    /// Starts the worker again if it died while it was meant to be running.
    ///
    /// The highlighter is a separate process and nothing else brings it back: without this, a
    /// crash leaves the app open but doing nothing. Call it periodically.
    pub fn revive(&self) -> io::Result<()> {
        let due = self
            .started_at
            .lock()
            .expect("highlighter service lock poisoned")
            .is_some_and(|at| at.elapsed() >= REVIVE_INTERVAL);
        if due && !self.is_running() {
            eprintln!("The highlighter exited; starting it again.");
            self.start()?;
        }
        Ok(())
    }

    /// Stop and reap the child before launching a replacement parent. Block service starts
    /// until exit, but allow another attempt if launching fails.
    pub fn restart_app(&self, launch: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
        crate::app_restart::restart_once(
            &self.restarting,
            || {
                self.stop();
            },
            launch,
        )
    }

    /// Stops the highlighter worker if one is running.
    pub fn stop(&self) -> bool {
        let mut worker = self
            .worker
            .lock()
            .expect("highlighter service lock poisoned");

        if let Some(mut worker) = worker.take() {
            worker.stop();
        }
        *self
            .started_at
            .lock()
            .expect("highlighter service lock poisoned") = None;

        false
    }

    /// Starts or stops the worker based on the current state.
    ///
    /// The tray menu uses this as its single action for the highlighter service. Returns whether the
    /// service is running after the toggle completes.
    pub fn toggle(&self) -> io::Result<bool> {
        if self.is_running() {
            Ok(self.stop())
        } else {
            self.start()
        }
    }

    /// Reports whether a live worker is currently owned by the service.
    pub fn is_running(&self) -> bool {
        self.reap_finished_worker();

        self.worker
            .lock()
            .expect("highlighter service lock poisoned")
            .is_some()
    }

    /// Joins and removes a worker whose thread has already exited.
    fn reap_finished_worker(&self) {
        let worker = {
            let mut worker = self
                .worker
                .lock()
                .expect("highlighter service lock poisoned");
            if worker.as_ref().is_some_and(HighlighterWorker::is_finished) {
                worker.take()
            } else {
                None
            }
        };

        if let Some(mut worker) = worker {
            worker.stop();
        }
    }
}

impl Drop for HighlighterService {
    /// Stops the worker when the Tauri-managed service is dropped.
    fn drop(&mut self) {
        let worker = self
            .worker
            .get_mut()
            .expect("highlighter service lock poisoned");

        if let Some(mut worker) = worker.take() {
            worker.stop();
        }
    }
}
