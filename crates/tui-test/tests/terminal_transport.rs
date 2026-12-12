use std::io::{BufRead, Write};
use std::time::{Duration, Instant};

use tui_test::{
    Backend, CellPixelSize, ErrorKind, OpenOptions, Operation, OperationResult, QueryResponse,
    RawOutput, RunOptions, Session, TerminalOptions,
};

const FIXTURE: &str = "TUI_TEST_TRANSPORT_FIXTURE";
const QUERIES: &[&str] = &[
    "\x1b[?u",
    "\x1b[c",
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

#[test]
fn child_fixture() {
    let Ok(mode) = std::env::var(FIXTURE) else {
        return;
    };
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
            let mut line = String::new();
            input.read_line(&mut line).unwrap();
            assert_eq!(line, format!("reply-{index}\n"));
        }
        emit(QUERIES[0].as_bytes());
        let mut line = String::new();
        input.read_line(&mut line).unwrap();
        assert_eq!(line, "manual\n");
        emit(QUERIES[0].as_bytes());
        line.clear();
        input.read_line(&mut line).unwrap();
        assert_eq!(line, "manual-again\n");
        emit(b"\r\ntransport-confirmed\r\n");
    } else if mode == "sync" {
        emit(b"committed\x1b[?2026hpartial-frame");
        let mut line = String::new();
        input.read_line(&mut line).unwrap();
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
            let mut line = String::new();
            input.read_line(&mut line).unwrap();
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
        emit(b"\xff\x1b[31mraw-ready");
        let mut line = String::new();
        input.read_line(&mut line).unwrap();
    } else if mode == "scrollback" {
        emit(b"\r\n");
        for index in 0..12 {
            emit(format!("line{index:02}\r\n").as_bytes());
        }
        emit(b"scrollback-confirmed");
        let mut line = String::new();
        input.read_line(&mut line).unwrap();
    } else if mode == "reply-order" {
        emit(b"\x1b]10;?\x07\x1b[c");
        let mut line = String::new();
        input.read_line(&mut line).unwrap();
        emit(
            format!(
                "observed-reply:{}\r\nreply-order-confirmed",
                serde_json::to_string(&line).unwrap()
            )
            .as_bytes(),
        );
    } else if mode == "sync-combined-end" {
        emit(b"\r\nOLD\x1b[?2026hNEW\x1b[?2026;25l");
        let mut line = String::new();
        input.read_line(&mut line).unwrap();
        emit(b"\x1b[?2026l\r\nexact-end-confirmed");
        line.clear();
        input.read_line(&mut line).unwrap();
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
                    vec!["reply-0\n".into(), "".into()]
                } else {
                    vec![format!("reply-{index}\n")]
                },
            })
            .collect();
        let original = options.terminal.clone();
        session.run(options.clone()).unwrap();
        let first = wait_raw(&session, b"after");
        assert_eq!(options.terminal, original);
        session
            .execute(Operation::Write {
                data: "manual\nmanual-again\n".into(),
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
        run_options.terminal.raw_output_limit = 16;
        session.run(run_options).unwrap();
        let first = wait_raw(&session, b"raw-ready");
        assert!(first.start > 0);
        assert_eq!(first.data.len(), 16);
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
                data: "complete\n".into(),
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
fn automatic_and_controlled_replies_keep_query_order() {
    let mut failures = Vec::new();
    for &backend in Backend::ALL {
        let session = Session::new(format!("reply-order-{}", backend.as_str()));
        let mut options = options(backend, "reply-order");
        options.terminal.query_responses = vec![QueryResponse {
            query: "\x1b[c".into(),
            responses: vec!["DA-SENTINEL\n".into()],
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
        if !reply.starts_with("\x1b]10;rgb:") || !reply.ends_with("DA-SENTINEL\n") {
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
                data: "complete\n".into(),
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
