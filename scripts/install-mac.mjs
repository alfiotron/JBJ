// Legato's Run button (npm start): builds the release app, makes the DMG and opens it once,
// so JBJ can be dragged into Applications.
// The DMG is made here with `hdiutil create -srcfolder` instead of Tauri's dmg bundler: that
// one mounts the image in the Finder while it builds it, so the disk appeared, closed and
// appeared again. If macOS refuses to create the disk image (hdiutil blocked, e.g. in a
// sandboxed run), it shows JBJ.app in the Finder instead.
// On Windows/Linux it falls back to development mode.
import { spawnSync, spawn } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, rmSync, readFileSync, symlinkSync } from "node:fs";
import { join, resolve } from "node:path";

const root = resolve(import.meta.dirname, "..");
const npx = process.platform === "win32" ? "npx.cmd" : "npx";

function showApp(app, why) {
  console.log(`\n${why}\nShowing JBJ.app in the Finder: drag it into Applications.\n${app}`);
  const shown = spawnSync("open", ["-R", app], { stdio: "inherit" });
  process.exit(shown.status ?? 0);
}

if (process.platform !== "darwin") {
  console.log("Not on macOS: starting JBJ in development mode (npm run dev:app).");
  const child = spawn(npx, ["tauri", "dev"], { cwd: root, stdio: "inherit", shell: process.platform === "win32" });
  child.on("exit", (code) => process.exit(code ?? 0));
} else {
  const { version } = JSON.parse(readFileSync(join(root, "src-tauri", "tauri.conf.json"), "utf8"));
  console.log(`Building JBJ ${version} (release)… the first build takes a few minutes.`);
  const build = spawnSync(npx, ["tauri", "build", "--bundles", "app", "--ci"], { cwd: root, stdio: "inherit" });
  const bundle = join(root, "src-tauri", "target", "release", "bundle");
  const app = join(bundle, "macos", "JBJ.app");
  if (build.status !== 0 || !existsSync(app)) {
    console.error("\nThe build failed: see the messages above.");
    process.exit(build.status || 1);
  }

  // disk image: JBJ.app + a link to Applications
  const stage = join(bundle, "dmg-stage");
  const dir = join(bundle, "dmg");
  const arch = process.arch === "arm64" ? "aarch64" : "x64";
  const dmg = join(dir, `JBJ_${version}_${arch}.dmg`);
  rmSync(stage, { recursive: true, force: true });
  mkdirSync(stage, { recursive: true });
  mkdirSync(dir, { recursive: true });
  const copied = spawnSync("ditto", [app, join(stage, "JBJ.app")], { stdio: "inherit" });
  if (copied.status !== 0) showApp(app, "The app is built but could not be copied for the DMG.");
  symlinkSync("/Applications", join(stage, "Applications"));
  // the printable user guides travel with the installer (npm run guide:pdf makes them)
  for (const [file, name] of [["Guida_utente_JBJ.pdf", "JBJ - Guida utente.pdf"], ["JBJ_User_Guide.pdf", "JBJ - User guide.pdf"]]) {
    const pdf = join(root, "docs", file);
    if (existsSync(pdf)) copyFileSync(pdf, join(stage, name));
    else console.warn(`warning: docs/${file} missing (npm run guide:pdf): not in the DMG`);
  }
  console.log("Making the DMG…");
  const made = spawnSync("hdiutil", ["create", "-volname", "JBJ", "-srcfolder", stage, "-fs", "HFS+", "-format", "UDZO", "-ov", dmg], { stdio: "inherit" });
  rmSync(stage, { recursive: true, force: true });
  if (made.status !== 0) showApp(app, "The app is built but the DMG could not be created (macOS refused hdiutil).");

  // a JBJ disk left open by an earlier run would make the new one appear as "JBJ 1"
  if (existsSync("/Volumes/JBJ")) spawnSync("hdiutil", ["detach", "/Volumes/JBJ", "-quiet"], { stdio: "inherit" });

  console.log(`\nDMG ready: ${dmg}\nOpening it: drag JBJ into Applications (replace the old copy if asked).`);
  const opened = spawnSync("open", [dmg], { stdio: "inherit" });
  process.exit(opened.status ?? 0);
}
