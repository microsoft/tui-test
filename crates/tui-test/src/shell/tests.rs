use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize};

use super::*;
use crate::terminal::integration::CommandTracker;

#[test]
fn fish_source_uses_a_single_literal_argument() {
    assert_eq!(
        fish_literal("C:\\a $HOME `echo` '雪' \"quoted\""),
        "'C:\\\\a $HOME `echo` \\'雪\\' \"quoted\"'"
    );
}

#[test]
fn nushell_source_uses_a_non_interpolating_literal() {
    assert_eq!(
        nu_literal("C:\\a $HOME `echo` '雪' \"quoted\"\n\r\t"),
        "\"C:\\\\a $HOME `echo` '雪' \\\"quoted\\\"\\n\\r\\t\""
    );
}

#[test]
fn powershell_passes_an_encoded_literal_script_path() {
    let dir = Path::new("space $HOME `echo` '雪' \"quoted\" \\ newline\n");
    for shell in [Shell::Powershell, Shell::Pwsh] {
        let launch = launch_with_scripts(shell, dir).unwrap();
        let script = path_str(&dir.join("shellIntegration.ps1"));
        assert_eq!(
            launch.args,
            [
                "-NoLogo",
                "-NoProfile",
                "-NoExit",
                "-EncodedCommand",
                &powershell_encoded_command(&format!("& {}", powershell_literal(&script))),
            ]
        );
    }
}

#[test]
fn zsh_disables_global_startup_files() {
    let directory = TestDirectory::new(Shell::Zsh);
    let scripts = directory.0.join("shell");
    write_scripts_to(&scripts).unwrap();
    let launch = launch_with_scripts(Shell::Zsh, &scripts).unwrap();
    assert_eq!(launch.args, ["-d"]);
}

#[test]
fn integration_scripts_skip_unchanged_files() {
    let directory = TestDirectory::new(Shell::Cmd);
    let scripts = directory.0.join("shell");
    write_scripts_to(&scripts).unwrap();
    let modified = std::time::UNIX_EPOCH + Duration::from_secs(86_400);
    let mut existing = Vec::new();
    for entry in std::fs::read_dir(&scripts).unwrap() {
        let path = entry.unwrap().path();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        existing.push((path.clone(), std::fs::read(path).unwrap()));
    }

    // PowerShell can hold a script open without sharing write access.
    #[cfg(windows)]
    let readers = existing
        .iter()
        .map(|(path, _)| {
            use std::os::windows::fs::OpenOptionsExt;
            std::fs::OpenOptions::new()
                .read(true)
                .share_mode(1) // FILE_SHARE_READ
                .open(path)
                .unwrap()
        })
        .collect::<Vec<_>>();

    write_scripts_to(&scripts).unwrap();
    for (path, body) in &existing {
        assert_eq!(std::fs::read(path).unwrap(), *body);
        assert_eq!(
            std::fs::metadata(path).unwrap().modified().unwrap(),
            modified
        );
    }
    #[cfg(windows)]
    drop(readers);

    std::fs::write(scripts.join("shellIntegration.ps1"), "outdated script").unwrap();
    std::fs::remove_file(scripts.join("shellIntegration.bash")).unwrap();
    write_scripts_to(&scripts).unwrap();
    for (path, body) in &existing {
        assert_eq!(std::fs::read(path).unwrap(), *body);
    }
}

struct TestDirectory(PathBuf);

impl TestDirectory {
    fn new(shell: Shell) -> Self {
        static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);
        let mut name = if shell == Shell::Zsh {
            "zsh-safe".to_string()
        } else {
            "space $HOME `echo` '雪' %2F %25 #".to_string()
        };
        if cfg!(unix) && shell != Shell::Zsh {
            name.push_str(" \"quoted\"");
            if !matches!(shell, Shell::Powershell | Shell::Pwsh) {
                name.push_str(" \\");
            }
            name.push_str(" newline");
            name.push('\n');
        }
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("target")
            .join("shell-tests")
            .join(format!(
                "{}-{}-{}",
                shell.as_str(),
                std::process::id(),
                NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed)
            ))
            .join(name);
        std::fs::create_dir_all(&root).unwrap();
        Self(root)
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        for _ in 0..20 {
            match std::fs::remove_dir_all(self.0.parent().unwrap()) {
                Ok(()) => return,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    }
}

struct TestShell {
    child: Box<dyn Child + Send + Sync>,
    _master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    output: Receiver<Vec<u8>>,
    tracker: CommandTracker,
    bytes: Vec<u8>,
    shell: Shell,
}

impl TestShell {
    fn start(shell: Shell, directory: &Path, changed: &Path) -> Self {
        let scripts = directory.join("shell");
        write_scripts_to(&scripts).unwrap();
        if matches!(shell, Shell::Powershell | Shell::Pwsh) {
            std::fs::OpenOptions::new()
                .append(true)
                .open(scripts.join("shellIntegration.ps1"))
                .unwrap()
                .write_all(b"\nif (Get-Command Set-PSReadLineOption -ErrorAction SilentlyContinue) {\nSet-PSReadLineOption -HistorySavePath (Join-Path $env:__SU_TEST_HOME 'history.txt')\n}\n")
                .unwrap();
        }
        let launch = launch_with_scripts(shell, &scripts).unwrap();
        #[cfg(windows)]
        crate::terminal::conpty::initialize().unwrap();
        let pair = portable_pty::native_pty_system()
            .openpty(PtySize {
                rows: 30,
                cols: 120,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
        let mut command = CommandBuilder::new(&launch.target);
        command.args(&launch.args);
        if shell == Shell::Nushell {
            command.args(["--no-config-file", "--no-history"]);
        }
        if shell == Shell::Elvish {
            command.arg("-db");
            command.arg(directory.join("elvish.db"));
        }
        command.cwd(directory);
        for (key, value) in launch.env {
            command.env(key, value);
        }
        // Keep shell history, caches and user startup files inside this fixture.
        for key in [
            "HOME",
            "USERPROFILE",
            "XDG_DATA_HOME",
            "XDG_CACHE_HOME",
            "XDG_STATE_HOME",
        ] {
            command.env(key, directory);
        }
        command.env("USER_ZDOTDIR", directory);
        command.env("XONSH_DATA_DIR", directory);
        command.env("XONSH_CACHE_SCRIPTS", "false");
        command.env("TERM", "xterm-256color");
        command.env("__SU_TEST_HOME", directory);
        command.env("__SU_TEST_CWD", normalized_path(changed));
        let child = pair.slave.spawn_command(command).unwrap();
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().unwrap();
        let writer = pair.master.take_writer().unwrap();
        let (tx, output) = mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = [0; 8192];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
        let mut result = Self {
            child,
            _master: pair.master,
            writer,
            output,
            tracker: CommandTracker::new(),
            bytes: Vec::new(),
            shell,
        };
        result.wait_until(CommandTracker::is_ready);
        result
    }

    fn wait_until(&mut self, condition: impl Fn(&CommandTracker) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !condition(&self.tracker) {
            let chunk = self
                .output
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|error| {
                    panic!(
                        "{} did not report shell integration: {error}\n{:?}",
                        self.shell.as_str(),
                        String::from_utf8_lossy(&self.bytes)
                    )
                });
            self.tracker.feed(&chunk);
            let query_start = self.bytes.len().saturating_sub(3);
            self.bytes.extend(chunk);
            // ConPTY waits for a cursor-position response before starting its child.
            for query in self.bytes[query_start..].windows(4) {
                if query == b"\x1b[6n" {
                    self.writer.write_all(b"\x1b[1;1R").unwrap();
                    self.writer.flush().unwrap();
                }
            }
        }
    }

    fn run(&mut self, command: &str, expected_exit: i32) {
        let before = self.tracker.finished_count();
        self.writer.write_all(command.as_bytes()).unwrap();
        self.writer
            .write_all(self.shell.return_char().as_bytes())
            .unwrap();
        self.writer.flush().unwrap();
        self.wait_until(|tracker| tracker.finished_count() > before && tracker.is_ready());
        assert_eq!(
            self.tracker.last_exit(),
            Some(expected_exit),
            "{}: {command}\n{:?}",
            self.shell.as_str(),
            String::from_utf8_lossy(&self.bytes),
        );
    }
}

impl Drop for TestShell {
    fn drop(&mut self) {
        let _ = self.writer.write_all(b"exit");
        let _ = self.writer.write_all(self.shell.return_char().as_bytes());
        let _ = self.writer.flush();
        for _ in 0..40 {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn available(shell: Shell) -> bool {
    match shell {
        Shell::Bash if cfg!(windows) => git_bash_path().is_ok(),
        Shell::Xonsh => which("python").is_some_and(|python| {
            Command::new(python)
                .args(["-c", "import xonsh"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|status| status.success())
        }),
        Shell::Nushell => which("nu").is_some(),
        _ => which(shell.as_str()).is_some(),
    }
}

fn check_integration(shell: Shell) {
    if !available(shell) {
        eprintln!("skipping {}: shell is not installed", shell.as_str());
        return;
    }
    let directory = TestDirectory::new(shell);
    let changed = directory.0.join("changed %2F %25 é");
    std::fs::create_dir(&changed).unwrap();
    let mut session = TestShell::start(shell, &directory.0, &changed);
    let cd = match shell {
        Shell::Powershell | Shell::Pwsh => "Set-Location -LiteralPath $env:__SU_TEST_CWD",
        Shell::Elvish => "cd $E:__SU_TEST_CWD",
        Shell::Nushell => "cd $env.__SU_TEST_CWD",
        Shell::Xonsh => "cd $__SU_TEST_CWD",
        _ => "cd -- \"$__SU_TEST_CWD\"",
    };
    session.run(cd, 0);
    let mut expected = normalized_path(&changed);
    if cfg!(windows) && shell == Shell::Bash {
        expected = format!("/{}{}", expected[..1].to_lowercase(), &expected[2..]);
    }
    assert_eq!(session.tracker.cwd(), Some(expected.as_str()));
    let output = String::from_utf8_lossy(&session.bytes);
    assert!(output.contains("%252F"), "literal percent was not encoded");
    assert!(output.contains("%2525"), "literal percent was not encoded");
    assert!(output.contains("%C3%A9"), "UTF-8 was not percent-encoded");

    if matches!(shell, Shell::Powershell | Shell::Pwsh) {
        session.run("Set-StrictMode -Version Latest", 0);
        session.run("Write-Output '__su_initial_strict_success'", 0);
        let native_failure = if cfg!(windows) {
            "cmd /c exit 7"
        } else {
            "sh -c 'exit 7'"
        };
        session.run(native_failure, 7);
        session.run(
            "Get-Item -LiteralPath './__su_missing_item' -ErrorAction Continue",
            1,
        );
        session.run(native_failure, 7);
        session.run(
            "Get-Item -LiteralPath './__su_missing_item' -ErrorAction Ignore",
            1,
        );
        session.run(native_failure, 7);
        session.run(
            "Get-Item -LiteralPath './__su_missing_item' -ErrorAction Stop",
            1,
        );
        session.run(native_failure, 7);
        session.run("throw '__su_expected_failure'", 1);
        session.run(native_failure, 7);
        session.run(native_failure, 7);
        session.run("Write-Output '__su_success'", 0);
        session.run(
            "if ($LASTEXITCODE -ne 7) { throw 'native exit code was overwritten' }",
            0,
        );
        session.run("$Error.Clear(); Set-StrictMode -Version Latest", 0);
        session.run("Write-Output '__su_strict_success'", 0);
        if shell == Shell::Pwsh {
            session.run("$PSNativeCommandUseErrorActionPreference = $true", 0);
            session.run(native_failure, 7);
            session.run("Write-Error '__su_ignored_failure' -ErrorAction Ignore", 1);
        }
    }
    if shell == Shell::Xonsh {
        assert!(!session.bytes.contains(&1), "SOH must not be rendered");
        assert!(!session.bytes.contains(&2), "STX must not be rendered");
        session.run("print('__su_xonsh_ready')", 0);
    }
}

fn normalized_path(path: &Path) -> String {
    if cfg!(windows) {
        path_str(path).replace('\\', "/")
    } else {
        path_str(path)
    }
}

#[test]
fn bash_preserves_prompt_hooks_and_tracks_each_command_once() {
    if !available(Shell::Bash) {
        return;
    }
    for (setup, second_status) in [
        ("PROMPT_COMMAND=$'first_hook\\nsecond_hook # comment'", "23"),
        (
            "PROMPT_COMMAND=(first_hook second_hook)",
            // Before Bash 5.1 only element zero runs.
            "$((BASH_VERSINFO[0] * 100 + BASH_VERSINFO[1] >= 501 ? 7 : -1))",
        ),
    ] {
        let directory = TestDirectory::new(Shell::Bash);
        std::fs::write(
            directory.0.join(".bash_profile"),
            format!(
                r#"((profile_visits++))
first_hook() {{ first="$?:${{PIPESTATUS[*]}}"; second=-1; echo hook-output; return 23; }}
second_hook() {{ second=$?; }}
{setup}
expected_second="{second_status}"
"#
            ),
        )
        .unwrap();
        let mut session = TestShell::start(Shell::Bash, &directory.0, &directory.0);
        session.run("source ./shell/shellIntegration.bash", 0);
        let starts = session.tracker.started_count();
        let finishes = session.tracker.finished_count();
        session.run("echo hello; true | (exit 7)", 7);
        assert_eq!(session.tracker.started_count() - starts, 1, "{setup}");
        assert_eq!(session.tracker.finished_count() - finishes, 1, "{setup}");
        assert_eq!(session.tracker.last_output(), Some("hello"), "{setup}");
        session.run(
            r#"echo "$first/$profile_visits"; [[ $second == "$expected_second" ]]"#,
            0,
        );
        assert_eq!(session.tracker.last_output(), Some("7:0 7/1"), "{setup}");
        session.run(
            r#"unset PROMPT_COMMAND; PROMPT_COMMAND='reinstalled=$?'; source ./shell/shellIntegration.bash"#,
            0,
        );
        session.run("echo replaced; (exit 9)", 9);
        assert_eq!(session.tracker.last_output(), Some("replaced"), "{setup}");
        session.run(r#"echo "$reinstalled/$profile_visits""#, 0);
        assert_eq!(session.tracker.last_output(), Some("9/1"), "{setup}");
    }
}

#[test]
fn bash_reporting_a_failure_does_not_trigger_errexit_or_err_traps() {
    if !available(Shell::Bash) {
        return;
    }
    for setup in [
        "unset PROMPT_COMMAND",
        "PROMPT_COMMAND=:",
        "PROMPT_COMMAND=(:)",
    ] {
        let directory = TestDirectory::new(Shell::Bash);
        // The systemd PS0 hook depends on the PROMPT_COMMAND we replace here.
        std::fs::write(
            directory.0.join(".bash_profile"),
            format!("unset PS0\n{setup}"),
        )
        .unwrap();
        let mut session = TestShell::start(Shell::Bash, &directory.0, &directory.0);
        session.run("set -eE; trap 'echo unexpected-err-trap >&2' ERR", 0);
        let offset = session.bytes.len();
        session.run("! true", 1);
        session.run("echo alive", 0);
        assert_eq!(session.tracker.last_output(), Some("alive"), "{setup}");
        assert!(!String::from_utf8_lossy(&session.bytes[offset..]).contains("unexpected-err-trap"));
    }
}

#[cfg(windows)]
#[test]
fn conpty_powershell_captures_output_through_the_last_character() {
    let directory = TestDirectory::new(Shell::Powershell);
    let mut session = TestShell::start(Shell::Powershell, &directory.0, &directory.0);
    for frame in 0..3 {
        session.run(
            &format!(
                "0..127 | ForEach-Object {{ [Console]::WriteLine(('frame-{frame}-{{0:D3}}' -f $_)) }}; \
                 [Console]::Write('frame-{frame}-tail')"
            ),
            0,
        );
        let expected = (0..128)
            .map(|line| format!("frame-{frame}-{line:03}"))
            .chain(std::iter::once(format!("frame-{frame}-tail")))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(session.tracker.last_output(), Some(expected.as_str()));
    }
}

macro_rules! integration_test {
    ($name:ident, $shell:ident) => {
        #[test]
        fn $name() {
            check_integration(Shell::$shell);
        }
    };
}

integration_test!(bash_integration, Bash);
integration_test!(zsh_integration, Zsh);
integration_test!(fish_integration, Fish);
integration_test!(powershell_integration, Powershell);
integration_test!(pwsh_integration, Pwsh);
integration_test!(xonsh_integration, Xonsh);
integration_test!(elvish_integration, Elvish);
integration_test!(nushell_integration, Nushell);
