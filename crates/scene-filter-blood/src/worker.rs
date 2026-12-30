//! Long-lived pooled worker processes with timeout and RSS memory enforcement.

use std::io::{BufReader, BufWriter, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use scene_render::Image;
use scene_render::gbuffer::{ChannelMask, Gbuffer};

use crate::config::FilterLimits;
use crate::protocol::{
    MSG_ERROR_RESP, MSG_FRAME_REQ, MSG_FRAME_RESP, MSG_HELLO_REQ, MSG_HELLO_RESP, MSG_SHUTDOWN,
    decode_frame_response, decode_hello, encode_frame_request, read_message, write_message,
};

const MAX_STDERR_BYTES: usize = 64 * 1024;

const KILL_NONE: u8 = 0;
const KILL_TIMEOUT: u8 = 1;
const KILL_MEMORY: u8 = 2;

struct Worker {
    child: Child,
    pid: u32,
    stdin: BufWriter<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    stderr_buf: Arc<Mutex<Vec<u8>>>,
    _stderr_thread: Option<JoinHandle<()>>,
}

impl Worker {
    fn spawn(binary: &Path) -> Result<(Self, ChannelMask), String> {
        let mut child = Command::new(binary)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("failed to launch Blood filter `{}`: {e}", binary.display()))?;
        let pid = child.id();
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "filter worker missing stdin pipe".to_owned())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "filter worker missing stdout pipe".to_owned())?;
        let stderr = child.stderr.take();
        let stderr_buf = Arc::new(Mutex::new(Vec::new()));
        let stderr_clone = Arc::clone(&stderr_buf);
        let stderr_thread = stderr.map(|mut err| {
            std::thread::spawn(move || {
                let mut chunk = [0_u8; 4096];
                while let Ok(n) = err.read(&mut chunk) {
                    if n == 0 {
                        break;
                    }
                    if let Ok(mut guard) = stderr_clone.lock() {
                        let room = MAX_STDERR_BYTES.saturating_sub(guard.len());
                        if room > 0 {
                            guard.extend_from_slice(&chunk[..n.min(room)]);
                        }
                    }
                }
            })
        });

        let mut worker = Self {
            child,
            pid,
            stdin: BufWriter::with_capacity(64 * 1024, stdin),
            stdout: BufReader::with_capacity(64 * 1024, stdout),
            stderr_buf,
            _stderr_thread: stderr_thread,
        };

        write_message(&mut worker.stdin, MSG_HELLO_REQ, &[])?;
        let (msg_type, payload) = read_message(&mut worker.stdout, 4096)?;
        if msg_type == MSG_ERROR_RESP {
            let msg = String::from_utf8_lossy(&payload).trim().to_owned();
            worker.terminate();
            return Err(format!("Blood filter handshake error: {msg}"));
        }
        if msg_type != MSG_HELLO_RESP {
            worker.terminate();
            return Err(format!(
                "unexpected Blood filter handshake response type {msg_type}"
            ));
        }
        let (_, channels) = decode_hello(&payload)?;
        Ok((worker, channels))
    }

    fn stderr_snippet(&self) -> String {
        self.stderr_buf
            .lock()
            .map(|buf| String::from_utf8_lossy(&buf).trim().to_owned())
            .unwrap_or_default()
    }

    fn clear_stderr(&self) {
        if let Ok(mut buf) = self.stderr_buf.lock() {
            buf.clear();
        }
    }

    fn terminate(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    fn shutdown(mut self) {
        let _ = write_message(&mut self.stdin, MSG_SHUTDOWN, &[]);
        drop(self.stdin);
        let deadline = Instant::now() + Duration::from_millis(250);
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                _ => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    return;
                }
            }
        }
    }
}

/// Thread-safe pool of persistent worker processes for one compiled Blood filter.
pub(crate) struct WorkerPool {
    source_path: PathBuf,
    binary_path: PathBuf,
    channels: ChannelMask,
    limits: FilterLimits,
    idle: Mutex<Vec<Worker>>,
}

impl WorkerPool {
    pub(crate) fn new(
        source_path: PathBuf,
        binary_path: PathBuf,
        limits: FilterLimits,
    ) -> Result<Self, String> {
        let (worker, channels) = Worker::spawn(&binary_path)?;
        Ok(Self {
            source_path,
            binary_path,
            channels,
            limits,
            idle: Mutex::new(vec![worker]),
        })
    }

    pub(crate) const fn required_channels(&self) -> ChannelMask {
        self.channels
    }

    pub(crate) fn run_frame(
        &self,
        gbuffer: &Gbuffer,
        params: &[(String, String)],
    ) -> Result<(Image, Duration), String> {
        let payload =
            encode_frame_request(gbuffer, self.channels, params, self.limits.max_memory_bytes)?;
        let mut worker = self.checkout()?;
        worker.clear_stderr();

        let started = Instant::now();
        let done = Arc::new(AtomicBool::new(false));
        let killed_reason = Arc::new(AtomicU8::new(KILL_NONE));
        let pid = worker.pid;
        let timeout = self.limits.frame_timeout;
        let max_mem = self.limits.max_memory_bytes;
        let done_watch = Arc::clone(&done);
        let reason_watch = Arc::clone(&killed_reason);

        // Watchdog thread enforces frame timeout and Linux RSS memory cap safely
        // without any unsafe code.
        let watchdog = std::thread::spawn(move || {
            let start = Instant::now();
            while !done_watch.load(Ordering::Acquire) {
                if start.elapsed() >= timeout {
                    reason_watch.store(KILL_TIMEOUT, Ordering::Release);
                    kill_pid(pid);
                    return;
                }
                if let Some(rss) = process_rss_bytes(pid) {
                    if rss > max_mem {
                        reason_watch.store(KILL_MEMORY, Ordering::Release);
                        kill_pid(pid);
                        return;
                    }
                }
                std::thread::sleep(Duration::from_millis(15));
            }
        });

        let io_result = (|| -> Result<(u16, Vec<u8>), String> {
            write_message(&mut worker.stdin, MSG_FRAME_REQ, &payload)?;
            read_message(&mut worker.stdout, self.limits.max_memory_bytes)
        })();

        done.store(true, Ordering::Release);
        let _ = watchdog.join();
        let elapsed = started.elapsed();

        let reason = killed_reason.load(Ordering::Acquire);
        if reason == KILL_TIMEOUT {
            worker.terminate();
            return Err(format!(
                "Blood filter `{}` timed out after {} ms",
                self.source_path.display(),
                timeout.as_millis()
            ));
        }
        if reason == KILL_MEMORY {
            worker.terminate();
            return Err(format!(
                "Blood filter `{}` exceeded the {} MiB memory limit",
                self.source_path.display(),
                max_mem / (1024 * 1024)
            ));
        }

        let (msg_type, resp) = match io_result {
            Ok(pair) => pair,
            Err(io_err) => {
                // Give stderr reader a brief moment to flush trap diagnostics.
                std::thread::sleep(Duration::from_millis(10));
                let stderr = worker.stderr_snippet();
                worker.terminate();
                return if stderr.is_empty() {
                    Err(format!(
                        "Blood filter `{}` failed during execution: {io_err}",
                        self.source_path.display()
                    ))
                } else {
                    Err(format!(
                        "Blood filter `{}` trapped or exited unexpectedly: {stderr}",
                        self.source_path.display()
                    ))
                };
            }
        };

        if msg_type == MSG_ERROR_RESP {
            let msg = String::from_utf8_lossy(&resp).trim().to_owned();
            worker.terminate();
            return Err(format!(
                "Blood filter `{}` reported error: {msg}",
                self.source_path.display()
            ));
        }
        if msg_type != MSG_FRAME_RESP {
            worker.terminate();
            return Err(format!(
                "Blood filter `{}` returned unexpected message type {msg_type}",
                self.source_path.display()
            ));
        }

        let image = decode_frame_response(&resp, gbuffer.width, gbuffer.height)?;
        self.checkin(worker);
        Ok((image, elapsed))
    }

    fn checkout(&self) -> Result<Worker, String> {
        let existing = self
            .idle
            .lock()
            .map_err(|_| "filter worker pool lock poisoned".to_owned())?
            .pop();
        if let Some(mut worker) = existing {
            if matches!(worker.child.try_wait(), Ok(None)) {
                return Ok(worker);
            }
            worker.terminate();
        }
        let (worker, _) = Worker::spawn(&self.binary_path)?;
        Ok(worker)
    }

    fn checkin(&self, worker: Worker) {
        if let Ok(mut guard) = self.idle.lock() {
            guard.push(worker);
        } else {
            worker.shutdown();
        }
    }
}

impl Drop for WorkerPool {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.idle.lock() {
            for worker in guard.drain(..) {
                worker.shutdown();
            }
        }
    }
}

/// Safe cross-platform process termination by PID (used only by timeout/RSS watchdog).
fn kill_pid(pid: u32) {
    #[cfg(unix)]
    {
        let _ = Command::new("kill")
            .args(["-9", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// Read resident set size (RSS) in bytes on Linux via `/proc/<pid>/statm`.
fn process_rss_bytes(pid: u32) -> Option<usize> {
    #[cfg(target_os = "linux")]
    {
        let statm = std::fs::read_to_string(format!("/proc/{pid}/statm")).ok()?;
        let rss_pages: usize = statm.split_whitespace().nth(1)?.parse().ok()?;
        // Linux x86_64/arm64 standard 4 KiB page size (conservative lower bound if larger).
        Some(rss_pages.saturating_mul(4096))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pid;
        None
    }
}
