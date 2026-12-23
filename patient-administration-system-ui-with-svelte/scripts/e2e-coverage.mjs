// How much of the web UI the browser tests run (FND-69). `just e2e-coverage` builds with source maps
// (PAS_UI_SOURCEMAP=1), runs the mocked browser suite with E2E_COVERAGE=1, and then this:
//
//   node scripts/e2e-coverage.mjs [--missing]
//
// V8 says which characters of each built file ran, on the server (NODE_V8_COVERAGE) and in the browser
// (tests/e2e/support/test.ts). The source maps say which source line each came from. A line counts as run when any
// of its code ran on either side. A built file that was never loaded counts, with nothing run.
import { readdirSync, readFileSync, statSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const DIGITS = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/** The segments of a source map: [line, column, source, source line], all from 0. */
export function segments(mappings) {
  const out = [];
  let source = 0;
  let sourceLine = 0;
  mappings.split(";").forEach((row, line) => {
    let column = 0;
    for (const segment of row.split(",")) {
      if (!segment) continue;
      const fields = [];
      let value = 0;
      let shift = 0;
      for (const c of segment) {
        const digit = DIGITS.indexOf(c);
        value += (digit & 31) << shift;
        shift += 5;
        if (digit & 32) continue;
        fields.push(value & 1 ? -(value >> 1) : value >> 1);
        value = 0;
        shift = 0;
      }
      column += fields[0];
      if (fields.length < 4) continue;
      source += fields[1];
      sourceLine += fields[2];
      out.push([line, column, source, sourceLine]);
    }
  });
  return out;
}

/** Which characters ran, for one script of one V8 report: an inner range overrides the one around it. */
export function ran(length, functions) {
  const run = new Uint8Array(length).fill(1);
  const ranges = functions.flatMap((f) => f.ranges);
  ranges.sort((a, b) => a.startOffset - b.startOffset || b.endOffset - a.endOffset);
  for (const r of ranges) run.fill(r.count > 0 ? 1 : 0, r.startOffset, r.endOffset);
  return run;
}

/** Adds one built file to `lines`: source file → line → whether it ran. */
export function add(lines, code, map, run, sourceOf) {
  const starts = [0];
  for (let i = code.indexOf("\n"); i >= 0; i = code.indexOf("\n", i + 1)) starts.push(i + 1);
  for (const [line, column, source, sourceLine] of segments(map.mappings)) {
    const file = sourceOf(map.sources[source]);
    if (!file) continue;
    const of = lines.get(file) ?? lines.set(file, new Map()).get(file);
    const did = run ? run[starts[line] + column] === 1 : false;
    of.set(sourceLine + 1, (of.get(sourceLine + 1) ?? false) || did);
  }
}

const files = (dir) =>
  readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    return statSync(path).isDirectory() ? files(path) : [path];
  });

/** The part of the UI a source file belongs to. */
const group = (file) =>
  file.startsWith("src/routes/")
    ? "pages"
    : file.startsWith("src/lib/server/")
      ? "server library"
      : "shared code and components";

function main() {
  const reports = [];
  for (const side of ["server", "client"]) {
    let found = [];
    try {
      found = files(`test-results/coverage/${side}`).filter((f) => f.endsWith(".json"));
    } catch {
      // Said below, with the other side's.
    }
    if (!found.length) {
      console.error(`no ${side} coverage in test-results/coverage: run \`just e2e-coverage\``);
      process.exit(2);
    }
    for (const f of found) {
      for (const s of JSON.parse(readFileSync(f, "utf8")).result) {
        let path;
        if (side === "client") path = join("build/client", s.url);
        else if (s.url.startsWith("file:")) path = relative(".", fileURLToPath(s.url));
        if (path?.startsWith("build/")) reports.push([path, s.functions]);
      }
    }
  }
  const byFile = new Map();
  for (const [path, functions] of reports) (byFile.get(path) ?? byFile.set(path, []).get(path)).push(functions);

  const lines = new Map();
  let maps = 0;
  for (const built of files("build").filter((f) => f.endsWith(".js"))) {
    let map;
    try {
      map = JSON.parse(readFileSync(`${built}.map`, "utf8"));
    } catch {
      continue;
    }
    maps += 1;
    const code = readFileSync(built, "utf8");
    const sourceOf = (source) => {
      const file = relative(".", resolve(dirname(built), map.sourceRoot ?? "", source ?? ""));
      const at = file.lastIndexOf("src/");
      const own = !file.includes("node_modules") && at >= 0 ? file.slice(at) : "";
      return /^src\/.*\.(ts|svelte|js)$/.test(own) ? own : undefined;
    };
    let run;
    for (const functions of byFile.get(built) ?? []) {
      const once = ran(code.length, functions);
      if (run) once.forEach((v, i) => (run[i] |= v));
      else run = once;
    }
    add(lines, code, map, run, sourceOf);
  }
  if (!maps) {
    console.error("the build has no source maps: build with PAS_UI_SOURCEMAP=1");
    process.exit(2);
  }

  const totals = new Map();
  const missing = [];
  for (const [file, of] of lines) {
    const hit = [...of.values()].filter(Boolean).length;
    for (const name of [group(file), "**total**"]) {
      const t = totals.get(name) ?? totals.set(name, [0, 0]).get(name);
      t[0] += hit;
      t[1] += of.size;
    }
    if (hit < of.size) missing.push([of.size - hit, hit, of.size, file]);
  }
  const share = (hit, all) => `${((100 * hit) / all).toFixed(1)}%`;
  if (process.argv.includes("--missing")) {
    missing.sort((a, b) => b[0] - a[0] || a[3].localeCompare(b[3]));
    for (const [n, hit, all, file] of missing) console.log(`${n} ${share(hit, all)} ${file}`);
    return;
  }
  console.log("| Part of the web UI | Lines run | Lines | Share |\n|---|---:|---:|---:|");
  const order = [...totals].sort(
    (a, b) => Number(a[0] === "**total**") - Number(b[0] === "**total**") || a[0].localeCompare(b[0]),
  );
  for (const [name, [hit, all]] of order) console.log(`| ${name} | ${hit} | ${all} | ${share(hit, all)} |`);
}

if (process.argv[1] === fileURLToPath(import.meta.url)) main();
