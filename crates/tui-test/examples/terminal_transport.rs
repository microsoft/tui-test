//! Run with `cargo run -p tui-test-rs --example terminal_transport --all-features`.

use std::io::{BufRead, Write};

use anyhow::{ensure, Result};
use tui_test::{
    Backend, OpenOptions, Operation, OperationResult, QueryResponse, RunOptions, Session,
    TerminalOptions,
};

fn main() -> Result<()> {
    if std::env::args().any(|arg| arg == "--child") {
        let mut stdout = std::io::stdout().lock();
        stdout.write_all(b"\x1b[?u")?;
        stdout.flush()?;
        let mut response = String::new();
        std::io::stdin().lock().read_line(&mut response)?;
        ensure!(response == "configured\n", "unexpected reply: {response:?}");
        println!("literal-response-confirmed");
        return Ok(());
    }
    for &backend in Backend::ALL {
        let session = Session::new(format!("terminal-transport-{}", backend.as_str()));
        let defaults = OpenOptions::default();
        session.run(RunOptions {
            terminal: TerminalOptions {
                raw_output_limit: 4096,
                query_responses: vec![QueryResponse {
                    query: "\x1b[?u".into(),
                    responses: vec!["configured\n".into()],
                }],
                ..Default::default()
            },
            backend,
            program: std::env::current_exe()?.to_string_lossy().into_owned(),
            args: vec!["--child".into()],
            cols: defaults.cols,
            rows: defaults.rows,
            profile: defaults.profile,
            style: defaults.style,
            cwd: None,
            env: vec![],
            wait_ready: Some(false),
            restart: false,
            timeouts: defaults.timeouts,
            recording: defaults.recording,
        })?;
        let result = (|| -> Result<()> {
            session
                .get_by_text("literal-response-confirmed")
                .wait_with_timeout(Some(5_000))?;
            let OperationResult::Observation(observation) =
                session.execute(Operation::Observe {
                    after: 0,
                    full: true,
                })?
            else {
                anyhow::bail!("unexpected observation result")
            };
            ensure!(observation
                .raw_output
                .data
                .windows(4)
                .any(|bytes| bytes == b"\x1b[?u"));
            ensure!(observation
                .state
                .text
                .contains("literal-response-confirmed"));
            println!(
                "{}: override confirmed; exact raw bytes {}..{}; {} cells; revision {}",
                backend.as_str(),
                observation.raw_output.start,
                observation.raw_output.end,
                observation.cells.len(),
                observation.revision,
            );
            Ok(())
        })();
        session.close()?;
        result?;
    }
    Ok(())
}
