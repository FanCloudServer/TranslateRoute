//! Own the bundled Go process; the parent pipe prevents orphaned DLX processes.
use crate::{config::write_atomic_private, RuntimeShared};
use serde::Serialize;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{atomic::{AtomicBool, Ordering}, mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use uuid::Uuid;

pub const DLX_REVISION: &str = "862881f03a499572c2683742590430cbcc2ac9a7";

#[derive(Debug, Clone, Serialize)]
pub struct DlxStatus {
    pub enabled: bool,
    pub state: String,
    pub version: &'static str,
}

struct OwnedChild(Child);
impl Drop for OwnedChild {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub struct DlxSupervisor {
    enabled: Arc<AtomicBool>,
    shutdown: Arc<AtomicBool>,
    state: Arc<Mutex<String>>,
    config_file: PathBuf,
    worker: Mutex<Option<JoinHandle<()>>>,
    settings_lock: Mutex<()>,
}

impl DlxSupervisor {
    pub fn new(shared: Arc<RuntimeShared>, binary: PathBuf, data_dir: PathBuf) -> Self {
        let config_file = data_dir.join("builtin-dlx-enabled");
        let enabled = Arc::new(AtomicBool::new(
            std::fs::read_to_string(&config_file).is_ok_and(|v| v.trim() == "1")
        ));
        let shutdown = Arc::new(AtomicBool::new(false));
        let state = Arc::new(Mutex::new("stopped".to_string()));
        let worker = {
            let (enabled, shutdown, state) = (enabled.clone(), shutdown.clone(), state.clone());
            thread::spawn(move || {
                let mut child: Option<OwnedChild> = None;
                let mut retry_at = Instant::now();
                let mut retry_delay = 1u64;
                let set_state = |value: &str| *state.lock().expect("DLX state") = value.to_string();
                while !shutdown.load(Ordering::Acquire) {
                    if !enabled.load(Ordering::Acquire) {
                        if child.is_some() {
                            shared.deeplx.set_builtin(None);
                            child = None;
                        }
                        set_state("stopped");
                        retry_at = Instant::now();
                        retry_delay = 1;
                    } else if let Some(process) = child.as_mut() {
                        if !matches!(process.0.try_wait(), Ok(None)) {
                            shared.deeplx.set_builtin(None);
                            child = None;
                            set_state("retrying");
                            retry_at = Instant::now() + Duration::from_secs(retry_delay);
                            retry_delay = (retry_delay * 2).min(30);
                        }
                    } else if Instant::now() >= retry_at {
                        set_state("starting");
                        match start_child(&binary, &shutdown, &enabled) {
                            Ok((process, port, token)) => {
                                if enabled.load(Ordering::Acquire) && !shutdown.load(Ordering::Acquire) {
                                    shared.deeplx.set_builtin(Some((port, token)));
                                    child = Some(process);
                                    set_state("running");
                                    retry_delay = 1;
                                }
                            }
                            Err(_) => {
                                set_state("retrying");
                                retry_at = Instant::now() + Duration::from_secs(retry_delay);
                                retry_delay = (retry_delay * 2).min(30);
                            }
                        }
                    }
                    thread::sleep(Duration::from_millis(200));
                }
                shared.deeplx.set_builtin(None);
                drop(child);
                set_state("stopped");
            })
        };
        Self { enabled, shutdown, state, config_file, worker: Mutex::new(Some(worker)), settings_lock: Mutex::new(()) }
    }

    pub fn status(&self) -> DlxStatus {
        DlxStatus {
            enabled: self.enabled.load(Ordering::Acquire),
            state: self.state.lock().expect("DLX state").clone(),
            version: DLX_REVISION,
        }
    }

    pub fn set_enabled(&self, enabled: bool) -> Result<(), String> {
        let _guard = self.settings_lock.lock().expect("DLX settings");
        write_atomic_private(&self.config_file, if enabled { b"1" } else { b"0" })
            .map_err(|_| "无法保存内置 DLX 设置".to_string())?;
        self.enabled.store(enabled, Ordering::Release);
        Ok(())
    }

    pub fn shutdown(&self) {
        self.shutdown.store(true, Ordering::Release);
        if let Some(worker) = self.worker.lock().expect("DLX worker").take() {
            let _ = worker.join();
        }
    }
}

impl Drop for DlxSupervisor {
    fn drop(&mut self) { self.shutdown(); }
}

fn start_child(binary: &std::path::Path, shutdown: &AtomicBool, enabled: &AtomicBool)
    -> Result<(OwnedChild, u16, String), ()> {
    let token = Uuid::new_v4().simple().to_string();
    let mut command = Command::new(binary);
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    command.env_remove("PROXY").env_remove("TOKEN").env_remove("DL_SESSION");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    let mut process = OwnedChild(command.spawn().map_err(|_| ())?);
    let stdin = process.0.stdin.as_mut().ok_or(())?;
    writeln!(stdin, "{token}").map_err(|_| ())?;
    stdin.flush().map_err(|_| ())?;
    let stdout = process.0.stdout.take().ok_or(())?;
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Some(port) = line.strip_prefix("TRANSLATEROUTE_DLX_READY ")
                .and_then(|value| value.parse::<u16>().ok()).filter(|p| *p != 0) {
                let _ = tx.send(port);
            }
        }
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && !shutdown.load(Ordering::Acquire) && enabled.load(Ordering::Acquire) {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(port) => {
                if matches!(process.0.try_wait(), Ok(None)) {
                    return Ok((process, port, token));
                }
                return Err(());
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(()),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if !matches!(process.0.try_wait(), Ok(None)) { return Err(()); }
            }
        }
    }
    Err(())
}
