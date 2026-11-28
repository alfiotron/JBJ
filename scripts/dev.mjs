// Starts `tauri dev` with the Vite dev server on the port given by PORT (default 1420).
import { spawn } from "node:child_process";

const port = process.env.PORT || "1420";
const config = JSON.stringify({ build: { devUrl: `http://localhost:${port}` } });
const bin = process.platform === "win32" ? "npx.cmd" : "npx";

const child = spawn(bin, ["tauri", "dev", "--config", config], {
  stdio: "inherit",
  env: { ...process.env, PORT: port },
  shell: process.platform === "win32",
});
child.on("exit", (code) => process.exit(code ?? 0));
