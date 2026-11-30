# Go

Use `github.com/microsoft/tui-test/bindings/go` (`package tuitest`) from Go code and tests.

[Back to the skill](../SKILL.md)

## Start

Requires Go 1.26 or newer.

```sh
go get github.com/microsoft/tui-test/bindings/go
```

```go
package app_test

import (
    "testing"

    tuitest "github.com/microsoft/tui-test/bindings/go"
    "github.com/microsoft/tui-test/bindings/go/tuitesttest"
)

func TestApp(t *testing.T) {
    terminal := tuitesttest.New(t, tuitesttest.Options{Program: "my-app"})
    if err := terminal.GetByText("Ready", tuitest.TextSelectorOptions{}).
        Expect(tuitest.LocatorExpectOptions{}); err != nil {
        t.Fatal(err)
    }
    if err := terminal.GetByText("Continue", tuitest.TextSelectorOptions{}).
        Click(tuitest.LocatorClickOptions{}); err != nil {
        t.Fatal(err)
    }
}
```

Published modules bundle the native engine. Local source checkouts need
`TUI_TEST_NATIVE_LIBRARY` set to the absolute path of a built shared library.
See [native build instructions](../crates/tui-test-ffi/README.md#build-and-use).

Methods are synchronous and may run in goroutines. Check returned errors.
Options use structs; pointer fields distinguish omitted values from explicit
zero or `false`. Use `tuitest.Ptr(value)` for those fields.
Timeouts use `*time.Duration`, for example `tuitest.Ptr(5 * time.Second)`.

## Locators

```go
locator := terminal.
    GetByText("Settings", tuitest.TextSelectorOptions{}).
    GetByText("Save", tuitest.TextSelectorOptions{Direction: tuitest.After}).
    Unique()
```

| Method | Use |
| --- | --- |
| `GetByText(text, TextSelectorOptions)` | Match text; set `Regex: true` for a regex pattern. |
| `GetByStyle(TextStyle, StyleSelectorOptions)` | Match appearance; when chained, require it on the whole match. |
| `GetByLink(uri, LinkSelectorOptions)` | Match an OSC 8 target; when chained, require it on every cell. `""` means unlinked. |
| `And(other)`, `Or(other)` | Intersect/union cells, then form contiguous per-row runs. Return `(*Locator, error)`. |
| `Filter(LocatorFilterOptions)` | Keep whole matches using `Has` or `HasNot` locators. Returns `(*Locator, error)`. |
| `Any()`, `Unique()`, `First()`, `Last()`, `Nth(index)` | Select occurrences; `Nth` is zero-based. |
| `Locations()`, `Location()`, `Count()`, `All()` | Read matches; each returns a result and an error. |
| `Wait(LocatorWaitOptions)` | Wait for `Visible` (default) or `Hidden`. |
| `Expect(LocatorExpectOptions)` | Assert visibility; set `Not: true` for a negative check. |
| `Click(LocatorClickOptions)` | Click. |
| `Highlight(WaitOptions)` | Highlight. |
| `WithStyle(TextStyle)` | Keep whole matches whose visible cells satisfy the style. |
| `RelativeTo(parent, direction)` | Apply `Within`, `After`, or `Before` to a text, style, or link locator. Returns `(*Locator, error)`. |
| `HighlightMatches(WaitOptions)` | Highlight and return `([]TextMatch, error)`. |

`TextSelectorOptions` accepts `Regex`, `Full`, `Whitespace` (`Exact` or
`Normalize`), chained `Direction`, and `Scope: &tuitest.TextScope{After: ..., Before: ...}`.
Each `TextAnchor` has `Text`, `Regex`, `Occurrence`, and `Nth`.
Occurrence defaults to `OccurrenceUnique`; use `OccurrenceAny`, `OccurrenceFirst`,
`OccurrenceLast`, or a `Nth` pointer to select another occurrence.
Style and link options accept `Full` and chained `Direction`.

`WithStyle` supports text, style, and link locators.
Rust rejects scope or whole-match style on composite nodes.
Apply these fields to operands before composition.
`And(terminal.GetByStyle(...))` intersects cells rather than preserving whole matches.
Appearance refinement skips blanks when visible characters are present;
link refinement checks blanks too.
A partially linked text match passes `Filter` with a matching `Has` link
locator but fails chained `GetByLink`. `And` with that link locator returns its linked cells.

Composition and `RelativeTo` require operands from the same `*Client`, even
when two handles have the same session name.
Composition is lazy, uses one snapshot, and merges adjacent selected cells.
Separate rows remain separate runs; composed text uses exact-grid whitespace.
Apply `First()` or `Nth()` after composition to select final runs.
Any `Full` branch makes the whole query use the full grid.

Click options embed `MouseButtonOptions` (`Button`, `Alt`, `Ctrl`, `Shift`)
and add `Clicks` and `Timeout` pointers.

## Session

`tuitest.New(session, ClientOptions{})` creates a named handle.
An empty name uses `TUI_TEST_SESSION`, then `"default"`.
Handles with the same name share a process-local session.
Use `tuitest.Ephemeral(prefix, ClientOptions{})` for a unique name.
Both constructors return `(*Client, error)`. Library sessions do not share state with the CLI.

| Method | Use |
| --- | --- |
| `Open(OpenOptions)` | Open a shell; returns `(OpenResult, error)`. |
| `Run(program, args, SpawnOptions)` | Run an app; returns `(OpenResult, error)`. |
| `Restart(...RestartOptions)` | Restart the last successful spawn with its latest terminal size. |
| `Submit(*string)` | Type and press Enter; `nil` sends Enter only. |
| `Type(text)`, `Write(data)` | Send text or raw input as strings. |
| `Resize(cols, rows)` | Resize. |
| `Scroll(lines)`, `ScrollToTop()`, `ScrollToBottom()` | Move through native history; positive lines show older output. |
| `GetViewport()` | Read `Offset` and `History`, in rows. |
| `Signal(name)`, `Kill()` | Signal the child. |
| `State()`, `Text(TextOptions)`, `Cells(x, y, width, height)` | Read terminal state. |
| `PackedScreen(TextOptions)` | Read owned `UTF8` bytes, `Cols`, and `Rows`. |
| `GetCommand()`, `GetOutput()`, `GetExitCode()`, `GetCwd()` | Read command state; results are pointers when a value may be absent. |
| `GetCursor()`, `GetModes()`, `GetColors()`, `GetSize()`, `GetTitle()` | Read terminal fields. |
| `GetClipboard()`, `GetBellCount()`, `GetBellEvents()` | Read terminal events. |
| `WaitCommand(WaitOptions)`, `WaitExit(WaitOptions)`, `WaitReady(WaitOptions)`, `WaitIdle(WaitOptions)` | Wait for state. |
| `WaitTitle(text, TitleOptions)`, `WaitClipboard(ClipboardWaitOptions)`, `WaitBell(WaitOptions)` | Wait for events. |
| `ExpectTitle(text, TitleOptions)`, `ExpectOutput(text, OutputOptions)`, `ExpectExitCode(code, WaitOptions)` | Assert state. |
| `ExpectCursor(CursorExpectation)`, `ExpectMode(mode, enabled, WaitOptions)`, `ExpectColors(ColorExpectation)` | Poll native state. |
| `ExpectBellCount(count, WaitOptions)`, `ExpectSnapshot(name, SnapshotOptions)` | Assert bells or snapshots. |
| `Screenshot(path, ScreenshotOptions)` | Return terminal text for an empty path, otherwise save SVG or PNG and return its path. |
| `StartRecording(path, RecordingOptions)`, `PauseRecording()`, `ResumeRecording()`, `StopRecording()` | Record output. Pause/resume supports APNG, GIF, and MP4 only. |
| `FinishTrace(failed)` | Complete a trace without closing the terminal. |
| `Interrupt()` | Cancel pending operations and terminate the child without an operation queue wait. |
| `Close(...CloseOptions)`, `CloseQuiet()` | Close; `CloseQuiet` returns a success boolean instead of an error. |

`ClientOptions` configures `Backend`, `Profile`, `Style`, `Timeouts`,
`ScreenHistoryLimit`, `Recording`, `Artifacts`, `Trace`, and `Context`.
`SpawnOptions` adds `Cols`, `Rows`, `Cwd`, `Env`, `WaitReady`, `Restart`, and
`Retries`, with per-spawn backend, profile, style, timeout, recording, and context options.
`OpenOptions` embeds `SpawnOptions` and adds `Shell`.
Per-spawn options do not mutate constructor defaults.

`Context: &tuitest.ExecutionContext{...}` accepts `OperationName`,
`DiagnosticContext`, `Artifacts`, `Trace`, and `ScreenHistoryLimit`.
Per-call fields apply only to that spawn.
`Interrupt` is not a key event. Call `Close` afterward to release the registry entry.
Later waits report cancellation until restart or close.

Set `Style: &tuitest.RenderStyle{...}` to control fonts, colors, padding,
window controls, borders, shadows, and cursor animation.
For a steady cursor, use `Cursor: tuitest.RecordingCursorStyle{Blink: tuitest.Ptr(false)}`.
A per-spawn style replaces the constructor style; omitted fields use Rust defaults.
Restart preserves the resolved style. Its `GracefulTimeout` defaults to five seconds;
an explicit zero skips the wait after Ctrl-C before forced replacement.

Use `Trace: &tuitest.TraceOptions{Mode: tuitest.TraceOnFailure, Directory: "traces"}`.
Traces default to `TraceOff`.
For casts without traces, set `Recording: &tuitest.AutomaticRecording{Mode: tuitest.RecordingAlways}`.
Modes are `RecordingDisabled`, `RecordingOnFailure`, and `RecordingAlways`.
Explicit trace options take precedence.
`AutomaticRecording.Format` selects `Cast` (v2, default) or `Cast3` (v3).
Selecting a format does not enable recording.
`OpenResult.Recording` is the automatic recording path.
`tuitest.Recording(terminal.Session())` reads the cast, including one retained after close.

`RecordingOptions` supports `APNG`, `GIF`, `MP4`, `Cast`, and `Cast3`.
Both cast versions use `.cast`; extension inference selects v2.
`Background` and `Transparent` are mutually exclusive capture options.
Use `SnapshotOptions.Cwd` to choose the snapshot working directory.

Run `go run ./examples/parity` from `bindings/go` in a built checkout
for scoped queries, context, recording, packed screens, and interruption.

## Input helpers

```go
if err := terminal.Keyboard.Press("Ctrl+C"); err != nil {
    t.Fatal(err)
}
if err := terminal.Mouse.Click(tuitest.MouseClickOptions{
    X: tuitest.Ptr(uint16(10)),
    Y: tuitest.Ptr(uint16(5)),
    MouseButtonOptions: tuitest.MouseButtonOptions{Button: tuitest.Right, Ctrl: true},
}); err != nil {
    t.Fatal(err)
}
```

Keyboard: `Press`, `Down`, `Repeat`, and `Up`.
Named keys include arrows, Home, End, PageUp, PageDown, Insert, Delete,
Backspace, Tab, Enter, Space, Escape, and F1 through F12. Join modifiers with `+`.
Mouse: `Click`, `Move`, `Down`, `Up`, `Drag`, and `Scroll`.

## Test helpers

`tuitesttest.New(t, Options{})` opens a unique shell session.
Set `Program` and `Args` to run an app instead.
Other options are `Client`, `Spawn`, `Shell`, and `Prefix`.
The helper registers `t.Cleanup` before spawning and passes `t.Failed()` to
`Close`, so failed tests retain configured on-failure traces.
It supports `t.Parallel()` without shared mutable defaults.
`tuitesttest.TerminalSnapshot(text)` trims trailing whitespace from each line and removes trailing blank lines.

For manual sessions, defer `CloseQuiet()` or check `Close()` explicitly.
Pass `CloseOptions{Failed: tuitest.Ptr(true)}` to retain on-failure traces.
Package helpers `Sessions()` and `CloseAll()` list or close process-local sessions.

## Errors

Use `errors.As` to unwrap `*tuitest.Error`.
Its `Kind` is `AssertionError`, `UsageError`, `NoSessionError`, or `InternalError`.
`Operation`, `Details`, and `Artifact` retain structured failure evidence.
Artifact modes are `ArtifactNone`, `ArtifactText`, `ArtifactHTML`, and `ArtifactAll`;
set `IncludeRecording: true` to include the cast.
Users can open `failure.html`; agents should read `failure.md`, `failure.json`,
and `timeline.json`.

Full API: [Go](https://tui-test.dev/docs/api/go/)
