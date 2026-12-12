import assert from "node:assert/strict";
import { once } from "node:events";
import { existsSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { readFile, readdir, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { basename, join } from "node:path";
import { test } from "node:test";
import { Worker } from "node:worker_threads";

import {
  ExpectationError,
  InternalError,
  NoSessionError,
  TuiTest,
  UsageError,
  closeAll,
  getRecording,
  sessions,
  uniqueSession,
} from "../dist/index.js";
import { NativeRuntime } from "../dist/native.js";
import { withTerminal } from "../dist/test/index.js";

const shell = process.platform === "win32" ? "pwsh" : undefined;
const evalArgs =
  typeof globalThis.Deno === "undefined"
    ? ["-e", "console.log('ready'); setInterval(() => {}, 1000)"]
    : ["eval", "console.log('ready'); setInterval(() => {}, 1000)"];
const twoBellsCommand =
  process.platform === "win32"
    ? "[Console]::Out.Write([char]7); [Console]::Out.Write([char]7)"
    : "printf '\\a\\a'";
const delayedBellCommand =
  process.platform === "win32"
    ? "Start-Sleep -Seconds 1; [Console]::Out.Write([char]7)"
    : "sleep 1; printf '\\a'";
const clipboardCommand = (base64) =>
  process.platform === "win32"
    ? `[Console]::Out.Write(([char]27).ToString() + ']52;c;${base64}' + ([char]7).ToString())`
    : `printf '\\033]52;c;${base64}\\a'`;
const nonzeroExitArgs =
  typeof globalThis.Deno === "undefined"
    ? ["-e", "process.exit(7)"]
    : ["eval", "Deno.exit(7)"];
const runtimeScript = (script) =>
  typeof globalThis.Deno === "undefined"
    ? ["-e", script]
    : ["eval", `import process from "node:process"; ${script}`];

for (const backend of ["alacritty", "ghostty", "rio", "xtermjs"]) {
  test(`${backend}: raw output preserves controlled query replies`, async () => {
    const terminal = TuiTest.ephemeral("query-control", { backend });
    const options = {
      terminal: {
        rawOutputLimit: 4096,
        queryResponses: [{ query: "\x1b[?u", responses: ["", "second-reply"] }],
      },
    };
    const original = structuredClone(options);
    try {
      await terminal.run(process.execPath, runtimeScript(`
        process.stdin.setRawMode(true);
        process.stdin.resume();
        let input = "";
        let released = false;
        process.stdin.on("data", data => {
          input += data.toString();
          if (!released && !"first-reply".startsWith(input)) {
            process.stdout.write("UNEXPECTED_REPLY\\n", () => process.exit(1));
          }
          if (!released && input.includes("first-reply")) {
            released = true;
            process.stdout.write("SECOND_QUERY\\n\\x1b[?u");
          }
          if (released && input.includes("second-reply")) {
            process.stdout.write("CONTROLLED_DONE\\n", () => process.exit(0));
          }
        });
        process.stdout.write("\\x1b[?uQUERY_READY\\n");
      `), options);
      await terminal.getByText("QUERY_READY").expect();
      const before = await terminal.getRawOutput();
      assert.match(new TextDecoder().decode(before.data), /\x1b\[\?u/);
      await terminal.write("first-reply");
      await terminal.getByText("CONTROLLED_DONE").expect();
      await terminal.waitExit();
      const observation = await terminal.observe();
      assert.equal(observation.state.exited, 0);
      assert.match(observation.state.text, /CONTROLLED_DONE/);
      assert.ok(observation.cells.some(cell => cell.char === "C"));
      assert.match(new TextDecoder().decode(observation.rawOutput.data), /\x1b\[\?u/);
      assert.deepEqual(options, original);
      const rest = await terminal.getRawOutput(before.end);
      assert.equal(rest.start, before.end);
      assert.match(new TextDecoder().decode(rest.data), /CONTROLLED_DONE/);
      const drained = await terminal.getRawOutput(rest.end);
      assert.equal(drained.data.length, 0);
      assert.equal(drained.start, drained.end);
    } finally {
      await terminal.close();
    }
  });

  test(`${backend}: bounded raw output reports loss and invalid offsets`, async () => {
    const terminal = TuiTest.ephemeral("raw-retention", { backend });
    const limit = 128;
    try {
      await terminal.run(process.execPath, runtimeScript(
        'process.stdout.write("padding\\r\\n".repeat(32) + "\\x1b[31mRAW_SUFFIX\\x1b[0m")',
      ), { terminal: { rawOutputLimit: limit } });
      await terminal.waitExit();
      const output = await terminal.getRawOutput();
      assert.ok(output.start > 0);
      assert.equal(output.end - output.start, limit);
      assert.equal(output.data.length, limit);
      const text = new TextDecoder().decode(output.data);
      assert.match(text, /RAW_SUFFIX/);
      if (process.platform !== "win32") assert.match(text, /\x1b\[31mRAW_SUFFIX\x1b\[0m$/);
      // ConPTY can re-encode the child's writes. Compare slices of the PTY stream.
      const tail = await terminal.getRawOutput(output.end - 8);
      assert.deepEqual(tail.data, output.data.slice(-8));
      await assert.rejects(() => terminal.getRawOutput(output.end + 1), UsageError);
      await terminal.close();
      await terminal.run(process.execPath, runtimeScript('process.stdout.write("NEW")'), {
        terminal: { rawOutputLimit: 4096 },
      });
      await terminal.waitExit();
      const restarted = await terminal.getRawOutput();
      assert.equal(restarted.start, 0);
      const restartedText = new TextDecoder().decode(restarted.data);
      assert.match(restartedText, /NEW/);
      assert.doesNotMatch(restartedText, /RAW_SUFFIX/);
      if (process.platform !== "win32") assert.equal(restartedText, "NEW");
    } finally {
      await terminal.close();
    }
  });
}

test("echo roundtrip drives a real session", async () => {
  await withTerminal({ shell }, async (su) => {
    await su.submit("echo hello-sdk");
    await su.waitCommand();
    await su.getByText("hello-sdk").first().expect();

    // A command finishes before the shell draws its next prompt. Wait for the
    // prompt-end marker so these separate cursor reads cannot straddle that
    // redraw and disagree by the prompt width.
    await su.waitReady();
    const state = await su.state();
    assert.deepEqual(await su.getCursor(), state.cursor);
    assert.ok(state.cols > 0);
    assert.match(await su.text(), /hello-sdk/);
    assert.equal(typeof (await su.getCwd()), "string");
    assert.deepEqual(await su.getSize(), { cols: state.cols, rows: state.rows });

    await su.resize(92, 26);
    assert.deepEqual(await su.getSize(), { cols: 92, rows: 26 });
    assert.ok((await su.cells(0, 0, 92, 26)).length > 0);
    assert.match(await su.screenshot(), /hello-sdk/);
    await assert.rejects(() => su.screenshot(null, { zoom: 0.5 }), /requires a path/);

    await su.write("echo typed-write");
    await su.keyboard.press("Enter");
    await su.getByText("typed-write").wait();
    await su.waitCommand();
    await su.type("echo typed-type");
    await su.keyboard.press("Enter");
    await su.getByText("typed-type").wait();
    await su.waitCommand();
  });
});

test("restart recreates a named session with an open result", async () => {
  const su = new TuiTest(uniqueSession("restart-binding"));
  try {
    const opened = await su.run(process.execPath, evalArgs);
    await su.getByText("ready").wait({ timeout: 2000 });
    const restarted = await su.restart({ gracefulTimeout: 0 });
    assert.deepEqual(Object.keys(restarted).sort(), Object.keys(opened).sort());
    assert.equal(restarted.session, su.session);
    await su.getByText("ready").wait({ timeout: 2000 });
    await su.close();
    await assert.rejects(
      () => su.restart({ gracefulTimeout: 0 }),
      (error) => error instanceof NoSessionError,
    );
  } finally {
    await su.closeQuiet();
  }
});

test("invalid open and run options with retries preserve the existing session", async () => {
  const terminal = new TuiTest(uniqueSession("invalid-spawn-preserves"));
  try {
    const opened = await terminal.run(process.execPath, evalArgs);
    await terminal.getByText("ready").wait({ timeout: 5000 });
    for (const options of [{ cols: -1 }, { timeouts: { ready: -1 } }]) {
      const invalid = { ...options, retries: 2, restart: true };
      for (const action of [
        () => terminal.open(invalid),
        () => terminal.run(process.execPath, evalArgs, invalid),
      ]) {
        await assert.rejects(action, UsageError);
        assert.ok((await sessions()).includes(terminal.session));
        await terminal.getByText("ready").expect({ timeout: 0 });
        const reused = await terminal.run(process.execPath, evalArgs);
        assert.equal(reused.shell_pid, opened.shell_pid);
      }
    }
  } finally {
    await terminal.closeQuiet();
  }
});

test("worker exit leaves terminals owned by the main thread open", {
  skip: !!process.versions.bun || typeof globalThis.Deno !== "undefined",
  timeout: 20_000,
}, async (t) => {
  const terminal = new TuiTest(uniqueSession("worker-owner"));
  try {
    await terminal.run(process.execPath, evalArgs);
    await terminal.getByText("ready").wait({ timeout: 5000 });
    for (const explicitExit of [false, true]) {
      const worker = new Worker(`
        const assert = require("node:assert/strict");
        const { workerData } = require("node:worker_threads");
        (async () => {
          const sdk = await import(workerData.url);
          assert.ok((await sdk.sessions()).includes(workerData.session));
          const terminal = new sdk.TuiTest(workerData.session);
          assert.deepEqual(await terminal.getSize(), { cols: 80, rows: 30 });
          const reads = Array.from({ length: 300 }, () => terminal.getSize());
          if (workerData.explicitExit) process.exit(0);
          await Promise.all(reads);
        })().catch((error) => { throw error; });
      `, {
        eval: true,
        workerData: {
          url: new URL("../dist/index.js", import.meta.url).href,
          session: terminal.session,
          explicitExit,
        },
      });
      t.after(() => worker.terminate());
      const [code] = await once(worker, "exit");
      assert.equal(code, 0);
      assert.ok((await sessions()).includes(terminal.session));
      await terminal.getByText("ready").expect({ timeout: 0 });
    }
  } finally {
    await terminal.closeQuiet();
  }
});

test("restart preserves failure-artifact recording without trace options", async () => {
  const root = mkdtempSync(join(tmpdir(), "tui-test-restart-artifacts-"));
  const su = new TuiTest(uniqueSession("restart-artifacts"), {
    artifacts: { dir: root, onFailure: "text", includeRecording: true },
  });
  try {
    const opened = await su.run(process.execPath, evalArgs);
    assert.ok(opened.recording);
    const restarted = await su.restart({ gracefulTimeout: 0 });
    assert.ok(restarted.recording);
    await su.getByText("ready").wait({ timeout: 5000 });
    let failure;
    await assert.rejects(su.getByText("missing restart marker").expect({ timeout: 0 }), (error) => {
      failure = error;
      return error instanceof ExpectationError;
    });
    assert.ok(failure.artifact.recording);
    assert.match(await readFile(failure.artifact.recording, "utf8"), /ready/);
  } finally {
    await su.closeQuiet();
    rmSync(root, { recursive: true, force: true });
  }
});

test("bell state, waits, and expectations stay consistent", async () => {
  const su = TuiTest.ephemeral("bell-events");

  try {
    await su.open({ shell });
    await su.submit(twoBellsCommand);
    await su.expectBellCount(2, { timeout: 5000 });
    await su.waitCommand();

    const initialState = await su.state();
    assert.equal(initialState.bell_count, 2);
    const initialEvents = await su.getBellEvents();
    assert.deepEqual(
      initialEvents.map((event) => event.sequence),
      [1, 2],
    );
    assert.ok(initialEvents[1].elapsed_ms >= initialEvents[0].elapsed_ms);
    assert.equal(await su.getBellCount(), 2);
    assert.equal(await su.getBellCount(), 2);

    await su.submit(delayedBellCommand);
    await su.waitBell({ timeout: 5000 });
    await su.expectBellCount(3);
    assert.equal(await su.getBellCount(), 3);
    const finalState = await su.state();
    assert.equal(finalState.bell_count, 3);
    const finalEvents = await su.getBellEvents();
    assert.deepEqual(
      finalEvents.map((event) => event.sequence),
      [1, 2, 3],
    );
    assert.ok(finalEvents[2].elapsed_ms >= finalEvents[1].elapsed_ms);
  } finally {
    await su.closeQuiet();
  }
});

test("clipboard getter and change wait stay consistent", async () => {
  await withTerminal({ shell }, async (su) => {
    assert.equal(await su.getClipboard(), "");

    await su.submit(clipboardCommand("Y2hhbmdlZA=="));
    await su.waitCommand();
    await su.waitClipboard({ timeout: 5000 });
    assert.equal(await su.getClipboard(), "changed");

    await su.submit(clipboardCommand("cHJlZml4LXJlYWR5LTQy"));
    await su.waitCommand();
    await su.waitClipboard("ready", { timeout: 5000 });
    await assert.rejects(
      () => su.waitClipboard("ready", { regex: true, timeout: 100 }),
      (error) => error instanceof UsageError,
    );

    await su.submit(clipboardCommand("YnVpbGQtMTIz"));
    await su.waitCommand();
    await su.waitClipboard(/^BUILD-[0-9]+$/i, { timeout: 5000 });

    await su.submit(clipboardCommand("eApmb28="));
    await su.waitCommand();
    await assert.rejects(
      () => su.waitClipboard(/foo/my, { timeout: 100 }),
      (error) => error instanceof ExpectationError,
    );
    await su.submit(clipboardCommand("Zm9vCng="));
    await su.waitCommand();
    await su.waitClipboard(/foo/my, { timeout: 5000 });

    await su.submit(clipboardCommand("8J+YgA=="));
    await su.waitCommand();
    await assert.rejects(
      () => su.waitClipboard(/^..$/u, { timeout: 100 }),
      (error) => error instanceof ExpectationError,
    );
    await su.waitClipboard(/^..$/, { timeout: 5000 });

    await su.submit(clipboardCommand("eGZvbw=="));
    await su.waitCommand();
    const sticky = /foo/y;
    sticky.lastIndex = 1;
    await su.waitClipboard(sticky, { timeout: 5000 });
    assert.equal(sticky.lastIndex, 1);

    const globalAfterMatch = /foo/g;
    globalAfterMatch.lastIndex = 2;
    await assert.rejects(
      () => su.waitClipboard(globalAfterMatch, { timeout: 100 }),
      (error) => error instanceof ExpectationError,
    );
    assert.equal(globalAfterMatch.lastIndex, 2);
  });
});

test("xterm.js clipboard rejects as InternalError", async () => {
  const su = new TuiTest(uniqueSession("xtermjs-clipboard"), {
    backend: "xtermjs",
  });
  try {
    await su.open({ shell });
    await assert.rejects(
      () => su.getClipboard(),
      (error) =>
        error instanceof InternalError && error.message.includes("unavailable"),
    );
  } finally {
    await su.closeQuiet();
  }
});

for (const [format, version] of [["cast", 2], ["cast3", 3]]) {
test(`recording API writes an asciicast v${version} file`, async () => {
  const root = mkdtempSync(join(tmpdir(), "tui-test-recording-"));
  const path = join(root, "demo.cast");
  try {
    await withTerminal({ shell }, async (su) => {
      await su.startRecording(path, {
        format,
        fps: 24,
        speed: 1,
        idleTimeLimit: 2,
      });
      await su.submit("echo sdk-recording");
      await su.waitCommand();
      for (const action of [() => su.pauseRecording(), () => su.resumeRecording()]) {
        await assert.rejects(
          action,
          (error) => error instanceof UsageError && /asciicast is not supported/.test(error.message),
        );
      }
      await su.submit("echo recording-continues");
      await su.waitCommand();
      assert.equal(await su.stopRecording(), path);
      await assert.rejects(su.resumeRecording(), /no recording is active/);
    });
    const cast = await readFile(path, "utf8");
    assert.equal(JSON.parse(cast.split("\n")[0]).version, version);
    assert.match(cast, /sdk-recording/);
    assert.match(cast, /recording-continues/);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
}

test("rendering settings and native assertions preserve binding parity", async () => {
  const root = mkdtempSync(join(tmpdir(), "tui-test-render-parity-"));
  const style = Object.freeze({
    font: Object.freeze({ family: "monospace" }),
    fontSize: 24,
    canvasPadding: 0,
    window: Object.freeze({ titleBar: false }),
    shadow: Object.freeze({ enabled: false }),
    cursor: Object.freeze({ blink: false, blinkIntervalMs: 250 }),
  });
  const su = TuiTest.ephemeral("parity", { style });
  try {
    await su.run(process.execPath, runtimeScript(
      "console.log('ready');setTimeout(()=>process.stdout.write('\\x1b[?25l\\x1b]10;#abcdef\\x07\\x1b]4;2;#123456\\x07'),500);process.stdin.resume()",
    ));
    await su.getByText("ready").expect();
    await Promise.all([
      su.expectCursor({ visible: false, timeout: 2000 }),
      su.expectMode("cursor_visible", false, { timeout: 2000 }),
      su.expectColors({ foreground: "#abcdef", palette: [[2, "#123456"]], timeout: 2000 }),
    ]);
    assert.deepEqual(await su.getModes(), (await su.state()).modes);
    assert.deepEqual(await su.getColors(), (await su.state()).colors);
    await assert.rejects(su.expectCursor({ visible: true, timeout: 0 }), /expectCursor/);
    await assert.rejects(su.expectMode("not_a_mode", true, { timeout: 0 }), /unknown.*mode/);
    const path = join(root, "custom.svg");
    await su.screenshot(path);
    assert.match(await readFile(path, "utf8"), /font-size="24px"/);
    await su.close();
    await assert.rejects(su.open({ shell, style: { cursor: { blinkIntervalMs: 0 } } }), /blink_interval_ms/);
    await assert.rejects(su.open({ shell, style: { fontSize: NaN } }), /finite/);
    await assert.rejects(su.open({ shell, style: { cursor: { misspelled: true } } }), /unknown rendering style/);
    await su.open({ shell, style: { fontSize: 20 } });
    await su.screenshot(path);
    assert.match(await readFile(path, "utf8"), /font-size="20px"/);
  } finally {
    await su.closeQuiet();
    rmSync(root, { recursive: true, force: true });
  }
});

test("trace retention and recording directory are configurable", async () => {
  const root = mkdtempSync(join(tmpdir(), "tui-test-auto-recording-"));
  const disabled = new TuiTest(uniqueSession("recording-disabled"), {
    recording: { directory: root, format: "cast3" },
    trace: { mode: "off", directory: join(root, "traces") },
  });
  assert.equal((await disabled.open({ shell, waitReady: false })).recording, "");
  await disabled.close();

  const always = new TuiTest(uniqueSession("recording-always"), {
    recording: { directory: root, format: "cast3" },
    trace: { mode: "on", directory: join(root, "traces") },
  });
  const opened = await always.open({ shell, waitReady: false });
  assert.ok(opened.recording.startsWith(root));
  assert.ok(existsSync(opened.recording));
  assert.equal(JSON.parse((await getRecording(always.session)).split("\n")[0]).version, 3);
  await always.close();
  await always.open({ shell, waitReady: false, recording: { directory: root, format: "cast" } });
  assert.equal(JSON.parse((await getRecording(always.session)).split("\n")[0]).version, 2);
  await always.close();
  rmSync(root, { recursive: true, force: true });
});

test("failed open recording is readable before close", async () => {
  const root = mkdtempSync(join(tmpdir(), "tui-test-failed-open-"));
  const name = uniqueSession("recording-failed-open");
  const su = new TuiTest(name, {
    recording: { directory: root },
    trace: { mode: "on-failure", directory: join(root, "traces") },
  });
  await assert.rejects(
    () =>
      su.run(process.execPath, evalArgs, {
        waitReady: true,
        timeouts: { ready: 50 },
      }),
    ExpectationError,
  );
  assert.match(await getRecording(name), /"version":2/);
  await su.close();
  rmSync(root, { recursive: true, force: true });
});

test("recording API exports styled Unicode to APNG and GIF", async () => {
  const root = mkdtempSync(join(tmpdir(), "tui-test-raster-recording-"));
  const command =
    process.platform === "win32"
      ? 'Write-Host "`e[1;3mstyled-é`e[0m"'
      : "printf '\\033[1;3mstyled-é\\033[0m\\n'";
  try {
    for (const [format, extension] of [
      ["apng", "png"],
      ["gif", "gif"],
    ]) {
      const path = join(root, `styled.${extension}`);
      await withTerminal({ shell, cols: 20, rows: 4 }, async (su) => {
        if (format === "apng") {
          const screenshotPath = join(root, "zoomed.svg");
          await su.screenshot(screenshotPath, { zoom: 0.5 });
          assert.match(
            await readFile(screenshotPath, "utf8"),
            // Follows the default style; update deliberately if a gap moves.
            /width="139" height="94" viewBox="0 0 278 188"/,
          );
        }
        await su.startRecording(path, { format, fps: 30, zoom: 0.5 });
        await su.submit(command);
        await su.waitCommand();
        await su.pauseRecording();
        await assert.rejects(su.pauseRecording(), UsageError);
        await su.resumeRecording();
        await assert.rejects(su.resumeRecording(), UsageError);
        await su.pauseRecording();
        assert.equal(await su.stopRecording(), path);
      });
      const bytes = await readFile(path);
      if (format === "apng") {
        assert.deepEqual(bytes.subarray(0, 8), Buffer.from("\x89PNG\r\n\x1a\n", "latin1"));
        assert.ok(bytes.includes(Buffer.from("acTL")));
        assert.equal(bytes.readUInt32BE(16), 278);
        assert.equal(bytes.readUInt32BE(20), 188);
      } else {
        assert.equal(bytes.subarray(0, 6).toString("ascii"), "GIF89a");
        assert.equal(bytes.readUInt16LE(6), 278);
        assert.equal(bytes.readUInt16LE(8), 188);
      }
    }
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test(
  "assertion errors contain only actionable failure details",
  async () => {
    await withTerminal({ program: [process.execPath, ...evalArgs] }, async (su) => {
      await su.getByText("ready").wait({ timeout: 2000 });
      await assert.rejects(
        su.getByText("text-that-is-not-on-screen").unique().expect({ timeout: 50 }),
        (error) =>
          error instanceof ExpectationError &&
          error.message.includes(
            "locator.expect: timed out after 50ms waiting for 'text-that-is-not-on-screen' to be visible",
          ) &&
          !error.message.includes("Terminal content:") &&
          error.details.operation === "locator.expect" &&
          error.details.terminal === undefined &&
          error.details.recent_operations === undefined,
      );
      await assert.rejects(
        su.getByText("ready").wait({ state: "hidden", timeout: 50 }),
        (error) =>
          error instanceof ExpectationError &&
          error.message.includes("timed out after 50ms waiting for 'ready' to be hidden") &&
          !error.message.includes("Terminal content:"),
      );
      await assert.rejects(
        su.expectOutput("missing"),
        (error) =>
          error instanceof ExpectationError &&
          error.message.includes("no command output tracked yet") &&
          !error.message.includes("Terminal content:"),
      );
    });
  },
);

test("a blocking native wait runs off the JS event loop", async () => {
  await withTerminal({ program: [process.execPath, ...evalArgs] }, async (su) => {
    await su.getByText("ready").wait({ timeout: 2000 });

    const timeoutMs = 300;
    const eventLoopTurn = new Promise((resolve) =>
      setTimeout(() => resolve("event-loop"), 0),
    );
    const wait = su.getByText("text-that-will-never-appear-xyz").wait({
      timeout: timeoutMs,
    });
    const first = await Promise.race([
      eventLoopTurn,
      wait.then(
        () => "wait",
        () => "wait",
      ),
    ]);

    assert.equal(first, "event-loop", "the native wait blocked the event loop");
    await assert.rejects(wait, (error) => error instanceof ExpectationError);
  });
});

test("repeated direct runtime exits retain their nonzero status", async () => {
  for (let index = 0; index < 20; index += 1) {
    const su = TuiTest.ephemeral(`direct-nonzero-${index}`);
    try {
      await su.run(process.execPath, nonzeroExitArgs);
      await su.waitExit({ timeout: 5000 });
      assert.equal((await su.state()).exited, 7);
    } finally {
      await su.closeQuiet();
    }
  }
});

test("concurrent waits do not starve filesystem work", async () => {
  const root = mkdtempSync(join(tmpdir(), "tui-test-pool-"));
  const terminals = Array.from(
    { length: 6 },
    (_, index) => TuiTest.ephemeral(`pool-${index}`),
  );
  try {
    await Promise.all(
      terminals.map((terminal) => terminal.run(process.execPath, evalArgs)),
    );
    await Promise.all(
      terminals.map((terminal) => terminal.getByText("ready").wait({ timeout: 2000 })),
    );

    const waitStart = Date.now();
    const waits = terminals.map((terminal) =>
      assert.rejects(
        terminal.getByText("text-that-will-never-appear-pool").wait({ timeout: 800 }),
        (error) => error instanceof ExpectationError,
      ),
    );
    await new Promise((resolve) => setTimeout(resolve, 50));

    const start = Date.now();
    await writeFile(join(root, "probe.txt"), "ready");
    const elapsed = Date.now() - start;

    assert.ok(elapsed < 400, `filesystem work was delayed by ${elapsed}ms`);
    await Promise.all(waits);
    assert.ok(Date.now() - waitStart < 2500);
  } finally {
    await Promise.all(terminals.map((terminal) => terminal.closeQuiet()));
    rmSync(root, { recursive: true, force: true });
  }
});

test("same-name clients share one serialized native session", async () => {
  const name = uniqueSession("same-name");
  const first = new TuiTest(name);
  const second = new TuiTest(name);
  try {
    await first.open({ shell });
    await second.submit("echo shared-native-session");
    await second.waitCommand();
    await first.getByText("shared-native-session").wait();
    assert.match(await first.text(), /shared-native-session/);

    await second.resize(101, 27);
    assert.deepEqual(await first.getSize(), { cols: 101, rows: 27 });
  } finally {
    await first.closeQuiet();
    await second.closeQuiet();
  }
});

test("abandoning a raced promise keeps later operations serialized and safe", async () => {
  const su = new TuiTest(uniqueSession("promise-abandonment"));
  try {
    await su.run(process.execPath, evalArgs);
    await su.getByText("ready").wait({ timeout: 2000 });

    const pending = su
      .getByText("never-visible-abandonment-marker").wait({ timeout: 250 })
      .then(
        () => null,
        (error) => error,
      );
    const race = await Promise.race([
      pending.then(() => "completed"),
      new Promise((resolve) => setTimeout(() => resolve("abandoned"), 25)),
    ]);
    assert.equal(race, "abandoned");

    const start = Date.now();
    const laterState = su.state();
    const error = await pending;
    assert.ok(error instanceof ExpectationError);
    const state = await laterState;
    assert.ok(Date.now() - start >= 150);
    assert.ok(state.text.includes("ready"));
    assert.match(await su.text(), /ready/);
  } finally {
    await su.closeQuiet();
  }
});

test("private packed screens retain full UTF-8 logical rows and own their bytes", async () => {
  const name = uniqueSession("packed-screen");
  const su = new TuiTest(name);
  const runtime = new NativeRuntime(name);
  const script =
    "process.stdout.write('\\x1b[31mI\\x1b[0m🙂\\x1b[38;2;1;2;3mR\\x1b[0m\\n');" +
    "setInterval(() => {}, 1000)";
  try {
    const args = typeof globalThis.Deno === "undefined" ? ["-e", script] : ["eval", script];
    const opened = await su.run(process.execPath, args);
    assert.ok(Object.hasOwn(opened, "shell_pid"));
    await su.getByText("R").wait({ timeout: 2000 });
    assert.equal((await su.state()).session_shell, null);

    const cells = await su.cells(0, 0, 10, 2);
    const indexed = cells.find((cell) => cell.char === "I");
    const rgb = cells.find((cell) => cell.char === "R");
    assert.equal(indexed?.fg, 1);
    assert.equal(rgb?.fg, "#010203");

    const first = await runtime.packedScreen(false);
    assert.ok(first.utf8 instanceof Uint8Array);
    assert.ok(first.cols > 0 && first.rows > 0);
    assert.equal(
      Object.getOwnPropertyDescriptor(first, "utf8")?.writable,
      false,
    );
    const decoder = new TextDecoder();
    const encoder = new TextEncoder();
    const logicalRows = decoder.decode(first.utf8).split("\n");
    assert.equal(logicalRows.length, first.rows);
    assert.ok(logicalRows[0].startsWith("I🙂R"));
    assert.ok(logicalRows[0].endsWith(" "));
    assert.equal(logicalRows.at(-1), " ".repeat(first.cols));
    assert.ok(encoder.encode(logicalRows[0]).byteLength > first.cols);
    assert.notEqual(first.utf8.indexOf("R".charCodeAt(0)), rgb?.x);

    first.utf8.fill(0);
    const second = await runtime.packedScreen(false);
    assert.notStrictEqual(first.utf8, second.utf8);
    assert.match(decoder.decode(second.utf8), /I🙂R/);
    const retainedBytes = Uint8Array.from(second.utf8);
    const retainedCells = structuredClone(cells);
    await su.close();
    assert.equal(first.utf8.length > 0, true);
    assert.deepEqual(Uint8Array.from(second.utf8), retainedBytes);
    assert.deepEqual(cells, retainedCells);
  } finally {
    await su.closeQuiet();
  }
});

test("locators support scoped text matches and style assertions", async () => {
  const su = new TuiTest(uniqueSession("text-locators"));
  const script =
    "process.stdout.write('Settings One\\n  Save\\nSettings Two\\n  Save\\n\\x1b[1mWarning\\x1b[0m\\n\\x1b[1mPart\\x1b[0mial\\n');" +
    "setInterval(() => {}, 1000)";
  try {
    await su.run(process.execPath, runtimeScript(script));
    await su.getByText("Warning").wait({ timeout: 2000 });
    const matches = await su
      .getByText("Settings")
      .getByText("Save", {
        whitespace: "normalize",
        direction: "after",
      })
      .locations();
    assert.equal(matches.length, 2);
    assert.equal(matches[0].start.row, 1);
    assert.equal(matches[0].start.column, 2);
    assert.equal(matches[1].start.row, 3);
    assert.equal(
      (
        await su
          .getByText("Save")
          .first()
          .getByText("Settings", { direction: "before" })
          .unique()
          .location()
      ).start.row,
      0,
    );
    assert.equal(
      (
        await su
          .getByStyle({ bold: true })
          .getByText("Save", { direction: "before" })
          .last()
          .location()
      ).start.row,
      3,
    );
    await su
      .getByText("Warning")
      .getByStyle({ bold: true })
      .unique()
      .expect();
    await assert.rejects(
      su
        .getByText("Warning")
        .getByStyle({ bold: false })
        .unique()
        .expect({ timeout: 20 }),
      (error) =>
        error instanceof ExpectationError &&
        error.message.includes("waiting for 'style' to be visible"),
    );
    await su
      .getByStyle({ bold: true })
      .getByText("Part")
      .unique()
      .expect();
    await assert.rejects(
      su
        .getByText("Partial")
        .getByStyle({ bold: true })
        .expect({ timeout: 20 }),
      (error) => error instanceof ExpectationError,
    );
  } finally {
    await su.closeQuiet();
  }
});

test("nested text and style clicks retain their full query and resolved input", async () => {
  const program = "process.stdout.write('Review deployment\\r\\n\\x1b[36mView connection\\x1b[0m\\r\\nHelp: View connection\\r\\n'); setInterval(() => {}, 1000)";
  const directory = mkdtempSync(join(tmpdir(), "tui-test-input-evidence-"));
  await withTerminal({
    program: [process.execPath, evalArgs[0], program],
    waitReady: false,
    artifacts: { dir: directory, onFailure: "text" },
  }, async (terminal) => {
    await terminal.getByText("Review deployment").wait({ timeout: 3000 });
    await terminal
      .getByText("Review deployment")
      .getByText("View connection", { direction: "after" })
      .getByStyle({ foreground: "6" })
      .click();

    await assert.rejects(
      terminal.getByText("missing diagnostic marker").expect({ timeout: 0 }),
      (error) => {
        assert(error instanceof ExpectationError);
        assert.equal(error.details.recent_operations, undefined);
        const report = JSON.parse(readFileSync(error.artifact.manifest, "utf8"));
        const click = report.recent_operations.find((operation) => operation.name === "locator.click");
        assert(click);
        const query = click.expectation.query;
        assert.equal(query.selector.kind, "style");
        assert.equal(query.selector.selector.style.foreground, "6");
        assert.equal(query.within.selector.selector.text, "View connection");
        assert.equal(query.within.direction, "after");
        assert.equal(query.within.within.selector.selector.text, "Review deployment");
        assert.deepEqual(click.input.arguments.target, { kind: "locator" });
        assert.deepEqual(click.input.mouse_position, { column: 7, row: 1 });
        assert.deepEqual(click.input.sent_bytes, [...new TextEncoder().encode("\x1b[<0;8;2M\x1b[<0;8;2m")]);
        return true;
      },
    );
  }).finally(() => rmSync(directory, { recursive: true, force: true }));
});

test("get-by locators are lazy, chainable, and actionable", async () => {
  const su = new TuiTest(uniqueSession("reusable-text-locators"));
  const script =
    typeof globalThis.Deno === "undefined"
      ? "setTimeout(() => process.stdout.write('item outside\\n\\x1b[1mitem item\\x1b[0m\\n'), 200); setInterval(() => {}, 1000)"
      : "setTimeout(() => Deno.stdout.writeSync(new TextEncoder().encode('item outside\\n\\x1b[1mitem item\\x1b[0m\\n')), 200); setInterval(() => {}, 1000)";
  const args = typeof globalThis.Deno === "undefined" ? ["-e", script] : ["eval", script];
  try {
    await su.run(process.execPath, args);
    const locator = su.getByText("item");
    assert.throws(() => locator.nth(-1), /non-negative integer/);
    assert.throws(
      () => su.getByText("item", { occurrence: "last" }),
      /select locator occurrences with/,
    );
    assert.throws(
      () => locator.expect({ style: { bold: true } }),
      /refine the locator with getByStyle/,
    );
    assert.throws(() => su.getByStyle({}), /at least one style/);

    const waited = await locator.wait({ timeout: 2000 });
    assert.strictEqual(waited, locator);
    assert.equal(await locator.count(), 3);
    await locator.any().expect({ timeout: 20 });
    await locator.expect({ timeout: 20 });
    await locator.first().expect({ timeout: 20 });
    await locator.last().expect({ timeout: 20 });
    await locator.nth(2).expect({ timeout: 20 });
    await locator.nth(3).expect({ not: true, timeout: 20 });
    await su
      .getByText("missing-item")
      .unique()
      .expect({ not: true, timeout: 20 });
    await assert.rejects(
      locator.unique().expect({ timeout: 20 }),
      (error) => error instanceof ExpectationError,
    );
    await assert.rejects(
      locator.unique().expect({ not: true, timeout: 20 }),
      (error) =>
        error instanceof ExpectationError &&
        error.message.includes("found 3"),
    );
    await assert.rejects(
      locator.first().expect({ not: true, timeout: 20 }),
      (error) => error instanceof ExpectationError,
    );
    const nested = su
      .getByText("item item")
      .getByStyle({ bold: true })
      .getByText("tem");
    await nested.wait({ timeout: 2000 });
    assert.equal(await nested.count(), 2);
    assert.equal(
      await su.getByStyle({ bold: true }).getByText("item").count(),
      2,
    );

    const items = await locator.all();
    assert.equal(items.length, 3);
    assert.equal((await items[0].location()).start.column, 0);
    assert.equal((await items[1].location()).start.row, 1);
    assert.equal((await locator.last().location()).start.column, 5);
    await assert.rejects(
      locator.unique().locations(),
      (error) => error instanceof ExpectationError,
    );
    await assert.rejects(
      su.getByText("missing-item").location(),
      (error) =>
        error instanceof ExpectationError &&
        !error.message.includes("Terminal content:") &&
        error.details.locator.selectors.includes("missing-item"),
    );

    await nested.highlight();
    await nested.first().click({ timeout: 2000 });
    await nested.first().expect();

    await su.getByText("item").wait({ timeout: 2000 });
    await su.getByText("item").first().highlight();
  } finally {
    await su.closeQuiet();
  }
});

test("link locators compose cell sets and filter whole candidates", async () => {
  const uri = "https://example.com";
  const output = `\x1b[1mA\x1b]8;;${uri}\x1b\\B\x1b[22mC\x1b]8;;\x1b\\\r\n` +
    `\x1b]8;;${uri}\x1b\\\x1b[1mA\x1b[22m \x1b[1mB\x1b[0m\x1b]8;;\x1b\\\r\n`;
  for (const backend of ["alacritty", "ghostty", "rio", "xtermjs"]) {
    const su = new TuiTest(uniqueSession("link-composition"), { backend });
    try {
      const script = `setTimeout(() => process.stdout.write(${JSON.stringify(output)}), 150);setInterval(() => {}, 1000)`;
      await su.run(process.execPath, runtimeScript(script));
      const row = su.getByText("ABC");
      const bold = su.getByStyle({ bold: true });
      const link = su.getByLink(uri);
      const intersection = row.and(bold).and(link);
      await intersection.wait({ timeout: 3000 });
      assert.equal((await intersection.location()).text, "B", backend);
      assert.deepEqual((await intersection.locations())[0].spans, [{ row: 0, start: 1, end: 2 }]);
      assert.equal((await row.and(bold).or(row.and(link)).location()).text, "ABC");
      assert.equal((await row.filter({ has: link, hasNot: su.getByText("absent") }).location()).text, "ABC");
      assert.equal(await row.filter({ hasNot: link }).count(), 0);
      assert.equal(await row.getByLink(uri).count(), 0);
      assert.equal(await row.getByLink("").count(), 0);
      assert.equal(await su.getByText("AB").filter({ has: su.getByText("C") }).count(), 0);
      const spaced = su.getByText("A B");
      assert.equal((await spaced.getByStyle({ bold: true }).getByLink(uri).location()).text, "A B");
      const pieces = spaced.and(bold).and(link);
      assert.deepEqual((await pieces.locations()).map(match => match.text), ["A", "B"]);
      await assert.rejects(pieces.location(), /match once/);
      await intersection.click({ timeout: 100 });
      await intersection.highlight({ timeout: 100 });
      assert.equal((await (await pieces.all())[1].location()).text, "B");
      await intersection.expect({ timeout: 100 });
    } finally {
      await su.closeQuiet();
    }
  }
});

test("panic containment rejects as InternalError and Node keeps running", async () => {
  const name = uniqueSession("panic-probe");
  const runtime = new NativeRuntime(name);
  const client = new TuiTest(name);
  await assert.rejects(
    runtime.panicProbe(),
    (error) =>
      error instanceof InternalError &&
      error.message.includes("intentional native panic probe"),
  );

  try {
    await runtime.run({ program: process.execPath, args: evalArgs });
    await client.getByText("ready").wait({ timeout: 2000 });
    assert.match(await runtime.text(), /ready/);
  } finally {
    await runtime.close();
  }
});

test("typed mouse and signal operations execute against a real program", async () => {
  const su = new TuiTest(uniqueSession("typed-input-signal"));
  try {
    await su.run(process.execPath, evalArgs);
    await su.getByText("ready").wait({ timeout: 2000 });
    await su.mouse.move(1, 1);
    await su.mouse.down(1, 1);
    await su.mouse.up(1, 1);
    await su.mouse.drag(1, 1, 2, 2);
    await su.mouse.scroll("down", { amount: 1 });
    await su.mouse.click(1, 1);
    await su.signal("KILL");
    await su.waitExit({ timeout: 5000 });
    const state = await su.state();
    assert.match(state.text, /ready/);
    if (process.platform === "win32") {
      assert.equal(state.exit_signal, null);
    } else {
      assert.equal(typeof state.exit_signal, "string");
    }
    await su.close();
    await assert.rejects(su.state(), (error) => error instanceof NoSessionError);
  } finally {
    await su.closeQuiet();
  }
});

test("ghostty backend preserves blink", async () => {
  const su = new TuiTest(uniqueSession("ghostty-blink"), {
    backend: "ghostty",
  });
  try {
    await su.run(
      process.execPath,
      runtimeScript("process.stdout.write('\\u001b[5mX\\u001b[0m'); setInterval(() => {}, 1000)"),
      { cols: 10, rows: 2 },
    );
    await su.getByText("X").wait({ timeout: 5000 });
    assert.equal((await su.cells(0, 0))[0].blink, true);
  } finally {
    await su.closeQuiet();
  }
});

test("closeAll interrupts in-flight waits and closes every process-local session", async () => {
  const terminals = [
    new TuiTest(uniqueSession("close-all-a")),
    new TuiTest(uniqueSession("close-all-b")),
  ];
  await Promise.all(terminals.map((terminal) => terminal.run(process.execPath, evalArgs)));
  await Promise.all(
    terminals.map((terminal) => terminal.getByText("ready").wait({ timeout: 2000 })),
  );

  const waiting = terminals[0]
    .getByText("never-visible-close-all-marker").wait({ timeout: 30_000 })
    .then(
      () => null,
      (error) => error,
    );
  await new Promise((resolve) => setTimeout(resolve, 100));
  const start = Date.now();
  await closeAll();
  assert.ok(Date.now() - start < 2000);
  assert.ok((await waiting) instanceof ExpectationError);

  const open = await sessions();
  for (const terminal of terminals) {
    assert.ok(!open.includes(terminal.session));
    await assert.rejects(
      terminal.state(),
      (error) => error instanceof NoSessionError,
    );
  }
});

test("sessions lists an open session", async () => {
  const su = new TuiTest(uniqueSession("nodetest"));
  await su.open({ shell });
  try {
    const names = await sessions();
    assert.ok(names.includes(su.session));
  } finally {
    await su.closeQuiet();
  }
});

test("close evicts the session and retains its recording", async () => {
  const name = uniqueSession("recording");
  const directory = mkdtempSync(join(tmpdir(), "tui-test-retained-trace-"));
  const session = new TuiTest(name, { trace: { mode: "on", directory } });
  try {
    await session.open({ shell });
    await session.submit("echo retained-recording");
    await session.waitCommand();
    await session.close();

    assert.ok(!(await sessions()).includes(name));
    await assert.rejects(session.state(), (error) => error instanceof NoSessionError);
    assert.match(await getRecording(name), /retained-recording/);
    await assert.rejects(
      getRecording(uniqueSession("missing-recording")),
      (error) => error instanceof NoSessionError,
    );
  } finally {
    await session.closeQuiet();
    rmSync(directory, { recursive: true, force: true });
  }
});

test("withTerminal retains traces according to the final test outcome", async () => {
  const root = mkdtempSync(join(tmpdir(), "tui-test-trace-outcomes-"));
  try {
    for (const [mode, failed] of [["on-failure", false], ["on-failure", true], ["on", false]]) {
      const directory = join(root, `${mode}-${failed}`);
      const run = () => withTerminal({
        program: [process.execPath, ...evalArgs],
        waitReady: false,
        trace: { mode, directory },
      }, async (terminal) => {
        await terminal.getByText("ready").wait();
        if (failed) throw new Error("external test failure");
        for (let index = 0; index < 2; index++) {
          await assert.rejects(terminal.getByText("missing expected marker").expect({ timeout: 0 }), ExpectationError);
        }
      });
      if (failed) await assert.rejects(run, /external test failure/);
      else await run();
      const bundles = await readdir(directory);
      if (mode === "on-failure" && !failed) {
        assert.deepEqual(bundles, []);
      } else {
        assert.equal(bundles.length, 1);
        const bundle = join(directory, bundles[0]);
        const manifest = JSON.parse(await readFile(join(bundle, "trace.json"), "utf8"));
        assert.equal(manifest.outcome, failed ? "failed" : "passed");
        assert.match(await readFile(join(bundle, "session.cast"), "utf8"), /"version":2/);
        assert.ok(existsSync(join(bundle, "trace.html")));
        assert.ok(existsSync(join(bundle, "trace.md")));
      }
    }
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("any shared handle can close a reopened named session", async () => {
  const name = uniqueSession("shared-close");
  const first = new TuiTest(name);
  const second = new TuiTest(name);
  try {
    await first.open({ shell });
    await first.close();
    await second.open({ shell });
    await first.close();
    assert.ok(!(await sessions()).includes(name));
  } finally {
    await second.closeQuiet();
  }
});

test("snapshot lands in the client cwd", async () => {
  const snapRoot = mkdtempSync(join(tmpdir(), "tui-test-snap-"));
  const name = `snap-${basename(snapRoot)}`;
  const original = process.cwd();
  try {
    await withTerminal({ shell }, async (su) => {
      await su.submit("echo snapshot-marker");
      await su.waitCommand();
      await su.waitIdle();
      process.chdir(snapRoot);
      const status = await su.expectSnapshot(name);
      assert.equal(status, "written");
      assert.ok(existsSync(join(snapRoot, "__snapshots__", `${name}.snap`)));
      assert.ok(!existsSync(join(original, "__snapshots__", `${name}.snap`)));
      assert.equal(await su.expectSnapshot(name), "passed");
    });
  } finally {
    process.chdir(original);
    rmSync(snapRoot, { recursive: true, force: true });
  }
});
