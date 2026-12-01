// Build the Windows panel before Tauri packages its runtime into the NSIS installer.
const path = require("node:path");
const { spawnSync } = require("node:child_process");

const root = path.resolve(__dirname, "..");
const [, , ...args] = process.argv;
function run(program, parameters) {
  const result = spawnSync(program, parameters, { cwd: root, stdio: "inherit" });
  if (result.error) {
    console.error(result.error.message);
    process.exit(1);
  }
  if (result.status !== 0) process.exit(result.status ?? 1);
}

if (process.platform === "win32") {
  run("dotnet", ["publish", "winui/DeskCast.Panel.csproj", "-c", "Release", "-r", "win-x64", "-o", "winui/publish"]);
  args.push("--config", JSON.stringify({ bundle: { resources: { "../winui/publish/": "winui/" } } }));
}
run(process.execPath, [path.join(root, "node_modules", "@tauri-apps", "cli", "tauri.js"), "build", ...args]);
