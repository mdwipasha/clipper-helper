//! Sidecar lifecycle supervisor (ARCHITECTURE §4, SECURITY §9).
//!
//! Responsibilities:
//! - Spawn external binaries (`yt-dlp`, `qjs`, `ffmpeg`, `ffprobe`, `whisper`) with argument arrays.
//! - Enclose every process inside a Windows Job Object with `kill-on-close` flag.
//! - Enforce timeouts, output size limits (per-line 4KB cap, total 10MB cap), and parse real-time progress events.
//! - Handle `\r` and `\n` streaming line delimiters for real-time progress updates.
//! - Maintain a redacted rolling 64KB stderr ring buffer.

use std::path::{Path, PathBuf};
use std::time::Duration;
use thiserror::Error;
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

#[derive(Error, Debug)]
pub enum SidecarError {
    #[error("Binary not found: {0}")]
    BinaryNotFound(PathBuf),

    #[error("Binary path must be absolute: {0}")]
    PathNotAbsolute(PathBuf),

    #[error("Sidecar environment missing required TEMP/TMP directories")]
    MissingTempEnv,

    #[error("Failed to spawn process: {0}")]
    SpawnFailed(String),

    #[error("Failed to create or configure Windows Job Object: code {0}")]
    JobObjectError(u32),

    #[error("Process timed out after {0:?}")]
    Timeout(Duration),

    #[error("Process execution was cancelled")]
    Cancelled,

    #[error("Process failed with exit code {exit_code:?}: {stderr_tail}")]
    ExecutionFailed {
        exit_code: Option<i32>,
        stderr_tail: String,
    },

    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
}

/// Standardized sanitized per-component runtime & capability environment.
/// Ensures `PATH` stays strictly `[component_dir, SystemRoot\System32]`, `TEMP`/`TMP` always point
/// to an existing writable workspace subdirectory inside `DataRoot`, and `yt-dlp` profile/cache
/// env variables never leak the user's real `%USERPROFILE%`.
#[derive(Debug, Clone)]
pub struct SidecarEnv {
    pub component: String,
    pub temp_dir: PathBuf,
    pub working_dir: PathBuf,
    pub cache_dir: Option<PathBuf>,
    pub profile_dir: Option<PathBuf>,
    pub vars: Vec<(String, String)>,
}

fn normalize_component_key(component: &str) -> String {
    match component.to_ascii_lowercase().as_str() {
        "ffmpeg" | "ffprobe" => "ffmpeg".to_string(),
        "yt-dlp" => "yt-dlp".to_string(),
        "qjs" | "quickjs" => "qjs".to_string(),
        "whisper-cli" | "whisper" => "whisper-cli".to_string(),
        "fake-sidecar" => "fake-sidecar".to_string(),
        other => other
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect(),
    }
}

impl SidecarEnv {
    /// Builds the sanitized environment specification for `component` inside `workspace_root`.
    pub fn for_component(component: &str, workspace_root: &Path) -> Self {
        let key = normalize_component_key(component);
        let temp_dir = workspace_root.join("cache").join("temp").join(&key);
        let working_dir = temp_dir.clone();
        let temp_str = temp_dir.to_string_lossy().to_string();

        let mut vars = vec![
            ("TEMP".to_string(), temp_str.clone()),
            ("TMP".to_string(), temp_str),
        ];

        let (cache_dir, profile_dir) = if key == "yt-dlp" {
            let cache_dir = workspace_root.join("cache").join("yt-dlp");
            let profile_dir = workspace_root.join("cache").join("sandbox").join("yt-dlp");
            let profile_str = profile_dir.to_string_lossy().to_string();
            let appdata_str = profile_dir.join("appdata").to_string_lossy().to_string();
            let localappdata_str = profile_dir
                .join("localappdata")
                .to_string_lossy()
                .to_string();
            let config_str = profile_dir.join("config").to_string_lossy().to_string();
            let cache_str = cache_dir.to_string_lossy().to_string();

            vars.push(("USERPROFILE".to_string(), profile_str.clone()));
            vars.push(("HOME".to_string(), profile_str));
            vars.push(("APPDATA".to_string(), appdata_str));
            vars.push(("LOCALAPPDATA".to_string(), localappdata_str));
            vars.push(("XDG_CACHE_HOME".to_string(), cache_str));
            vars.push(("XDG_CONFIG_HOME".to_string(), config_str));
            (Some(cache_dir), Some(profile_dir))
        } else {
            (None, None)
        };

        Self {
            component: key,
            temp_dir,
            working_dir,
            cache_dir,
            profile_dir,
            vars,
        }
    }

    /// Creates all configured workspace directories (`TEMP`, `TMP`, sandbox/cache) on disk.
    pub fn ensure_writable_dirs(&self) -> Result<(), SidecarError> {
        std::fs::create_dir_all(&self.temp_dir)?;
        std::fs::create_dir_all(&self.working_dir)?;
        if let Some(ref c) = self.cache_dir {
            std::fs::create_dir_all(c)?;
        }
        if let Some(ref p) = self.profile_dir {
            std::fs::create_dir_all(p)?;
            std::fs::create_dir_all(p.join("appdata"))?;
            std::fs::create_dir_all(p.join("localappdata"))?;
            std::fs::create_dir_all(p.join("config"))?;
        }
        Ok(())
    }
}

/// Returns standard workspace-isolated flags required on every `yt-dlp` invocation.
pub fn yt_dlp_standard_args(workspace_root: &Path) -> Vec<String> {
    let cache_dir = workspace_root.join("cache").join("yt-dlp");
    vec![
        "--ignore-config".to_string(),
        "--cache-dir".to_string(),
        cache_dir.to_string_lossy().to_string(),
    ]
}

/// Specification for launching a sidecar process.
#[derive(Debug, Clone)]
pub struct SidecarSpec {
    pub binary_path: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub working_dir: Option<PathBuf>,
    pub timeout: Option<Duration>,
    pub max_line_bytes: usize,
    pub max_total_bytes: usize,
    pub max_stderr_bytes: usize,
    pub below_normal_priority: bool,
}

impl SidecarSpec {
    pub const DEFAULT_MAX_LINE_BYTES: usize = 4096; // 4 KB
    pub const DEFAULT_MAX_TOTAL_BYTES: usize = 10 * 1024 * 1024; // 10 MB
    pub const DEFAULT_MAX_STDERR_BYTES: usize = 64 * 1024; // 64 KB

    pub fn new(
        binary_path: impl Into<PathBuf>,
        args: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        Self {
            binary_path: binary_path.into(),
            args: args.into_iter().map(Into::into).collect(),
            env: Vec::new(),
            working_dir: None,
            timeout: None,
            max_line_bytes: Self::DEFAULT_MAX_LINE_BYTES,
            max_total_bytes: Self::DEFAULT_MAX_TOTAL_BYTES,
            max_stderr_bytes: Self::DEFAULT_MAX_STDERR_BYTES,
            below_normal_priority: false,
        }
    }

    pub fn working_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.working_dir = Some(dir.into());
        self
    }

    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    pub fn env(mut self, key: impl Into<String>, val: impl Into<String>) -> Self {
        self.env.push((key.into(), val.into()));
        self
    }

    /// Applies a unified [`SidecarEnv`] (ensuring workspace directories exist) to this spec.
    pub fn with_component_env(mut self, env: &SidecarEnv) -> Result<Self, SidecarError> {
        env.ensure_writable_dirs()?;
        self.working_dir = Some(env.working_dir.clone());
        for (k, v) in &env.vars {
            if let Some((_, existing)) = self.env.iter_mut().find(|(ek, _)| ek == k) {
                *existing = v.clone();
            } else {
                self.env.push((k.clone(), v.clone()));
            }
        }
        Ok(self)
    }

    pub fn max_total_bytes(mut self, limit: usize) -> Self {
        self.max_total_bytes = limit;
        self
    }
}

/// Builds a `SidecarSpec` for any managed component using the unified [`SidecarEnv`].
pub fn create_component_spec(
    component: &str,
    binary_path: impl Into<PathBuf>,
    args: impl IntoIterator<Item = impl Into<String>>,
    workspace_root: &Path,
) -> Result<SidecarSpec, SidecarError> {
    let sidecar_env = SidecarEnv::for_component(component, workspace_root);
    SidecarSpec::new(binary_path, args).with_component_env(&sidecar_env)
}

/// Builds a `SidecarSpec` for `yt-dlp` configured with `--ignore-config`, `--cache-dir`,
/// and the isolated workspace `SidecarEnv`.
pub fn create_yt_dlp_spec(
    binary_path: impl Into<PathBuf>,
    args: impl IntoIterator<Item = impl Into<String>>,
    workspace_root: &Path,
) -> SidecarSpec {
    let sidecar_env = SidecarEnv::for_component("yt-dlp", workspace_root);
    let _ = sidecar_env.ensure_writable_dirs();
    let mut full_args = yt_dlp_standard_args(workspace_root);
    for a in args {
        let s: String = a.into();
        if s == "--ignore-config" {
            continue;
        }
        full_args.push(s);
    }
    let mut spec = SidecarSpec::new(binary_path, full_args).working_dir(&sidecar_env.working_dir);
    for (k, v) in sidecar_env.vars {
        spec = spec.env(k, v);
    }
    spec
}

/// Result of a completed sidecar execution.
#[derive(Debug, Clone)]
pub struct SidecarResult {
    pub exit_code: i32,
    pub stdout: Vec<u8>,
    pub stdout_lines: Vec<String>,
    pub stderr_tail: String,
    pub total_stdout_bytes: usize,
    pub total_stderr_bytes: usize,
    pub truncated: bool,
}

/// Line splitter that splits on `\r`, `\n`, and `\r\n`, capping lines at `max_line_bytes`.
pub struct LineSplitter {
    buffer: Vec<u8>,
    last_was_cr: bool,
    max_line_bytes: usize,
}

impl LineSplitter {
    pub fn new(max_line_bytes: usize) -> Self {
        Self {
            buffer: Vec::new(),
            last_was_cr: false,
            max_line_bytes,
        }
    }

    pub fn push_bytes(&mut self, bytes: &[u8], mut on_line: impl FnMut(String)) {
        for &b in bytes {
            if b == b'\r' {
                let line = std::mem::take(&mut self.buffer);
                on_line(String::from_utf8_lossy(&line).into_owned());
                self.last_was_cr = true;
            } else if b == b'\n' {
                if self.last_was_cr {
                    // Part of CRLF — ignore this newline
                    self.last_was_cr = false;
                } else {
                    let line = std::mem::take(&mut self.buffer);
                    on_line(String::from_utf8_lossy(&line).into_owned());
                }
            } else {
                self.last_was_cr = false;
                self.buffer.push(b);
                if self.buffer.len() >= self.max_line_bytes {
                    let line = std::mem::take(&mut self.buffer);
                    on_line(String::from_utf8_lossy(&line).into_owned());
                }
            }
        }
    }

    pub fn finish(mut self, mut on_line: impl FnMut(String)) {
        if !self.buffer.is_empty() {
            let line = std::mem::take(&mut self.buffer);
            on_line(String::from_utf8_lossy(&line).into_owned());
        }
    }
}

/// Rolling ring buffer keeping the last `capacity` bytes of stderr.
pub struct StderrRingBuffer {
    buffer: Vec<u8>,
    capacity: usize,
}

impl StderrRingBuffer {
    pub fn new(capacity: usize) -> Self {
        Self {
            buffer: Vec::with_capacity(capacity.min(4096)),
            capacity,
        }
    }

    pub fn push_bytes(&mut self, bytes: &[u8]) {
        if bytes.len() >= self.capacity {
            self.buffer.clear();
            self.buffer
                .extend_from_slice(&bytes[bytes.len() - self.capacity..]);
        } else {
            self.buffer.extend_from_slice(bytes);
            if self.buffer.len() > self.capacity {
                let excess = self.buffer.len() - self.capacity;
                self.buffer.drain(..excess);
            }
        }
    }

    pub fn to_redacted_string(&self) -> String {
        let raw = String::from_utf8_lossy(&self.buffer);
        crate::security::redact_sensitive_text(&raw)
    }
}

// ── Windows Job Object ──────────────────────────────────────────────────

#[cfg(windows)]
pub struct JobObject {
    handle: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
unsafe impl Send for JobObject {}
#[cfg(windows)]
unsafe impl Sync for JobObject {}

#[cfg(windows)]
impl JobObject {
    pub fn create() -> Result<Self, u32> {
        use windows_sys::Win32::Foundation::{CloseHandle, GetLastError};
        use windows_sys::Win32::System::JobObjects::{
            CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };

        unsafe {
            let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if handle.is_null() {
                return Err(GetLastError());
            }

            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;

            let res = SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const std::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );

            if res == 0 {
                let err = GetLastError();
                CloseHandle(handle);
                return Err(err);
            }

            Ok(Self { handle })
        }
    }

    pub fn assign_process(
        &self,
        process_handle: std::os::windows::io::RawHandle,
    ) -> Result<(), u32> {
        use windows_sys::Win32::Foundation::GetLastError;
        use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;

        unsafe {
            let res = AssignProcessToJobObject(self.handle, process_handle as _);
            if res == 0 {
                return Err(GetLastError());
            }
            Ok(())
        }
    }

    pub fn terminate(&self, exit_code: u32) {
        use windows_sys::Win32::System::JobObjects::TerminateJobObject;
        unsafe {
            TerminateJobObject(self.handle, exit_code);
        }
    }
}

#[cfg(windows)]
impl Drop for JobObject {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::JobObjects::TerminateJobObject;
        unsafe {
            let _ = TerminateJobObject(self.handle, 1);
            let _ = CloseHandle(self.handle);
        }
    }
}

#[cfg(not(windows))]
pub struct JobObject;

#[cfg(not(windows))]
impl JobObject {
    pub fn create() -> Result<Self, u32> {
        Ok(Self)
    }
    pub fn assign_process(
        &self,
        _process_handle: std::os::windows::io::RawHandle,
    ) -> Result<(), u32> {
        Ok(())
    }
    pub fn terminate(&self, _exit_code: u32) {}
}

#[cfg(windows)]
fn resume_process_threads(pid: u32) -> Result<(), u32> {
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
    };
    use windows_sys::Win32::System::Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME};

    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(GetLastError());
        }

        let mut entry: THREADENTRY32 = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;

        if Thread32First(snapshot, &mut entry) != 0 {
            loop {
                if entry.th32OwnerProcessID == pid {
                    let h_thread = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
                    if !h_thread.is_null() {
                        ResumeThread(h_thread);
                        CloseHandle(h_thread);
                    }
                }
                if Thread32Next(snapshot, &mut entry) == 0 {
                    break;
                }
            }
        }

        CloseHandle(snapshot);
        Ok(())
    }
}

// ── Supervisor ──────────────────────────────────────────────────────────

/// Supervisor for spawning and monitoring sidecar child processes.
#[derive(Default)]
pub struct SidecarSupervisor;

impl SidecarSupervisor {
    pub fn new() -> Self {
        Self
    }

    /// Run a sidecar process to completion, collecting stdout and stderr.
    pub async fn run_to_completion(
        &self,
        spec: &SidecarSpec,
        cancel_token: Option<&CancellationToken>,
    ) -> Result<SidecarResult, SidecarError> {
        self.spawn_streaming(spec, |_| {}, cancel_token).await
    }

    /// Spawn a sidecar process and stream stdout lines in real time via `on_stdout_line`.
    pub async fn spawn_streaming<F>(
        &self,
        spec: &SidecarSpec,
        on_stdout_line: F,
        cancel_token: Option<&CancellationToken>,
    ) -> Result<SidecarResult, SidecarError>
    where
        F: FnMut(String) + Send + 'static,
    {
        self.spawn_streaming_with_hooks(spec, on_stdout_line, |_| {}, || {}, cancel_token)
            .await
    }

    /// Spawn a sidecar process and stream stdout lines, stderr lines, and 2 s periodic ticks
    /// (for heartbeats and stall detection) inside the Windows Job Object.
    pub async fn spawn_streaming_with_hooks<FOut, FErr, FTick>(
        &self,
        spec: &SidecarSpec,
        mut on_stdout_line: FOut,
        mut on_stderr_line: FErr,
        mut on_tick: FTick,
        cancel_token: Option<&CancellationToken>,
    ) -> Result<SidecarResult, SidecarError>
    where
        FOut: FnMut(String) + Send,
        FErr: FnMut(String) + Send,
        FTick: FnMut() + Send,
    {
        if !spec.binary_path.is_absolute() {
            return Err(SidecarError::PathNotAbsolute(spec.binary_path.clone()));
        }

        if !spec.binary_path.exists() {
            return Err(SidecarError::BinaryNotFound(spec.binary_path.clone()));
        }

        // Enforce that every supervised sidecar launch receives explicit, non-empty TEMP and TMP
        // inside spec.env (typically via `SidecarEnv::for_component`).
        let has_temp = spec
            .env
            .iter()
            .any(|(k, v)| k == "TEMP" && !v.trim().is_empty());
        let has_tmp = spec
            .env
            .iter()
            .any(|(k, v)| k == "TMP" && !v.trim().is_empty());
        if !has_temp || !has_tmp {
            return Err(SidecarError::MissingTempEnv);
        }

        let job = JobObject::create().map_err(SidecarError::JobObjectError)?;

        let mut cmd = tokio::process::Command::new(&spec.binary_path);
        cmd.args(&spec.args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());

        // Ensure working directory and configured sandbox/temp directories exist before every spawn.
        if let Some(ref dir) = spec.working_dir {
            std::fs::create_dir_all(dir)?;
            cmd.current_dir(dir);
        } else if let Ok(ws_root) = crate::security::get_workspace_root() {
            let temp_dir = ws_root.join("cache").join("temp");
            std::fs::create_dir_all(&temp_dir)?;
            cmd.current_dir(temp_dir);
        }

        // Sanitized environment: strip user PATH and all user environment variables.
        // PATH contains ONLY the component directory and %SystemRoot%\System32.
        cmd.env_clear();

        let system_root = std::env::var("SystemRoot")
            .or_else(|_| std::env::var("SYSTEMROOT"))
            .unwrap_or_else(|_| r"C:\Windows".to_string());
        let system32 = format!("{}\\System32", system_root);

        let comp_dir = spec
            .binary_path
            .parent()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();

        let sanitized_path = if comp_dir.is_empty() {
            system32.clone()
        } else {
            format!("{};{}", comp_dir, system32)
        };

        cmd.env("PATH", sanitized_path);
        cmd.env("SYSTEMROOT", &system_root);
        if let Ok(sd) = std::env::var("SYSTEMDRIVE") {
            cmd.env("SYSTEMDRIVE", sd);
        } else {
            cmd.env("SYSTEMDRIVE", "C:");
        }
        if let Ok(pe) = std::env::var("PATHEXT") {
            cmd.env("PATHEXT", pe);
        }
        cmd.env("COMSPEC", format!("{}\\System32\\cmd.exe", system_root));

        // Apply per-sidecar environment variables and ensure configured temp/sandbox dirs exist.
        let mut temp_env_exists = false;
        for (k, v) in &spec.env {
            if matches!(
                k.as_str(),
                "TEMP"
                    | "TMP"
                    | "USERPROFILE"
                    | "APPDATA"
                    | "LOCALAPPDATA"
                    | "XDG_CACHE_HOME"
                    | "XDG_CONFIG_HOME"
            ) {
                std::fs::create_dir_all(v)?;
                if k == "TEMP" || k == "TMP" {
                    temp_env_exists = std::path::Path::new(v).is_dir();
                }
            }
            cmd.env(k, v);
        }
        if !temp_env_exists {
            tracing::debug!(
                "Spawning sidecar without TEMP/TMP in spec.env (bin={})",
                spec.binary_path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default()
            );
        }

        #[cfg(windows)]
        {
            use windows_sys::Win32::System::Threading::{
                BELOW_NORMAL_PRIORITY_CLASS, CREATE_NO_WINDOW, CREATE_SUSPENDED,
            };

            let mut flags = CREATE_NO_WINDOW | CREATE_SUSPENDED;
            if spec.below_normal_priority {
                flags |= BELOW_NORMAL_PRIORITY_CLASS;
            }
            cmd.creation_flags(flags);
        }

        // Spawn child in suspended state (no instructions executed yet)
        let mut child = cmd
            .spawn()
            .map_err(|e| SidecarError::SpawnFailed(e.to_string()))?;

        #[cfg(windows)]
        {
            // Assign to Job Object before resuming
            if let Some(raw) = child.raw_handle() {
                job.assign_process(raw)
                    .map_err(SidecarError::JobObjectError)?;
            }
            // Resume suspended process threads now that it is inside the Job Object
            if let Some(pid) = child.id() {
                resume_process_threads(pid).map_err(SidecarError::JobObjectError)?;
            }
        }

        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| SidecarError::SpawnFailed("Failed to capture stdout".into()))?;
        let mut stderr = child
            .stderr
            .take()
            .ok_or_else(|| SidecarError::SpawnFailed("Failed to capture stderr".into()))?;

        let mut captured_stdout = Vec::new();
        let mut captured_lines = Vec::new();
        let mut total_stdout_bytes = 0usize;
        let mut total_stderr_bytes = 0usize;
        let mut truncated = false;

        let mut splitter = LineSplitter::new(spec.max_line_bytes);
        let mut stderr_splitter = LineSplitter::new(spec.max_line_bytes);
        let mut stderr_ring = StderrRingBuffer::new(spec.max_stderr_bytes);

        let mut stdout_buf = vec![0u8; 4096];
        let mut stderr_buf = vec![0u8; 4096];

        let mut stdout_done = false;
        let mut stderr_done = false;
        let mut exit_status: Option<std::process::ExitStatus> = None;

        let timeout_duration = spec.timeout.unwrap_or(Duration::from_secs(365 * 24 * 3600));

        // Sleep future for timeout
        tokio::pin! {
            let timeout_sleep = tokio::time::sleep(timeout_duration);
        }
        let mut tick_interval = tokio::time::interval(Duration::from_secs(2));
        tick_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        let mut post_exit_drain = false;
        let mut drain_deadline = tokio::time::Instant::now() + Duration::from_secs(365 * 24 * 3600);

        while !stdout_done || !stderr_done || exit_status.is_none() {
            tokio::select! {
                _ = &mut timeout_sleep, if spec.timeout.is_some() => {
                    job.terminate(1);
                    let _ = child.kill().await;
                    return Err(SidecarError::Timeout(spec.timeout.unwrap()));
                }
                _ = tick_interval.tick(), if exit_status.is_none() => {
                    on_tick();
                }
                _ = tokio::time::sleep_until(drain_deadline), if post_exit_drain => {
                    // Child already exited; drain window expired (likely inherited handles by grandchild)
                    stdout_done = true;
                    stderr_done = true;
                }
                _ = async {
                    if let Some(token) = cancel_token {
                        token.cancelled().await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => {
                    job.terminate(1);
                    let _ = child.kill().await;
                    return Err(SidecarError::Cancelled);
                }
                res = stdout.read(&mut stdout_buf), if !stdout_done => {
                    match res {
                        Ok(0) => {
                            stdout_done = true;
                        }
                        Ok(n) => {
                            total_stdout_bytes += n;
                            if total_stdout_bytes <= spec.max_total_bytes {
                                captured_stdout.extend_from_slice(&stdout_buf[..n]);
                                splitter.push_bytes(&stdout_buf[..n], |line| {
                                    captured_lines.push(line.clone());
                                    on_stdout_line(line);
                                });
                            } else if !truncated {
                                truncated = true;
                                job.terminate(1);
                                let _ = child.kill().await;
                                stdout_done = true;
                            }
                        }
                        Err(e) => {
                            tracing::warn!("stdout read error: {}", e);
                            stdout_done = true;
                        }
                    }
                }
                res = stderr.read(&mut stderr_buf), if !stderr_done => {
                    match res {
                        Ok(0) => {
                            stderr_done = true;
                        }
                        Ok(n) => {
                            total_stderr_bytes += n;
                            if total_stderr_bytes <= spec.max_total_bytes {
                                stderr_ring.push_bytes(&stderr_buf[..n]);
                                stderr_splitter.push_bytes(&stderr_buf[..n], |line| {
                                    on_stderr_line(line);
                                });
                            } else if !truncated {
                                truncated = true;
                                job.terminate(1);
                                let _ = child.kill().await;
                                stderr_done = true;
                            }
                        }
                        Err(e) => {
                            tracing::warn!("stderr read error: {}", e);
                            stderr_done = true;
                        }
                    }
                }
                res = child.wait(), if exit_status.is_none() => {
                    match res {
                        Ok(status) => {
                            exit_status = Some(status);
                            post_exit_drain = true;
                            drain_deadline = tokio::time::Instant::now() + Duration::from_millis(150);
                        }
                        Err(e) => {
                            return Err(SidecarError::Io(e));
                        }
                    }
                }
            }
        }

        splitter.finish(|line| {
            captured_lines.push(line.clone());
            on_stdout_line(line);
        });
        stderr_splitter.finish(|line| {
            on_stderr_line(line);
        });

        let stderr_tail = stderr_ring.to_redacted_string();
        let code = exit_status.and_then(|s| s.code()).unwrap_or(-1);

        if code != 0 && !truncated {
            return Err(SidecarError::ExecutionFailed {
                exit_code: Some(code),
                stderr_tail,
            });
        }

        Ok(SidecarResult {
            exit_code: code,
            stdout: captured_stdout,
            stdout_lines: captured_lines,
            stderr_tail,
            total_stdout_bytes,
            total_stderr_bytes,
            truncated,
        })
    }
}

#[cfg(test)]
pub(crate) fn test_fake_sidecar_bin() -> PathBuf {
    tests::fake_sidecar_path()
}

// ── Tests ───────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    /// Locate the fake-sidecar executable.
    pub(super) fn fake_sidecar_path() -> PathBuf {
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let manifest_bin = manifest_dir
            .join("target")
            .join("debug")
            .join("fake-sidecar.exe");

        let current_exe = std::env::current_exe().expect("get current exe");
        let mut target_debug = None;
        let mut curr = current_exe.parent();
        while let Some(dir) = curr {
            if dir.file_name().is_some_and(|n| n == "debug") {
                target_debug = Some(dir.to_path_buf());
                break;
            }
            curr = dir.parent();
        }

        let bin_path = if manifest_bin.exists() {
            manifest_bin.clone()
        } else if let Some(ref debug_dir) = target_debug {
            let p = debug_dir.join("fake-sidecar.exe");
            if p.exists() {
                p
            } else {
                manifest_bin.clone()
            }
        } else {
            manifest_bin.clone()
        };

        if !bin_path.exists() {
            // Build it if not already present
            let manifest_path = manifest_dir.join("Cargo.toml");
            let status = std::process::Command::new("cargo")
                .args(["build", "--manifest-path"])
                .arg(&manifest_path)
                .args(["-p", "fake-sidecar"])
                .status()
                .expect("build fake-sidecar");
            assert!(status.success(), "cargo build -p fake-sidecar failed");
        }

        if bin_path.exists() {
            bin_path
        } else if let Some(debug_dir) = target_debug {
            let p = debug_dir.join("fake-sidecar.exe");
            if p.exists() {
                p
            } else {
                panic!("fake-sidecar binary not found at {:?} or {:?}", bin_path, p);
            }
        } else {
            panic!("fake-sidecar binary not found at {:?}", bin_path);
        }
    }

    fn harness_supervisor_path() -> PathBuf {
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let manifest_bin = manifest_dir
            .join("target")
            .join("debug")
            .join("harness-supervisor.exe");
        if manifest_bin.exists() {
            return manifest_bin;
        }

        let current_exe = std::env::current_exe().expect("current exe");
        let mut curr = current_exe.parent();
        while let Some(dir) = curr {
            if dir.file_name().is_some_and(|n| n == "debug") {
                let p = dir.join("harness-supervisor.exe");
                if p.exists() {
                    return p;
                }
            }
            curr = dir.parent();
        }

        panic!(
            "harness-supervisor binary not found at {:?}. Build it with `cargo build -p harness-supervisor`.",
            manifest_bin
        );
    }

    #[cfg(windows)]
    fn is_pid_alive(pid: u32) -> bool {
        use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };

        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return false;
            }
            let mut exit_code: u32 = 0;
            let res = GetExitCodeProcess(handle, &mut exit_code);
            CloseHandle(handle);
            res != 0 && exit_code == STILL_ACTIVE as u32
        }
    }

    fn fake_spec(bin: &Path, args: impl IntoIterator<Item = impl Into<String>>) -> SidecarSpec {
        let ws_root =
            std::env::temp_dir().join(format!("klypwise-sidecar-test-{}", std::process::id()));
        create_component_spec("fake-sidecar", bin, args, &ws_root).expect("fake_sidecar SidecarEnv")
    }

    #[tokio::test]
    async fn test_normal_exit() {
        let bin = fake_sidecar_path();
        let spec = fake_spec(&bin, ["--mode", "normal"]);
        let supervisor = SidecarSupervisor::new();
        let res = supervisor
            .run_to_completion(&spec, None)
            .await
            .expect("run normal");
        assert_eq!(res.exit_code, 0);
        assert!(
            String::from_utf8_lossy(&res.stdout).contains("hello"),
            "got stdout: {:?}",
            String::from_utf8_lossy(&res.stdout)
        );
    }

    #[tokio::test]
    async fn test_nonzero_exit_code() {
        let bin = fake_sidecar_path();
        let spec = fake_spec(&bin, ["--mode", "exit-code", "42"]);
        let supervisor = SidecarSupervisor::new();
        let err = supervisor
            .run_to_completion(&spec, None)
            .await
            .expect_err("should fail");
        match err {
            SidecarError::ExecutionFailed { exit_code, .. } => {
                assert_eq!(exit_code, Some(42));
            }
            other => panic!("expected ExecutionFailed, got: {:?}", other),
        }
    }

    #[tokio::test]
    async fn test_progress_streaming_with_carriage_return() {
        let bin = fake_sidecar_path();
        let spec = fake_spec(&bin, ["--mode", "progress"]);
        let supervisor = SidecarSupervisor::new();

        let line_count = Arc::new(AtomicUsize::new(0));
        let count_clone = Arc::clone(&line_count);

        let res = supervisor
            .spawn_streaming(
                &spec,
                move |_line| {
                    count_clone.fetch_add(1, Ordering::SeqCst);
                },
                None,
            )
            .await
            .expect("stream progress");

        assert_eq!(res.exit_code, 0);
        // fake-sidecar emits 11 progress lines (0% to 100%) + "done"
        assert!(
            line_count.load(Ordering::SeqCst) >= 11,
            "expected >= 11 lines streamed, got: {}",
            line_count.load(Ordering::SeqCst)
        );
    }

    #[tokio::test]
    async fn test_timeout_kills_process() {
        let bin = fake_sidecar_path();
        let spec =
            fake_spec(&bin, ["--mode", "sleep", "10000"]).timeout(Duration::from_millis(300));
        let supervisor = SidecarSupervisor::new();

        let start = std::time::Instant::now();
        let err = supervisor
            .run_to_completion(&spec, None)
            .await
            .expect_err("should time out");

        let elapsed = start.elapsed();
        assert!(
            elapsed < Duration::from_millis(3000),
            "timeout should trigger quickly, elapsed: {:?}",
            elapsed
        );
        match err {
            SidecarError::Timeout(d) => {
                assert_eq!(d, Duration::from_millis(300));
            }
            other => panic!("expected Timeout, got: {:?}", other),
        }
    }

    #[tokio::test]
    async fn test_cancellation_kills_process() {
        let bin = fake_sidecar_path();
        let spec = fake_spec(&bin, ["--mode", "sleep", "10000"]);
        let supervisor = SidecarSupervisor::new();

        let token = CancellationToken::new();
        let token_clone = token.clone();

        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            token_clone.cancel();
        });

        let err = supervisor
            .run_to_completion(&spec, Some(&token))
            .await
            .expect_err("should be cancelled");

        match err {
            SidecarError::Cancelled => {}
            other => panic!("expected Cancelled, got: {:?}", other),
        }
    }

    #[tokio::test]
    async fn test_flood_output_is_capped() {
        let bin = fake_sidecar_path();
        // Set limit to 64 KB for fast test
        let spec = fake_spec(&bin, ["--mode", "flood"]).max_total_bytes(64 * 1024);
        let supervisor = SidecarSupervisor::new();

        let res = supervisor
            .run_to_completion(&spec, None)
            .await
            .expect("should terminate on cap");

        assert!(res.truncated, "result should be marked truncated");
        assert!(
            res.total_stdout_bytes >= 64 * 1024,
            "total stdout bytes: {}",
            res.total_stdout_bytes
        );
    }

    #[tokio::test]
    async fn test_invalid_utf8_handled_lossily() {
        let bin = fake_sidecar_path();
        let spec = fake_spec(&bin, ["--mode", "invalid-utf8"]);
        let supervisor = SidecarSupervisor::new();

        let res = supervisor
            .run_to_completion(&spec, None)
            .await
            .expect("should handle invalid utf8 without error");

        assert_eq!(res.exit_code, 0);
        // Lines should contain replacement characters without panic
        assert!(!res.stdout_lines.is_empty());
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn test_grandchild_killed_via_job_object() {
        let bin = fake_sidecar_path();
        let spec = fake_spec(&bin, ["--mode", "grandchild"]);
        let supervisor = SidecarSupervisor::new();

        let res = supervisor
            .run_to_completion(&spec, None)
            .await
            .expect("run grandchild mode");

        // stdout has "grandchild pid: 12345"
        let stdout_str = String::from_utf8_lossy(&res.stdout);
        let pid_line = stdout_str
            .lines()
            .find(|l| l.contains("grandchild pid:"))
            .expect("must output grandchild pid");

        let pid: u32 = pid_line
            .split(':')
            .nth(1)
            .expect("pid value")
            .trim()
            .parse()
            .expect("valid pid");

        assert!(pid > 0, "valid process ID");

        // The supervisor has finished, which dropped the JobObject with KILL_ON_JOB_CLOSE.
        // Wait up to 2 seconds for OS process cleanup of the grandchild.
        let mut dead = false;
        for _ in 0..20 {
            if !is_pid_alive(pid) {
                dead = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }

        assert!(
            dead,
            "grandchild process with PID {} should be dead after JobObject was dropped",
            pid
        );
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn test_abrupt_app_kill_terminates_job_tree() {
        use std::io::BufRead;
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::Threading::TerminateProcess;

        let fake_bin = fake_sidecar_path();
        let harness_bin = harness_supervisor_path();

        let mut harness = std::process::Command::new(&harness_bin)
            .arg(&fake_bin)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn harness-supervisor");

        let out = harness.stdout.take().expect("take harness stdout");
        let mut reader = std::io::BufReader::new(out);
        let mut line = String::new();
        reader
            .read_line(&mut line)
            .expect("read harness ready line");

        let parts: Vec<&str> = line.split_whitespace().collect();
        assert_eq!(
            parts.first(),
            Some(&"TREE_READY"),
            "expected TREE_READY line, got: {}",
            line
        );

        let child_pid: u32 = parts[1]
            .split('=')
            .nth(1)
            .expect("child pid")
            .parse()
            .expect("parse child pid");
        let grandchild_pid: u32 = parts[2]
            .split('=')
            .nth(1)
            .expect("grandchild pid")
            .parse()
            .expect("parse grandchild pid");

        assert!(child_pid > 0);
        assert!(grandchild_pid > 0);

        // Verify both child and grandchild are alive
        assert!(
            is_pid_alive(child_pid),
            "child PID {} must be running initially",
            child_pid
        );
        assert!(
            is_pid_alive(grandchild_pid),
            "grandchild PID {} must be running initially",
            grandchild_pid
        );

        // Abruptly terminate the harness supervisor process via Win32 TerminateProcess
        unsafe {
            let res = TerminateProcess(harness.as_raw_handle() as _, 99);
            assert_ne!(res, 0, "TerminateProcess on harness must succeed");
        }

        // Wait up to 3 seconds for OS process cleanup of child and grandchild
        let mut child_dead = false;
        let mut grandchild_dead = false;
        for _ in 0..30 {
            if !child_dead && !is_pid_alive(child_pid) {
                child_dead = true;
            }
            if !grandchild_dead && !is_pid_alive(grandchild_pid) {
                grandchild_dead = true;
            }
            if child_dead && grandchild_dead {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }

        assert!(
            child_dead,
            "child process with PID {} must be dead after supervisor abrupt exit",
            child_pid
        );
        assert!(
            grandchild_dead,
            "grandchild process with PID {} must be dead after supervisor abrupt exit",
            grandchild_pid
        );
    }

    #[tokio::test]
    async fn test_sidecar_rejects_relative_binary_path() {
        let spec = SidecarSpec::new("relative/fake-sidecar.exe", ["--mode", "normal"]);
        let supervisor = SidecarSupervisor::new();
        let res = supervisor.run_to_completion(&spec, None).await;
        assert!(res.is_err());
        match res.unwrap_err() {
            SidecarError::PathNotAbsolute(p) => {
                assert_eq!(p, PathBuf::from("relative/fake-sidecar.exe"));
            }
            other => panic!("expected PathNotAbsolute, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn test_sidecar_sanitized_environment_and_path() {
        let bin = fake_sidecar_path();
        let spec = fake_spec(&bin, ["--mode", "env"]).env("CUSTOM_VAR", "TEST_VAL_123");
        let supervisor = SidecarSupervisor::new();
        let res = supervisor
            .run_to_completion(&spec, None)
            .await
            .expect("run env");

        let env_lines = res.stdout_lines;
        let mut found_custom = false;
        let mut path_val = String::new();

        for line in &env_lines {
            if line.starts_with("CUSTOM_VAR=") {
                found_custom = true;
                assert_eq!(line, "CUSTOM_VAR=TEST_VAL_123");
            }
            if let Some(val) = line.strip_prefix("PATH=") {
                path_val = val.to_string();
            }
        }

        assert!(
            found_custom,
            "CUSTOM_VAR must be present in child environment"
        );
        assert!(!path_val.is_empty(), "PATH must be present");

        // Verify PATH contains component directory and System32, and does NOT leak user PATH
        let comp_dir = bin.parent().unwrap().to_string_lossy().to_string();
        assert!(
            path_val.to_lowercase().contains(&comp_dir.to_lowercase()),
            "PATH must contain component dir"
        );
        assert!(
            path_val.to_lowercase().contains("system32"),
            "PATH must contain system32"
        );
        assert!(
            !path_val.to_lowercase().contains(r"\cargo\bin"),
            "User Cargo path must not leak into child PATH"
        );
    }

    #[tokio::test]
    async fn test_supervisor_rejects_missing_temp_and_tmp() {
        let bin = fake_sidecar_path();
        let spec = SidecarSpec::new(&bin, ["--mode", "normal"]);
        let supervisor = SidecarSupervisor::new();
        let err = supervisor
            .run_to_completion(&spec, None)
            .await
            .expect_err("must reject spec missing TEMP/TMP");
        assert!(matches!(err, SidecarError::MissingTempEnv));
    }

    #[tokio::test]
    async fn test_sidecar_working_directory_isolated() {
        let bin = fake_sidecar_path();
        let temp_ws = std::env::temp_dir().join(format!("test_ws_workdir_{}", std::process::id()));
        let custom_workdir = temp_ws.join("cache").join("temp");
        let _ = std::fs::create_dir_all(&custom_workdir);

        let spec = fake_spec(&bin, ["--mode", "pwd"]).working_dir(&custom_workdir);
        let supervisor = SidecarSupervisor::new();
        let res = supervisor
            .run_to_completion(&spec, None)
            .await
            .expect("run pwd");

        assert_eq!(res.exit_code, 0);
        let output_pwd = res.stdout_lines.first().cloned().unwrap_or_default();
        let expected_canonical = dunce::canonicalize(&custom_workdir)
            .unwrap()
            .to_string_lossy()
            .to_string();
        assert!(
            output_pwd.eq_ignore_ascii_case(&custom_workdir.to_string_lossy())
                || output_pwd.eq_ignore_ascii_case(&expected_canonical),
            "Expected workdir {:?}, got {:?}",
            custom_workdir,
            output_pwd
        );

        let _ = std::fs::remove_dir_all(&temp_ws);
    }

    #[test]
    fn test_create_yt_dlp_spec_sets_workspace_cache_and_temp() {
        let test_root = std::env::temp_dir().join(format!("test_yt_spec_{}", std::process::id()));
        let bin = fake_sidecar_path();

        let spec = create_yt_dlp_spec(&bin, ["--version"], &test_root);

        assert!(spec.working_dir.is_some());
        assert_eq!(
            spec.working_dir.unwrap(),
            test_root.join("cache").join("temp").join("yt-dlp")
        );

        assert!(spec.args.contains(&"--ignore-config".to_string()));
        assert!(spec.args.contains(&"--cache-dir".to_string()));
        assert!(spec.args.contains(
            &test_root
                .join("cache")
                .join("yt-dlp")
                .to_string_lossy()
                .to_string()
        ));
        assert!(spec.args.contains(&"--version".to_string()));

        let env_map: std::collections::HashMap<_, _> = spec.env.into_iter().collect();
        for key in [
            "TEMP",
            "TMP",
            "USERPROFILE",
            "HOME",
            "APPDATA",
            "LOCALAPPDATA",
            "XDG_CACHE_HOME",
            "XDG_CONFIG_HOME",
        ] {
            let val = env_map
                .get(key)
                .unwrap_or_else(|| panic!("missing env key {}", key));
            assert!(
                std::path::Path::new(val).is_dir(),
                "directory for {} must exist before spawn: {}",
                key,
                val
            );
        }

        // Other components also receive an existing per-component TEMP/TMP inside DataRoot.
        let ff_env = SidecarEnv::for_component("ffmpeg", &test_root);
        let ff_spec = SidecarSpec::new(&bin, ["-version"])
            .with_component_env(&ff_env)
            .expect("ffmpeg sidecar env");
        let ff_map: std::collections::HashMap<_, _> = ff_spec.env.into_iter().collect();
        assert_eq!(
            ff_map.get("TEMP").map(String::as_str),
            Some(
                test_root
                    .join("cache")
                    .join("temp")
                    .join("ffmpeg")
                    .to_string_lossy()
                    .as_ref()
            )
        );
        assert_eq!(ff_map.get("TEMP"), ff_map.get("TMP"));
        assert!(!ff_map.contains_key("USERPROFILE"));

        let _ = std::fs::remove_dir_all(&test_root);
    }
}
