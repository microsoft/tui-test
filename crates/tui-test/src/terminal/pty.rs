//! PTY spawning and control via `portable-pty`.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use portable_pty::{native_pty_system, Child, CommandBuilder, ExitStatus, MasterPty, PtySize};

use crate::api::TuiTestError;
use crate::shell::Launch;

pub struct Pty {
    master: Mutex<Option<Box<dyn MasterPty + Send>>>,
    writer: Mutex<Option<Box<dyn Write + Send>>>,
    // Process control must never wait for a blocked input write.
    child: Mutex<Box<dyn Child + Send + Sync>>,
    closed: Arc<AtomicBool>,
}

#[cfg(unix)]
struct CancellableReader {
    reader: Box<dyn Read + Send>,
    readiness: std::os::fd::OwnedFd,
    closed: Arc<AtomicBool>,
    shutdown_started: Option<std::time::Instant>,
}

#[cfg(unix)]
impl Read for CancellableReader {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        use std::os::fd::AsRawFd;

        loop {
            if self.closed.load(Ordering::Acquire) {
                let started = self
                    .shutdown_started
                    .get_or_insert_with(std::time::Instant::now);
                // Drain final output, but a descendant holding or continuously
                // writing the slave must not keep teardown alive indefinitely.
                if started.elapsed() >= Duration::from_millis(250) {
                    return Ok(0);
                }
            }
            match self.reader.read(buffer) {
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    let mut readiness = libc::pollfd {
                        fd: self.readiness.as_raw_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    };
                    // Wake immediately for final output/EOF rather than letting
                    // the process watcher overtake a sleeping reader.
                    let result = unsafe {
                        libc::poll(&mut readiness, 1, crate::config::POLL_DELAY_MS as i32)
                    };
                    if result == -1 {
                        let error = std::io::Error::last_os_error();
                        if error.kind() != std::io::ErrorKind::Interrupted {
                            return Err(error);
                        }
                    }
                }
                result => return result,
            }
        }
    }
}

#[cfg(unix)]
fn nonblocking_master(master: &dyn MasterPty) -> std::io::Result<std::os::fd::OwnedFd> {
    use std::os::fd::BorrowedFd;

    let fd = master.as_raw_fd().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "PTY has no file descriptor",
        )
    })?;
    // The master owns this descriptor. Duplicated readers/writers share its
    // nonblocking flag, allowing both directions to observe shutdown.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags == -1 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } == -1 {
        return Err(std::io::Error::last_os_error());
    }
    // Poll a separately owned duplicate: kill can close the master and the OS
    // can reuse its descriptor while the reader is still draining.
    unsafe { BorrowedFd::borrow_raw(fd) }.try_clone_to_owned()
}

fn child_status(child: &mut dyn Child) -> std::io::Result<Option<ProcessExit>> {
    #[cfg(windows)]
    if let Some(handle) = child.as_raw_handle() {
        use windows_sys::Win32::Foundation::{WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT};
        use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};

        // GetExitCodeProcess alone cannot distinguish STILL_ACTIVE from a real
        // exit code of 259. The child lock keeps its process handle alive here.
        return match unsafe { WaitForSingleObject(handle, 0) } {
            WAIT_OBJECT_0 => {
                let mut code = 0;
                if unsafe { GetExitCodeProcess(handle, &mut code) } == 0 {
                    Err(std::io::Error::last_os_error())
                } else {
                    Ok(Some(ProcessExit {
                        code: code as i32,
                        signal: None,
                    }))
                }
            }
            WAIT_TIMEOUT => Ok(None),
            WAIT_FAILED => Err(std::io::Error::last_os_error()),
            status => Err(std::io::Error::other(format!(
                "unexpected process wait status: {status}"
            ))),
        };
    }
    child.try_wait().map(|status| status.map(Into::into))
}

pub(crate) fn validate_size(cols: u16, rows: u16) -> Result<(), TuiTestError> {
    if cols == 0 || rows == 0 {
        return Err(TuiTestError::usage(
            "terminal columns and rows must be greater than zero",
        ));
    }
    #[cfg(windows)]
    if cols > i16::MAX as u16 || rows > i16::MAX as u16 {
        return Err(TuiTestError::usage(
            "terminal columns and rows must not exceed 32767 on Windows",
        ));
    }
    Ok(())
}

pub(crate) fn validate_cwd(cwd: &Path) -> Result<(), TuiTestError> {
    let metadata = cwd.metadata().map_err(|error| {
        TuiTestError::usage(format!("invalid session cwd {}: {error}", cwd.display()))
    })?;
    if !metadata.is_dir() {
        return Err(TuiTestError::usage(format!(
            "session cwd is not a directory: {}",
            cwd.display()
        )));
    }
    Ok(())
}

pub struct SpawnOptions {
    pub cols: u16,
    pub rows: u16,
    pub cwd: Option<String>,
    pub env: Vec<(String, String)>,
}

pub(crate) fn term_for_env(env: &[(String, String)]) -> &str {
    env.iter()
        .rev()
        .find(|(key, _)| {
            if cfg!(windows) {
                key.eq_ignore_ascii_case("TERM")
            } else {
                key == "TERM"
            }
        })
        .map_or("xterm-256color", |(_, value)| value.as_str())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProcessExit {
    pub(crate) code: i32,
    pub(crate) signal: Option<String>,
}

impl From<ExitStatus> for ProcessExit {
    fn from(status: ExitStatus) -> Self {
        Self {
            code: status.exit_code() as i32,
            signal: status.signal().map(str::to_string),
        }
    }
}

impl Pty {
    /// Spawn a program in a fresh PTY, returning the controller and a reader
    /// for its output.
    pub fn spawn(
        target: &str,
        args: &[String],
        opts: &SpawnOptions,
    ) -> anyhow::Result<(Pty, Box<dyn Read + Send>)> {
        Self::spawn_with_cwd(target, args, opts, opts.cwd.as_deref().map(Path::new))
    }

    pub(crate) fn spawn_with_cwd(
        target: &str,
        args: &[String],
        opts: &SpawnOptions,
        cwd: Option<&Path>,
    ) -> anyhow::Result<(Pty, Box<dyn Read + Send>)> {
        validate_size(opts.cols, opts.rows)?;
        if let Some(cwd) = cwd {
            validate_cwd(cwd)?;
        }
        #[cfg(windows)]
        super::conpty::initialize()?;
        let pty_system = native_pty_system();
        let pair = pty_system.openpty(PtySize {
            rows: opts.rows,
            cols: opts.cols,
            pixel_width: 0,
            pixel_height: 0,
        })?;
        #[cfg(unix)]
        let readiness = nonblocking_master(pair.master.as_ref())?;

        let mut cmd = CommandBuilder::new(target);
        for arg in args {
            cmd.arg(arg);
        }
        for (k, v) in std::env::vars() {
            cmd.env(k, v);
        }
        cmd.env("TERM", term_for_env(&opts.env));
        for (k, v) in &opts.env {
            cmd.env(k, v);
        }
        if let Some(cwd) = cwd {
            cmd.cwd(cwd);
        } else if let Ok(cwd) = std::env::current_dir() {
            cmd.cwd(cwd);
        }

        let child = pair.slave.spawn_command(cmd)?;
        drop(pair.slave);

        let reader = pair.master.try_clone_reader()?;
        let writer = pair.master.take_writer()?;
        let closed = Arc::new(AtomicBool::new(false));
        #[cfg(unix)]
        let reader = Box::new(CancellableReader {
            reader,
            readiness,
            closed: closed.clone(),
            shutdown_started: None,
        });

        Ok((
            Pty {
                master: Mutex::new(Some(pair.master)),
                writer: Mutex::new(Some(writer)),
                child: Mutex::new(child),
                closed,
            },
            reader,
        ))
    }

    /// Spawn a shell using its computed launch configuration.
    pub fn spawn_launch(
        launch: &Launch,
        cols: u16,
        rows: u16,
        cwd: Option<String>,
    ) -> anyhow::Result<(Pty, Box<dyn Read + Send>)> {
        Self::spawn_launch_with_cwd(launch, cols, rows, cwd.map(PathBuf::from))
    }

    pub(crate) fn spawn_launch_with_cwd(
        launch: &Launch,
        cols: u16,
        rows: u16,
        cwd: Option<PathBuf>,
    ) -> anyhow::Result<(Pty, Box<dyn Read + Send>)> {
        let opts = SpawnOptions {
            cols,
            rows,
            cwd: None,
            env: launch.env.clone(),
        };
        Self::spawn_with_cwd(&launch.target, &launch.args, &opts, cwd.as_deref())
    }

    #[cfg(test)]
    pub(crate) fn replace_test_writer(
        &self,
        writer: Box<dyn Write + Send>,
    ) -> Option<Box<dyn Write + Send>> {
        self.writer.lock().unwrap().replace(writer)
    }

    pub fn write(&self, mut data: &[u8]) -> std::io::Result<()> {
        let mut guard = self
            .writer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let writer = guard
            .as_mut()
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::BrokenPipe, "PTY is closed"))?;
        while !data.is_empty() {
            if self.closed.load(Ordering::Acquire) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "PTY is closed",
                ));
            }
            match writer.write(data) {
                Ok(0) => return Err(std::io::ErrorKind::WriteZero.into()),
                Ok(written) => data = &data[written..],
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(crate::config::POLL_DELAY_MS));
                }
                Err(error) => return Err(error),
            }
        }
        writer.flush()
    }

    pub fn resize(&self, cols: u16, rows: u16) -> anyhow::Result<()> {
        validate_size(cols, rows)?;
        let guard = self
            .master
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let master = guard
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("PTY is closed"))?;
        master.resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })?;
        Ok(())
    }

    pub fn pid(&self) -> Option<u32> {
        self.child
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .process_id()
    }

    pub fn kill(&self) {
        self.closed.store(true, Ordering::Release);
        {
            let mut child = self
                .child
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !matches!(child_status(child.as_mut()), Ok(Some(_))) {
                let _ = child.kill();
            }
        }
        // ConPTY can keep a full input pipe open after its child exits. Release
        // the master before waiting for a writer to finish or take its lock.
        let master = self
            .master
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        drop(master);
    }

    pub fn close(&self) {
        self.kill();
        self.writer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
    }

    /// Send a named signal. Cross-platform support is limited: INT delivers a
    /// Ctrl-C to the foreground app; TERM/KILL terminate the child.
    pub fn signal(&self, name: &str) -> anyhow::Result<()> {
        let upper = name.trim_start_matches("SIG").to_uppercase();
        match upper.as_str() {
            "INT" => self.write(b"\x03")?,
            "TERM" | "KILL" | "QUIT" => self.kill(),
            other => anyhow::bail!("unsupported signal: {other}"),
        }
        Ok(())
    }

    /// Return the process status if the child has exited.
    pub(crate) fn try_wait(&self) -> std::io::Result<Option<ProcessExit>> {
        let mut child = self
            .child
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        child_status(child.as_mut())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use portable_pty::ChildKiller;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{mpsc, Arc};
    use std::time::Duration;

    #[derive(Debug, Clone)]
    struct TestChild(Arc<AtomicBool>);

    impl ChildKiller for TestChild {
        fn kill(&mut self) -> std::io::Result<()> {
            self.0.store(true, Ordering::Release);
            Ok(())
        }

        fn clone_killer(&self) -> Box<dyn ChildKiller + Send + Sync> {
            Box::new(self.clone())
        }
    }

    impl Child for TestChild {
        fn try_wait(&mut self) -> std::io::Result<Option<ExitStatus>> {
            Ok(self
                .0
                .load(Ordering::Acquire)
                .then(|| ExitStatus::with_exit_code(1)))
        }

        fn wait(&mut self) -> std::io::Result<ExitStatus> {
            self.try_wait()?.ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::WouldBlock, "test child is running")
            })
        }

        fn process_id(&self) -> Option<u32> {
            None
        }

        #[cfg(windows)]
        fn as_raw_handle(&self) -> Option<std::os::windows::io::RawHandle> {
            None
        }
    }

    struct BlockingWriter {
        entered: mpsc::Sender<()>,
        release: mpsc::Receiver<()>,
    }

    impl Write for BlockingWriter {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            self.entered.send(()).unwrap();
            let _ = self.release.recv_timeout(Duration::from_secs(5));
            Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "test write released",
            ))
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn process_control_does_not_wait_for_a_blocked_pty_write() {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let pty = Arc::new(Pty {
            master: Mutex::new(None),
            writer: Mutex::new(Some(Box::new(BlockingWriter {
                entered: entered_tx,
                release: release_rx,
            }))),
            child: Mutex::new(Box::new(TestChild(Arc::new(AtomicBool::new(false))))),
            closed: Arc::new(AtomicBool::new(false)),
        });
        let writer_pty = pty.clone();
        let writer = std::thread::spawn(move || writer_pty.write(b"blocked input"));
        entered_rx.recv_timeout(Duration::from_secs(1)).unwrap();

        let control_pty = pty.clone();
        let (finished_tx, finished_rx) = mpsc::channel();
        let controller = std::thread::spawn(move || {
            assert_eq!(control_pty.try_wait().unwrap(), None);
            control_pty.signal("KILL").unwrap();
            finished_tx.send(control_pty.try_wait().unwrap()).unwrap();
        });
        let status = finished_rx.recv_timeout(Duration::from_secs(1));
        let _ = release_tx.send(());
        assert!(writer.join().unwrap().is_err());
        controller.join().unwrap();
        assert_eq!(
            status.expect("process status and kill must not acquire the writer lock"),
            Some(ProcessExit {
                code: 1,
                signal: None,
            })
        );
        pty.close();
    }

    /// One scripted `Write` step for the writer-injection tests below.
    #[derive(Debug, Clone, Copy)]
    enum ScriptStep {
        /// Fail once with `Interrupted`; `Pty::write` must retry.
        Interrupted,
        /// Accept at most `n` bytes (`n > 0`); `Pty::write` must loop until
        /// the full slice is accepted.
        Short(usize),
        /// Fail once with `WouldBlock`; `Pty::write` must wait and retry.
        WouldBlock,
        /// Report `Ok(0)`; `Pty::write` must surface `WriteZero`.
        WriteZero,
        /// Fail with a fatal error; `Pty::write` must propagate it.
        Fatal,
    }

    #[derive(Debug, Default)]
    struct ScriptLog {
        accepted: Vec<u8>,
        calls: usize,
        interrupted: usize,
        short: usize,
        would_block: usize,
        write_zero: usize,
        fatal: usize,
    }

    struct ScriptWriter {
        steps: std::collections::VecDeque<ScriptStep>,
        log: Arc<Mutex<ScriptLog>>,
    }

    impl Write for ScriptWriter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            let mut log = self.log.lock().unwrap();
            log.calls += 1;
            match self.steps.pop_front() {
                None => {
                    log.accepted.extend_from_slice(bytes);
                    Ok(bytes.len())
                }
                Some(ScriptStep::Interrupted) => {
                    log.interrupted += 1;
                    Err(std::io::Error::new(
                        std::io::ErrorKind::Interrupted,
                        "scripted interrupt",
                    ))
                }
                Some(ScriptStep::Short(n)) => {
                    assert!(n > 0, "scripted short writes must be positive");
                    log.short += 1;
                    let take = n.min(bytes.len());
                    log.accepted.extend_from_slice(&bytes[..take]);
                    Ok(take)
                }
                Some(ScriptStep::WouldBlock) => {
                    log.would_block += 1;
                    Err(std::io::Error::new(
                        std::io::ErrorKind::WouldBlock,
                        "scripted would-block",
                    ))
                }
                Some(ScriptStep::WriteZero) => {
                    log.write_zero += 1;
                    Ok(0)
                }
                Some(ScriptStep::Fatal) => {
                    log.fatal += 1;
                    Err(std::io::Error::new(
                        std::io::ErrorKind::BrokenPipe,
                        "scripted fatal write error",
                    ))
                }
            }
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Build a `Pty` whose writer comes from the test writer-injection
    /// facility, returning the shared script log for post-call assertions.
    fn scripted_pty(steps: &[ScriptStep]) -> (Pty, Arc<Mutex<ScriptLog>>) {
        let log = Arc::new(Mutex::new(ScriptLog::default()));
        let pty = Pty {
            master: Mutex::new(None),
            writer: Mutex::new(None),
            child: Mutex::new(Box::new(TestChild(Arc::new(AtomicBool::new(false))))),
            closed: Arc::new(AtomicBool::new(false)),
        };
        pty.replace_test_writer(Box::new(ScriptWriter {
            steps: steps.iter().copied().collect(),
            log: log.clone(),
        }));
        (pty, log)
    }

    #[test]
    fn pty_write_retries_interrupted_writes() {
        let (pty, log) = scripted_pty(&[ScriptStep::Interrupted, ScriptStep::Interrupted]);
        pty.write(b"interrupted").unwrap();
        let log = log.lock().unwrap();
        assert_eq!(log.interrupted, 2, "both interrupts must be retried");
        assert_eq!(log.calls, 3);
        assert_eq!(log.accepted, b"interrupted");
    }

    #[test]
    fn pty_write_loops_over_short_writes() {
        let input = b"short writes loop";
        let (pty, log) = scripted_pty(&[ScriptStep::Short(2), ScriptStep::Short(1)]);
        pty.write(input).unwrap();
        let log = log.lock().unwrap();
        assert_eq!(log.short, 2, "both short writes must be looped over");
        assert_eq!(log.calls, 3);
        assert_eq!(log.accepted, input);
    }

    #[test]
    fn pty_write_waits_out_would_block() {
        let (pty, log) = scripted_pty(&[ScriptStep::WouldBlock, ScriptStep::WouldBlock]);
        pty.write(b"would block").unwrap();
        let log = log.lock().unwrap();
        assert_eq!(log.would_block, 2, "both would-blocks must be waited out");
        assert_eq!(log.calls, 3);
        assert_eq!(log.accepted, b"would block");
    }

    #[test]
    fn pty_write_zero_reports_an_error() {
        let (pty, log) = scripted_pty(&[ScriptStep::Short(2), ScriptStep::WriteZero]);
        let error = pty.write(b"write zero").unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::WriteZero);
        let log = log.lock().unwrap();
        assert_eq!(log.write_zero, 1, "the zero write must run");
        assert_eq!(log.accepted, b"wr");
    }

    #[test]
    fn pty_write_propagates_fatal_errors() {
        let (pty, log) = scripted_pty(&[ScriptStep::Short(2), ScriptStep::Fatal]);
        let error = pty.write(b"fatal error").unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe);
        assert_eq!(error.to_string(), "scripted fatal write error");
        let log = log.lock().unwrap();
        assert_eq!(log.fatal, 1, "the fatal error must run");
        assert_eq!(log.accepted, b"fa");
    }

    #[test]
    fn unread_input_fixture() {
        if std::env::var_os("TUI_TEST_UNREAD_PTY_FIXTURE").is_none() {
            return;
        }
        #[cfg(windows)]
        unsafe {
            #[link(name = "kernel32")]
            extern "system" {
                fn GetStdHandle(which: u32) -> *mut std::ffi::c_void;
                fn SetConsoleMode(handle: *mut std::ffi::c_void, mode: u32) -> i32;
            }
            assert_ne!(SetConsoleMode(GetStdHandle(-10i32 as u32), 0), 0);
        }
        #[cfg(unix)]
        assert!(std::process::Command::new("stty")
            .args(["raw", "-echo"])
            .status()
            .unwrap()
            .success());
        let mut stdout = std::io::stdout();
        stdout.write_all(b"unread-input-ready\r\n").unwrap();
        stdout.flush().unwrap();
        std::thread::sleep(Duration::from_secs(15));
    }

    #[test]
    fn killing_a_native_child_unblocks_a_full_input_pipe() {
        let executable = std::env::current_exe().unwrap();
        let (pty, mut reader) = Pty::spawn(
            executable.to_str().unwrap(),
            &[
                "--exact".into(),
                "terminal::pty::tests::unread_input_fixture".into(),
                "--nocapture".into(),
            ],
            &SpawnOptions {
                cols: 80,
                rows: 24,
                cwd: None,
                env: vec![("TUI_TEST_UNREAD_PTY_FIXTURE".into(), "1".into())],
            },
        )
        .unwrap();
        let pty = Arc::new(pty);
        let (ready_tx, ready_rx) = mpsc::channel();
        let reader_pty = pty.clone();
        let reader_thread = std::thread::spawn(move || {
            use crate::terminal::emu::Emulator;

            let mut emulator = crate::terminal::alacritty::AlacrittyEmu::new(
                80,
                24,
                &crate::profile::Profile::default(),
            );
            let mut output = Vec::new();
            let mut buffer = [0; 8192];
            while let Ok(count) = reader.read(&mut buffer) {
                if count == 0 {
                    break;
                }
                emulator.process(&buffer[..count]);
                let replies = emulator.take_pending_writes();
                if !replies.is_empty() {
                    let _ = reader_pty.write(&replies);
                }
                output.extend_from_slice(&buffer[..count]);
                if output
                    .windows(b"unread-input-ready".len())
                    .any(|bytes| bytes == b"unread-input-ready")
                {
                    let _ = ready_tx.send(());
                    output.clear();
                }
            }
            output
        });
        let ready = ready_rx.recv_timeout(Duration::from_secs(5));
        if let Err(error) = ready {
            pty.close();
            let output = reader_thread.join().unwrap();
            panic!(
                "native fixture did not initialize: {error}; output={:?}",
                String::from_utf8_lossy(&output)
            );
        }
        let writing = pty.clone();
        let (finished_tx, finished_rx) = mpsc::channel();
        let writer_thread = std::thread::spawn(move || {
            let result = writing.write(&vec![b'x'; 8 * 1024 * 1024]);
            let _ = finished_tx.send(result);
        });
        std::thread::sleep(Duration::from_millis(100));
        let blocked = matches!(finished_rx.try_recv(), Err(mpsc::TryRecvError::Empty));
        let started = std::time::Instant::now();
        pty.kill();
        let finished = finished_rx.recv_timeout(Duration::from_secs(2));
        let elapsed = started.elapsed();
        pty.close();
        writer_thread.join().unwrap();
        reader_thread.join().unwrap();
        assert!(blocked, "fixture failed to fill the PTY input pipe");
        assert!(
            elapsed < Duration::from_secs(2),
            "kill waited for PTY input"
        );
        assert!(finished.expect("kill did not unblock PTY input").is_err());
    }

    #[test]
    fn invalid_sizes_are_usage_errors() {
        for (cols, rows) in [(0, 1), (1, 0), (0, 0)] {
            assert_eq!(
                validate_size(cols, rows).unwrap_err().kind,
                crate::api::ErrorKind::Usage
            );
        }
        assert!(validate_size(1, 1).is_ok());
        #[cfg(windows)]
        for (cols, rows) in [(32768, 1), (1, 32768), (u16::MAX, u16::MAX)] {
            assert_eq!(
                validate_size(cols, rows).unwrap_err().kind,
                crate::api::ErrorKind::Usage
            );
        }
    }

    #[test]
    fn process_exit_preserves_exit_code() {
        assert_eq!(
            ProcessExit::from(ExitStatus::with_exit_code(7)),
            ProcessExit {
                code: 7,
                signal: None,
            }
        );
    }

    #[test]
    fn process_exit_preserves_signal_and_fallback_code() {
        assert_eq!(
            ProcessExit::from(ExitStatus::with_signal("Terminated")),
            ProcessExit {
                code: 1,
                signal: Some("Terminated".to_string()),
            }
        );
    }
}
