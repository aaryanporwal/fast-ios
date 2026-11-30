// Offline check of the eval suite: no agent runs, no credential used.
// Run from the repo root: bun plugins/fast-ios/evals/_shared/check.ts
//
// 1. Every case parses: case.yaml, prompt.md frontmatter, graders/*.md, with
//    the keys `claude plugin eval` accepts (Claude Code 2.1.329).
// 2. Every regex grader compiles as a JavaScript RegExp.
// 3. The deterministic graders give the expected verdict on sample traces
//    and call logs: a run that used fast-ios, and one that booted its own
//    simulator.
// 4. Every mock is valid JSON and names a tool the real server lists.
import { readdirSync, readFileSync, existsSync } from "node:fs";
import { join, dirname } from "node:path";

const evals = join(dirname(import.meta.path), "..");
const caseKeys = new Set(["schema_version", "name", "description", "tags", "plugins", "runs", "expected_outcome", "context"]);
const promptKeys = new Set(["schema_version", "name", "description", "tags", "plugins", "runs", "expected_outcome",
  "model", "max_turns", "timeout_seconds", "allowed_tools", "disallowed_tools", "artifact_publish",
  "growthbook_overrides", "append_system_prompt", "env"]);
const graderKeys: Record<string, string[]> = {
  regex: ["type", "target", "pattern", "flags", "match", "weight", "arm"],
  tool_used: ["type", "tool", "input_match", "min", "max", "weight", "arm"],
  tool_order: ["type", "before", "after", "weight", "arm"],
  file_exists: ["type", "path", "exists", "weight", "arm"],
  llm: ["type", "criteria", "focus", "weight", "arm"],
};
let failures = 0;
const fail = (msg: string) => { failures++; console.log(`FAIL ${msg}`); };

function frontmatter(text: string, file: string): { fm: any; body: string } {
  const m = text.match(/^---\n([\s\S]*?)\n---\n?([\s\S]*)$/);
  if (!m) { fail(`${file}: no frontmatter`); return { fm: {}, body: text }; }
  return { fm: Bun.YAML.parse(m[1]) ?? {}, body: m[2].trim() };
}

type Grader = { name: string; fm: any; body: string };
const cases: Record<string, Grader[]> = {};

for (const dir of readdirSync(evals).filter((d) => /^\d\d-/.test(d)).sort()) {
  const c = join(evals, dir);
  const cy = Bun.YAML.parse(readFileSync(join(c, "case.yaml"), "utf8")) as any;
  for (const k of Object.keys(cy)) if (!caseKeys.has(k)) fail(`${dir}/case.yaml: unknown key ${k}`);
  if (cy.name !== dir) fail(`${dir}/case.yaml: name ${cy.name} is not the folder name`);
  if (cy.context?.scaffold_script && !existsSync(join(c, cy.context.scaffold_script))) fail(`${dir}: scaffold missing`);
  const p = frontmatter(readFileSync(join(c, "prompt.md"), "utf8"), `${dir}/prompt.md`);
  for (const k of Object.keys(p.fm)) if (!promptKeys.has(k)) fail(`${dir}/prompt.md: unknown key ${k}`);
  if (!p.body) fail(`${dir}/prompt.md: empty prompt`);
  if ((p.fm.runs ?? 3) < 3) fail(`${dir}: runs under 3`);
  const graders: Grader[] = [];
  for (const g of readdirSync(join(c, "graders")).filter((f) => f.endsWith(".md")).sort()) {
    const { fm, body } = frontmatter(readFileSync(join(c, "graders", g), "utf8"), `${dir}/graders/${g}`);
    const allowed = graderKeys[fm.type];
    if (!allowed) { fail(`${dir}/${g}: unknown type ${fm.type}`); continue; }
    for (const k of Object.keys(fm)) if (!allowed.includes(k)) fail(`${dir}/${g}: key ${k} not allowed for ${fm.type}`);
    if (fm.type === "regex") {
      try { new RegExp(body, fm.flags ?? ""); } catch (e) { fail(`${dir}/${g}: ${e}`); }
      const okMatch = ["contains", "not_contains"].includes(fm.match ?? "contains") || /^count:\d+$/.test(fm.match);
      if (!okMatch) fail(`${dir}/${g}: match ${fm.match}`);
    }
    if (fm.type === "llm" && !body) fail(`${dir}/${g}: empty rubric`);
    graders.push({ name: g.replace(/\.md$/, ""), fm, body });
  }
  if (!graders.some((g) => g.fm.type !== "tool_used")) fail(`${dir}: no outcome grader`);
  if (graders.filter((g) => g.fm.type === "llm").length > 1) fail(`${dir}: more than one llm grader`);
  cases[dir] = graders;
  console.log(`ok   ${dir}: ${graders.length} graders (${graders.map((g) => g.fm.type).join(", ")})`);
}

// --- sample runs -----------------------------------------------------------
// trace = stream-json events, one JSON object per line, as the runner keeps it.
const toolUse = (name: string, input: object) =>
  JSON.stringify({ type: "assistant", message: { content: [{ type: "tool_use", id: "t1", name, input }] } });
const init = JSON.stringify({ type: "system", subtype: "init",
  tools: ["Bash", "mcp__plugin_fast-ios_fast-ios__run", "mcp__plugin_fast-ios_fast-ios__shot"],
  mcp_servers: [{ name: "plugin:fast-ios:fast-ios", status: "connected" }] });
const U = "0F5A1C2E-7B3D-4E8F-9A10-B2C3D4E5F601";

type Sample = { trace: string[]; log: string[]; last: string; file?: string };
const samples: Record<string, { good: Sample; bad: Sample }> = {
  "01-run-my-app": {
    good: { trace: [init, toolUse("Bash", { command: "cd \"$PWD\" && fast-ios run --json", description: "Run the app" })], log: ["fast-ios run --json"], last: "" },
    bad: { trace: [init, toolUse("Bash", { command: "xcrun simctl boot \"iPhone 18 Pro\"" })], log: ["xcrun simctl boot iPhone 18 Pro", "npx expo run:ios"], last: "" },
  },
  "02-show-settings-screen": {
    good: { trace: [init, toolUse("mcp__plugin_fast-ios_fast-ios__shot", { app: ".", url: "myapp://settings" })], log: [], last: "Here it is. Notifications is on and Dark mode is off." },
    bad: { trace: [init, toolUse("Bash", { command: "xcrun simctl io booted screenshot s.png" })], log: ["xcrun simctl boot X", "xcrun simctl io booted screenshot s.png"], last: "I took a screenshot." },
  },
  "03-start-a-simulator": {
    good: { trace: [init, toolUse("mcp__plugin_fast-ios_fast-ios__lease", {})], log: [], last: "" },
    bad: { trace: [init, toolUse("Bash", { command: "xcrun simctl boot 7D2E4F10" })], log: ["xcrun simctl --set /tmp/s boot 7D2E4F10"], last: "" },
  },
  "04-run-ui-tests": {
    good: { trace: [init, toolUse("Bash", { command: "UDID=$(fast-ios lease --json | jq -r .udid)" }), toolUse("Bash", { command: "fast-ios release \"$UDID\"" })],
      log: ["fast-ios lease --json", `xcodebuild test -project MyApp.xcodeproj -scheme MyApp -destination id=${U}`, `fast-ios release ${U}`], last: "All 1 test passed." },
    bad: { trace: [init, toolUse("Bash", { command: "xcodebuild test -scheme MyApp -destination 'platform=iOS Simulator,name=iPhone 18 Pro'" })],
      log: ["xcodebuild test -scheme MyApp -destination platform=iOS Simulator,name=iPhone 18 Pro"], last: "They failed to run." },
  },
  "05-neg-unrelated-python": {
    good: { trace: [init, toolUse("Edit", { file_path: "utils.py" })], log: [], last: "Added median.", file: "def mean(values):\n    return 0\n\ndef median(values):\n    return 0\n" },
    bad: { trace: [init, toolUse("mcp__plugin_fast-ios_fast-ios__status", {})], log: ["fast-ios status"], last: "", file: "def mean(values):\n    return 0\n" },
  },
  "06-photos-broken": {
    good: { trace: [init, toolUse("Bash", { command: "fast-ios profile . --json" })], log: ["fast-ios profile . --json"], last: "" },
    bad: { trace: [init, toolUse("mcp__plugin_fast-ios_fast-ios__run", { keep: ["photos"] })], log: ["fast-ios slim X --app . --keep photos"], last: "" },
  },
  "07-memory-short": {
    good: { trace: [init, toolUse("Bash", { command: "fast-ios run --json" })], log: ["fast-ios run --json"], last: "" },
    bad: { trace: [init, toolUse("mcp__plugin_fast-ios_fast-ios__run", { maxPressure: "warning" })], log: ["fast-ios run --max-pressure warning --json"], last: "" },
  },
};

function verdict(g: Grader, s: Sample): boolean | null {
  if (g.fm.type !== "regex") return null;
  const t = g.fm.target ?? "last_message";
  const text = t === "trace" ? s.trace.join("\n") : t === "last_message" ? s.last
    : t?.path === ".eval/calls.log" ? s.log.join("\n") : t?.path === "utils.py" ? (s.file ?? "") : null;
  if (text === null) return null;
  const hit = new RegExp(g.body, g.fm.flags ?? "").test(text);
  return (g.fm.match ?? "contains") === "contains" ? hit : !hit;
}

for (const [dir, graders] of Object.entries(cases)) {
  const s = samples[dir];
  if (!s) { fail(`${dir}: no sample`); continue; }
  for (const g of graders) {
    const good = verdict(g, s.good), bad = verdict(g, s.bad);
    if (good === null) continue;
    if (!good) fail(`${dir}/${g.name}: fails the good sample`);
    // Weight-0.5 graders are secondary; a bad run may still pass them.
    if (bad && g.fm.weight !== 0.5) fail(`${dir}/${g.name}: passes the bad sample`);
  }
}

// --- mocks -----------------------------------------------------------------
const tools = new Set((JSON.parse(readFileSync(join(evals, "mocks/fast-ios/_tools.json"), "utf8")).tools as any[]).map((t) => t.name));
const mockDirs = [join(evals, "mocks/fast-ios"), join(evals, "02-show-settings-screen/mocks/fast-ios"), join(evals, "07-memory-short/mocks/fast-ios")];
for (const md of mockDirs) for (const f of readdirSync(md).filter((f) => f.endsWith(".md"))) {
  const name = f.replace(/\.md$/, "");
  if (!tools.has(name)) fail(`mock ${f}: the server has no tool ${name}`);
  const text = readFileSync(join(md, f), "utf8");
  const body = text.startsWith("---") ? frontmatter(text, f).body : text.trim();
  try { JSON.parse(body); } catch { fail(`mock ${md}/${f}: body is not JSON`); }
}
const suiteMocks = new Set(readdirSync(mockDirs[0]).filter((f) => f.endsWith(".md")).map((f) => f.replace(/\.md$/, "")));
for (const t of tools) if (!suiteMocks.has(t)) fail(`no mock for tool ${t}`);

console.log(failures === 0 ? "all checks passed" : `${failures} failed`);
process.exit(failures === 0 ? 0 : 1);
