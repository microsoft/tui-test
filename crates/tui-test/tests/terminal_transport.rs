use std::io::{BufRead, Write};
use std::time::{Duration, Instant};

use tui_test::{
    Backend, CellPixelSize, ErrorKind, OpenOptions, Operation, OperationResult, QueryResponse,
    RawOutput, RunOptions, Session, TerminalOptions,
};

const FIXTURE: &str = "TUI_TEST_TRANSPORT_FIXTURE";
// ConPTY emits a primary DA request of its own before the child starts.
const SECONDARY_DA: &str = "\x1b[>c";
const INPUT_END: char = if cfg!(windows) { '\r' } else { '\n' };
const RAW_LIMIT: usize = 128;
const QUERIES: &[&str] = &[
    "\x1b[?u",
    SECONDARY_DA,
    "\x1b[16t",
    "\x1b[14t",
    "\x1b]10;?\x07",
    "\x1b]11;?\x1b\\",
];

fn emit(bytes: &[u8]) {
    let mut stdout = std::io::stdout().lock();
    stdout.write_all(bytes).unwrap();
    stdout.flush().unwrap();
}

fn read_input(input: &mut impl BufRead) -> String {
    let mut line = Vec::new();
    input.read_until(INPUT_END as u8, &mut line).unwrap();
    String::from_utf8(line).unwrap()
}

#[cfg(unix)]
fn configure_console() {
    use std::os::fd::AsRawFd;

    let fd = std::io::stdin().as_raw_fd();
    let mut mode = std::mem::MaybeUninit::<libc::termios>::uninit();
    // Echo can insert reply text between fragments of a terminal query.
    unsafe {
        assert_eq!(libc::tcgetattr(fd, mode.as_mut_ptr()), 0);
        let mut mode = mode.assume_init();
        mode.c_lflag &= !(libc::ECHO | libc::ECHONL);
        assert_eq!(libc::tcsetattr(fd, libc::TCSANOW, &mode), 0);
    }
}

#[cfg(windows)]
fn configure_console() {
    use windows_sys::Win32::System::Console::{
        GetStdHandle, SetConsoleMode, DISABLE_NEWLINE_AUTO_RETURN, ENABLE_PROCESSED_OUTPUT,
        ENABLE_VIRTUAL_TERMINAL_INPUT, ENABLE_VIRTUAL_TERMINAL_PROCESSING,
        ENABLE_WRAP_AT_EOL_OUTPUT, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };

    // Line mode edits terminal replies and treats CR, not LF, as Enter.
    unsafe {
        assert_ne!(
            SetConsoleMode(
                GetStdHandle(STD_INPUT_HANDLE),
                ENABLE_VIRTUAL_TERMINAL_INPUT
            ),
            0
        );
        assert_ne!(
            SetConsoleMode(
                GetStdHandle(STD_OUTPUT_HANDLE),
                ENABLE_PROCESSED_OUTPUT
                    | ENABLE_WRAP_AT_EOL_OUTPUT
                    | ENABLE_VIRTUAL_TERMINAL_PROCESSING
                    | DISABLE_NEWLINE_AUTO_RETURN,
            ),
            0
        );
    }
}

#[test]
fn child_fixture() {
    let Ok(mode) = std::env::var(FIXTURE) else {
        return;
    };
    configure_console();
    let mut input = std::io::stdin().lock();
    if mode == "queries" {
        emit(b"before");
        // A flush boundary can split any literal query. Unit tests force each split.
        for query in QUERIES {
            let bytes = query.as_bytes();
            emit(&bytes[..2]);
            emit(&bytes[2..]);
        }
        emit(b"after");
        for index in 0..QUERIES.len() {
            assert_eq!(read_input(&mut input), format!("reply-{index}{INPUT_END}"));
        }
        emit(QUERIES[0].as_bytes());
        emit(b"\r\nmanual-ready\r\n");
        assert_eq!(read_input(&mut input), format!("manual{INPUT_END}"));
        emit(QUERIES[0].as_bytes());
        emit(b"\r\nrepeat-ready\r\n");
        assert_eq!(read_input(&mut input), format!("manual-again{INPUT_END}"));
        emit(b"\r\ntransport-confirmed\r\n");
    } else if mode == "sync" {
        emit(b"committed\x1b[?2026hpartial-frame");
        read_input(&mut input);
        emit(b"\x1b[?2026l\r\nframe-confirmed\r\n");
    } else if mode == "env" {
        assert!(std::env::var_os("PATH").is_none());
        assert_eq!(std::env::var("TERM").unwrap(), "transport-test");
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            let mut size: libc::winsize = unsafe { std::mem::zeroed() };
            assert_eq!(
                unsafe { libc::ioctl(std::io::stdout().as_raw_fd(), libc::TIOCGWINSZ, &mut size) },
                0
            );
            assert_eq!(
                (size.ws_col, size.ws_row, size.ws_xpixel, size.ws_ypixel),
                (20, 4, 160, 64)
            );
            emit(b"spawn-size-confirmed");
            read_input(&mut input);
            assert_eq!(
                unsafe { libc::ioctl(std::io::stdout().as_raw_fd(), libc::TIOCGWINSZ, &mut size) },
                0
            );
            assert_eq!(
                (size.ws_col, size.ws_row, size.ws_xpixel, size.ws_ypixel),
                (30, 5, 240, 80)
            );
        }
        emit(b"\r\nenv-size-confirmed\r\n");
    } else if mode == "raw" {
        emit(&b"padding\r\n".repeat(32));
        #[cfg(unix)]
        emit(b"\xff");
        emit(b"\x1b[31mraw-ready");
        read_input(&mut input);
    } else if mode == "scrollback" {
        emit(b"\r\n");
        for index in 0..12 {
            emit(format!("line{index:02}\r\n").as_bytes());
        }
        emit(b"scrollback-confirmed");
        read_input(&mut input);
    } else if mode == "long-scrollback" {
        emit(&b"x\r\n".repeat(usize::from(u16::MAX) + 2));
        emit(b"history-complete");
        read_input(&mut input);
    } else if mode == "sync-ris" {
        emit(b"\x1b[?2026h\x1bcreset-complete");
        read_input(&mut input);
    } else if mode == "reply-order" {
        emit(format!("\x1b]10;?\x07{SECONDARY_DA}").as_bytes());
        let line = read_input(&mut input);
        emit(
            format!(
                "observed-reply:{}\r\nreply-order-confirmed",
                serde_json::to_string(&line).unwrap()
            )
            .as_bytes(),
        );
    } else if mode == "sync-combined-end" {
        emit(b"\r\nOLD\x1b[?2026hNEW\x1b[?2026;25l");
        read_input(&mut input);
        emit(b"\x1b[?2026l\r\nexact-end-confirmed");
        read_input(&mut input);
    } else {
        panic!("unknown fixture");
    }
}

fn options(backend: Backend, mode: &str) -> RunOptions {
    let defaults = OpenOptions::default();
    RunOptions {
        terminal: TerminalOptions {
            raw_output_limit: 4096,
            ..Default::default()
        },
        backend,
        program: std::env::current_exe()
            .unwrap()
            .to_string_lossy()
            .into_owned(),
        args: vec![
            "--exact".into(),
            "child_fixture".into(),
            "--nocapture".into(),
            "--test-threads=1".into(),
        ],
        cols: 80,
        rows: 24,
        profile: defaults.profile,
        style: defaults.style,
        cwd: None,
        env: vec![(FIXTURE.into(), mode.into())],
        wait_ready: Some(false),
        restart: false,
        timeouts: defaults.timeouts,
        recording: defaults.recording,
    }
}

fn raw(session: &Session, after: u64) -> RawOutput {
    let OperationResult::RawOutput(raw) =
        session.execute(Operation::GetRawOutput { after }).unwrap()
    else {
        panic!("unexpected result")
    };
    raw
}

fn wait_raw(session: &Session, marker: &[u8]) -> RawOutput {
    let start = Instant::now();
    loop {
        let bytes = raw(session, 0);
        if bytes
            .data
            .windows(marker.len())
            .any(|bytes| bytes == marker)
        {
            return bytes;
        }
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "missing raw marker: {marker:?}; output: {:?}",
            String::from_utf8_lossy(&bytes.data)
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn literal_queries_suppression_and_observation_work_on_every_backend() {
    for &backend in Backend::ALL {
        let session = Session::new(format!("queries-{}", backend.as_str()));
        let mut options = options(backend, "queries");
        options.terminal.query_responses = QUERIES
            .iter()
            .enumerate()
            .map(|(index, query)| QueryResponse {
                query: (*query).into(),
                responses: if index == 0 {
                    vec![format!("reply-0{INPUT_END}"), "".into()]
                } else {
                    vec![format!("reply-{index}{INPUT_END}")]
                },
            })
            .collect();
        let original = options.terminal.clone();
        session.run(options.clone()).unwrap();
        let first = wait_raw(&session, b"after");
        assert_eq!(options.terminal, original);
        wait_raw(&session, b"manual-ready");
        session
            .execute(Operation::Write {
                data: format!("manual{INPUT_END}"),
            })
            .unwrap();
        wait_raw(&session, b"repeat-ready");
        session
            .execute(Operation::Write {
                data: format!("manual-again{INPUT_END}"),
            })
            .unwrap();
        wait_raw(&session, b"transport-confirmed");
        let OperationResult::Observation(observation) = session
            .execute(Operation::Observe {
                after: first.end,
                full: true,
            })
            .unwrap()
        else {
            panic!("unexpected result")
        };
        assert_eq!(observation.raw_output.start, first.end);
        assert!(
            observation.state.text.contains("transport-confirmed"),
            "{backend:?}"
        );
        assert_eq!(
            observation.cells.len(),
            observation.state.cols as usize * observation.state.rows as usize
        );
        let full = raw(&session, 0);
        let query_stream = format!("before{}after", QUERIES.join(""));
        assert!(
            full.data
                .windows(query_stream.len())
                .any(|bytes| bytes == query_stream.as_bytes()),
            "{backend:?}"
        );
        assert!(raw(&session, 0).data.starts_with(&full.data));
        assert!(session
            .execute(Operation::GetRawOutput {
                after: full.end + 1
            })
            .is_err());
        session.close().unwrap();
    }
}

#[test]
fn bounded_raw_capture_resets_on_restart_and_reports_loss() {
    for &backend in Backend::ALL {
        let session = Session::new(format!("raw-{}", backend.as_str()));
        let mut run_options = options(backend, "raw");
        run_options.terminal.raw_output_limit = RAW_LIMIT;
        session.run(run_options).unwrap();
        let first = wait_raw(&session, b"raw-ready");
        assert!(first.start > 0);
        assert_eq!(first.data.len(), RAW_LIMIT);
        #[cfg(unix)]
        assert!(first.data.windows(6).any(|bytes| bytes == b"\xff\x1b[31m"));
        session
            .execute(Operation::Restart {
                graceful_timeout_ms: 0,
            })
            .unwrap();
        let second = wait_raw(&session, b"raw-ready");
        assert_eq!(
            (second.start, second.end, &second.data),
            (first.start, first.end, &first.data)
        );
        session.close().unwrap();
        let mut disabled = options(backend, "raw");
        disabled.terminal.raw_output_limit = 0;
        session.run(disabled).unwrap();
        let error = session
            .execute(Operation::GetRawOutput { after: 0 })
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Usage);
        assert!(error.message.contains("disabled"));
        session.close().unwrap();
    }
}

#[test]
fn incomplete_synchronized_frames_are_not_observations() {
    for &backend in Backend::ALL {
        let session = Session::new(format!("sync-{}", backend.as_str()));
        session.run(options(backend, "sync")).unwrap();
        wait_raw(&session, b"partial-frame");
        let error = session
            .execute(Operation::Observe {
                after: 0,
                full: false,
            })
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Usage);
        assert!(error.message.contains("synchronized output"));
        session
            .execute(Operation::Write {
                data: format!("complete{INPUT_END}"),
            })
            .unwrap();
        wait_raw(&session, b"frame-confirmed");
        let OperationResult::Observation(frame) = session
            .execute(Operation::Observe {
                after: 0,
                full: false,
            })
            .unwrap()
        else {
            panic!("unexpected result")
        };
        assert!(frame.state.text.contains("frame-confirmed"), "{backend:?}");
        session.close().unwrap();
    }
}

#[test]
fn environment_removal_and_pixel_dimensions_use_the_pty() {
    for &backend in Backend::ALL {
        let session = Session::new(format!("environment-{}", backend.as_str()));
        let mut options = options(backend, "env");
        options.cols = 20;
        options.rows = 4;
        options.terminal.unset_env = vec!["PATH".into(), "TERM".into()];
        options.env.push(("TERM".into(), "transport-test".into()));
        options.terminal.cell_pixel_size = Some(CellPixelSize {
            width: 8,
            height: 16,
        });
        session.run(options).unwrap();
        #[cfg(unix)]
        {
            wait_raw(&session, b"spawn-size-confirmed");
            session
                .execute(Operation::Resize { cols: 30, rows: 5 })
                .unwrap();
            session
                .execute(Operation::Write {
                    data: "check\n".into(),
                })
                .unwrap();
        }

        wait_raw(&session, b"env-size-confirmed");
        session.close().unwrap();
    }
}

#[test]
fn observation_full_flag_keeps_retained_text_and_cells_together() {
    for &backend in Backend::ALL {
        let session = Session::new(format!("observation-history-{}", backend.as_str()));
        let mut options = options(backend, "scrollback");
        options.cols = 24;
        options.rows = 3;
        session.run(options).unwrap();
        wait_raw(&session, b"scrollback-confirmed");
        let OperationResult::Observation(full) = session
            .execute(Operation::Observe {
                after: 0,
                full: true,
            })
            .unwrap()
        else {
            panic!("unexpected result")
        };
        let OperationResult::Observation(viewport) = session
            .execute(Operation::Observe {
                after: full.raw_output.end,
                full: false,
            })
            .unwrap()
        else {
            panic!("unexpected result")
        };
        assert!(full.state.text.contains("line00"), "{backend:?}");
        assert!(!viewport.state.text.contains("line00"), "{backend:?}");
        assert!(full.cells.len() > viewport.cells.len(), "{backend:?}");
        assert_eq!(viewport.cells.len(), 24 * 3);
        assert!(full.cells.chunks(24).any(|row| row
            .iter()
            .map(|cell| cell.char.as_str())
            .collect::<String>()
            .contains("line00")));
        assert!(viewport.raw_output.data.is_empty());
        session.close().unwrap();
    }
}

#[test]
fn full_observation_rejects_unrepresentable_history_rows() {
    let session = Session::new("observation-history-overflow");
    let mut options = options(Backend::Alacritty, "long-scrollback");
    options.cols = 24;
    options.rows = 3;
    options.profile.scrollback = usize::from(u16::MAX) + 2;
    session.run(options).unwrap();
    let bytes = wait_raw(&session, b"history-complete");
    let error = session
        .execute(Operation::Observe {
            after: bytes.end,
            full: true,
        })
        .map(|_| ())
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Usage);
    assert!(error.message.contains("row coordinates"), "{error}");
    assert!(matches!(
        session.execute(Operation::Observe {
            after: bytes.end,
            full: false,
        }),
        Ok(OperationResult::Observation(frame)) if frame.state.text.contains("history-complete")
    ));
    session.close().unwrap();
}

#[test]
#[cfg(feature = "xtermjs")]
fn terminal_reset_ends_synchronized_output_in_xtermjs() {
    let session = Session::new("observation-reset");
    session.run(options(Backend::Xtermjs, "sync-ris")).unwrap();
    wait_raw(&session, b"reset-complete");
    let OperationResult::Observation(frame) = session
        .execute(Operation::Observe {
            after: 0,
            full: false,
        })
        .unwrap()
    else {
        panic!("unexpected result")
    };
    assert!(frame.state.text.contains("reset-complete"));
    session.close().unwrap();
}

#[test]
fn automatic_and_controlled_replies_keep_query_order() {
    let mut failures = Vec::new();
    for &backend in Backend::ALL {
        let session = Session::new(format!("reply-order-{}", backend.as_str()));
        let mut options = options(backend, "reply-order");
        options.terminal.query_responses = vec![QueryResponse {
            query: SECONDARY_DA.into(),
            responses: vec![format!("DA-SENTINEL{INPUT_END}")],
        }];
        session.run(options).unwrap();
        let bytes = wait_raw(&session, b"reply-order-confirmed");
        let prefix = b"observed-reply:";
        let start = bytes
            .data
            .windows(prefix.len())
            .position(|bytes| bytes == prefix)
            .unwrap()
            + prefix.len();
        let end = bytes.data[start..]
            .iter()
            .position(|byte| *byte == b'\r')
            .unwrap()
            + start;
        let reply: String = serde_json::from_slice(&bytes.data[start..end]).unwrap();
        if !reply.starts_with("\x1b]10;rgb:")
            || !reply.ends_with(&format!("DA-SENTINEL{INPUT_END}"))
        {
            failures.push(format!("{backend:?}: {reply:?}"));
        }
        session.close().unwrap();
    }
    assert!(failures.is_empty(), "reply order changed: {failures:?}");
}

#[test]
fn combined_mode_reset_cannot_publish_an_uncommitted_frame() {
    for &backend in Backend::ALL {
        let session = Session::new(format!("sync-combined-{}", backend.as_str()));
        session.run(options(backend, "sync-combined-end")).unwrap();
        wait_raw(&session, b"\x1b[?2026;25l");
        let observation = session.execute(Operation::Observe {
            after: 0,
            full: false,
        });
        if backend == Backend::Alacritty {
            let error = observation.unwrap_err();
            assert_eq!(error.kind, ErrorKind::Usage);
            assert!(error.message.contains("synchronized output"));
        } else {
            let OperationResult::Observation(frame) = observation.unwrap() else {
                panic!("unexpected result")
            };
            assert!(frame.state.text.contains("NEW"), "{backend:?}");
            assert!(
                frame.cells.iter().any(|cell| cell.char == "N"),
                "{backend:?}"
            );
        }
        session
            .execute(Operation::Write {
                data: format!("complete{INPUT_END}"),
            })
            .unwrap();
        wait_raw(&session, b"exact-end-confirmed");
        let OperationResult::Observation(frame) = session
            .execute(Operation::Observe {
                after: 0,
                full: false,
            })
            .unwrap()
        else {
            panic!("unexpected result")
        };
        assert!(frame.state.text.contains("NEW"), "{backend:?}");
        session.close().unwrap();
    }
}
