// The system's save panel, for the logs and the tables.
import { exec, writeTextFile } from "herdr";

/** Writes `text` where the panel says; the path, or null when it was cancelled. Throws in words when it can't. */
export async function saveAs(prompt, name, text) {
  const r = await exec("/usr/bin/osascript", ["-e", "on run argv", "-e", "activate",
    "-e", "return POSIX path of (choose file name with prompt (item 1 of argv) default name (item 2 of argv))",
    "-e", "end run", prompt, name], { timeout: 600000 });
  const path = r.stdout.replace(/\n$/, "");
  if (r.code !== 0 && /-128/.test(r.stderr)) return null;
  if (r.code !== 0) throw new Error(`The save panel failed: ${r.stderr}`);
  if (!path) return null;
  // the panel asked before replacing a file, whatever its size: a new one takes its place whole
  const part = `${path.slice(0, path.lastIndexOf("/") + 1)}.kommand-${Date.now()}.part`;
  await writeTextFile(part, text, null);
  const moved = await exec("/bin/mv", ["-f", part, path]);
  if (moved.code !== 0) { await exec("/bin/rm", ["-f", part]); throw new Error(moved.stderr); }
  return path;
}
