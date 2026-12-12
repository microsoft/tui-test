import { TuiTest } from "@microsoft/tui-test";

for (const backend of ["alacritty", "ghostty", "rio", "xtermjs"]) {
  const terminal = TuiTest.ephemeral("terminal-controls", { backend });
  try {
    await terminal.run(process.execPath, ["-e", `
      process.stdin.setRawMode(true);
      process.stdin.resume();
      process.stdin.on("data", data => {
        if (data.toString().includes("example-reply")) {
          process.stdout.write("\\x1b[32mCONTROLLED_REPLY_OK\\x1b[0m\\n");
          process.exit(0);
        }
      });
      process.stdout.write("\\x1b[?u");
    `], {
      terminal: {
        rawOutputLimit: 4096,
        queryResponses: [{ query: "\x1b[?u", responses: ["example-reply"] }],
      },
    });
    await terminal.getByText("CONTROLLED_REPLY_OK").getByStyle({ foreground: "2" }).expect();
    await terminal.waitExit();
    const observation = await terminal.observe();
    console.log(JSON.stringify({
      backend,
      exitCode: observation.state.exited,
      rawBytes: observation.rawOutput.data.length,
      text: observation.state.text.trim(),
    }));
  } finally {
    await terminal.close();
  }
}
