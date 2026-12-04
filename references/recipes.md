# Recipes

[Back to the skill](../SKILL.md)

## Run a command

```sh
tui-test open
tui-test submit "npm test"
tui-test wait command
tui-test expect exit-code 0
```

## Drive an app

```sh
tui-test run my-app
tui-test expect text "Ready"
tui-test click text "Continue"
tui-test expect text "Done"
```

## Match relative text

```sh
tui-test click text "Save" --after-text "Settings" --match unique
```

```python
await (
    terminal
    .get_by_text("Settings")
    .get_by_text("Save", direction="after")
    .unique()
    .click()
)
```

```js
await terminal
  .getByText("Settings")
  .getByText("Save", { direction: "after" })
  .unique()
  .click();
```

```go
if err := terminal.
    GetByText("Settings", tuitest.TextSelectorOptions{}).
    GetByText("Save", tuitest.TextSelectorOptions{Direction: tuitest.After}).
    Unique().
    Click(tuitest.LocatorClickOptions{}); err != nil {
    t.Fatal(err)
}
```

## Wait for loading

```python
loading = terminal.get_by_text("Loading")
await loading.wait()
await loading.wait(state="hidden")
await terminal.get_by_text("Ready").expect()
```

```go
loading := terminal.GetByText("Loading", tuitest.TextSelectorOptions{})
if err := loading.Wait(tuitest.LocatorWaitOptions{}); err != nil {
    t.Fatal(err)
}
if err := loading.Wait(tuitest.LocatorWaitOptions{State: tuitest.Hidden}); err != nil {
    t.Fatal(err)
}
if err := terminal.GetByText("Ready", tuitest.TextSelectorOptions{}).
    Expect(tuitest.LocatorExpectOptions{}); err != nil {
    t.Fatal(err)
}
```

## Click with modifiers

```sh
tui-test click text "Open" --button right --ctrl
```

```python
await terminal.get_by_text("Open").click(button="right", ctrl=True)
```

```js
await terminal.getByText("Open").click({ button: "right", ctrl: true });
```

```go
if err := terminal.GetByText("Open", tuitest.TextSelectorOptions{}).
    Click(tuitest.LocatorClickOptions{
        MouseButtonOptions: tuitest.MouseButtonOptions{Button: tuitest.Right, Ctrl: true},
    }); err != nil {
    t.Fatal(err)
}
```

## Wait for clipboard

```python
await terminal.wait_clipboard("copied")
```

```js
await terminal.waitClipboard(/copied/i);
```

```go
if err := terminal.WaitClipboard(tuitest.ClipboardWaitOptions{
    Text: tuitest.Ptr("copied"),
}); err != nil {
    t.Fatal(err)
}
```

## Keep failure artifacts

```sh
tui-test --failure-artifacts artifacts/failures \
  --failure-artifact-recording \
  expect text "Ready" --timeout 5000
```

```python
terminal = TuiTest(
    artifacts={
        "dir": "artifacts/failures",
        "on_failure": "all",
        "include_recording": True,
    },
    trace={"mode": "on-failure", "directory": "artifacts/traces"},
)
```

```js
const terminal = new TuiTest("test", {
  artifacts: {
    dir: "artifacts/failures",
    onFailure: "all",
    includeRecording: true,
  },
  trace: { mode: "on-failure", directory: "artifacts/traces" },
});
```

```go
terminal := tuitesttest.New(t, tuitesttest.Options{
    Program: "my-app",
    Client: tuitest.ClientOptions{
        Artifacts: &tuitest.ArtifactOptions{
            Dir: "artifacts/failures",
            OnFailure: tuitest.ArtifactAll,
            IncludeRecording: true,
        },
        Trace: &tuitest.TraceOptions{Mode: tuitest.TraceOnFailure, Directory: "artifacts/traces"},
    },
})
```

Users can open `failure.html` to view the failure. Agents should read `failure.md`, `failure.json`, and `timeline.json` instead.
