"use strict";

// Opt-in smoke test of the real dispatcher with a locally built native binary.
// The fake gh below is isolated and returns no live GitHub data.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { spawnSync } = require("node:child_process");
const { binaryRequestFor, platformKey } = require("../lib/platform");

const binary = process.argv[2];
const python = process.argv[3] ? path.resolve(process.argv[3]) : null;
if (!binary || process.platform === "win32" || !platformKey(process)) {
  throw new Error("Usage on Linux/macOS: node npm/tests/ci-check.test.js PATH_TO_ARIA_NATIVE [PATH_TO_PYTHON]");
}
const root = fs.mkdtempSync(path.join(os.tmpdir(), "aria-ci-npm-"));
try {
  for (const name of ["bin", "lib"]) {
    fs.cpSync(path.resolve(__dirname, "..", name), path.join(root, name), { recursive: true });
  }
  const dispatchTarget = path.join(root, "node_modules", binaryRequestFor(platformKey(process)));
  fs.mkdirSync(path.dirname(dispatchTarget), { recursive: true });
  fs.copyFileSync(binary, dispatchTarget);
  fs.chmodSync(dispatchTarget, 0o755);
  const gh = path.join(root, "gh");
  fs.writeFileSync(gh, `#!${process.execPath}
const fs = require("node:fs");
const args = process.argv.slice(2);
if (process.env.GH_TOKEN || process.env.GITHUB_TOKEN) process.exit(8);
if (process.env.ARIA_CI_SMOKE_CALLS) fs.appendFileSync(process.env.ARIA_CI_SMOKE_CALLS, args.join(" ") + "\\n");
if (args.join(" ") === "auth status --hostname github.com") process.exit(0);
if (args.slice(0,5).join(" ") !== "api --hostname github.com --method GET" || args.length !== 6) process.exit(9);
const responses = JSON.parse(fs.readFileSync(process.env.ARIA_CI_SMOKE_RESPONSES,"utf8"));
const data = responses[args[5]];
if (!data) process.exit(7);
if (data.mockHttp) { console.error("gh: mock diagnostic (HTTP " + data.mockHttp + ")"); process.exit(1); }
console.log(typeof data === "string" ? data : JSON.stringify(data));
`, { mode: 0o755 });
  const target = JSON.parse(fs.readFileSync(path.resolve(__dirname, "../../tests/fixtures/ci_check/target.json"), "utf8"));
  const targetPath = path.join(root, "target.json");
  fs.writeFileSync(targetPath, JSON.stringify(target));
  const base = `repos/${target.repo}/actions`;
  const pin = `${base}/runs/${target.run}/attempts/${target.attempt}`;
  const jobs = `${pin}/jobs`;
  const id = 151455557452;
  const log = `${base}/jobs/${id}/logs`;
  const working = {
    [pin]: { id: target.run, run_attempt: target.attempt, head_sha: target.sha, jobs_url: `https://api.github.com/${jobs}`, status: "completed", conclusion: "success" },
    [`${jobs}?per_page=100`]: { total_count: 1, jobs: [{ id, name: target.job, run_id: target.run, run_attempt: target.attempt, head_sha: target.sha, url: `https://api.github.com/${base}/jobs/${id}`, status: "completed", conclusion: "success", steps: [{ name: target.step, status: "completed", conclusion: "success" }] }] },
    [log]: [`Syncing repository: ${target.repo}`, "[command]/usr/bin/git log -1 --format=%H", target.sha, `##[group]Run ${target.command}`, "# tests 242", "# pass 242", "# fail 0", "# skipped 0"].join("\n"),
  };
  const failed = { ...working, [pin]: { ...working[pin], conclusion: "failure" } };
  const missing = { ...working };
  delete missing[log];
  const mismatch = { ...working, [log]: working[log].replace(target.sha, "0".repeat(40)) };
  const otherCheckout = "Syncing repository: example/companion\n";
  const otherBeforeCommand = {...working, [log]: working[log].replace("##[group]Run npm test", otherCheckout + "##[group]Run npm test")};
  const otherBeforeCounts = {...working, [log]: working[log].replace("# tests 242", otherCheckout + "# tests 242")};
  const afterCounts = {...working, [log]: working[log] + "\n" + otherCheckout};
  let compared = 0;
  for (const [data, code, outcome, count, http, failure] of [
    [working, 0, "verified", 242],
    [failed, 3, "ci_failed", null],
    [missing, 3, "logs_unavailable", null],
    [mismatch, 3, "evidence_mismatch", null],
    [otherBeforeCommand, 3, "evidence_mismatch", null],
    [otherBeforeCounts, 3, "evidence_mismatch", null],
    [afterCounts, 0, "verified", 242],
    [{...working, [pin]: {mockHttp: 404}}, 3, "github_unavailable", null, 404, "not_found_or_hidden"],
    [{...working, [log]: {mockHttp: 403}}, 3, "logs_unavailable", null, 403, "access_denied_or_limited"],
    [{...working, [pin]: {mockHttp: 429}}, 3, "github_unavailable", null, 429, "rate_limited"],
  ]) {
    const responses = path.join(root, "responses.json");
    fs.writeFileSync(responses, JSON.stringify(data));
    const result = spawnSync(process.execPath, [path.join(root, "bin", "aria-code.js"), "ci-check", "--target", targetPath], {
      cwd: root, encoding: "utf8", timeout: 20000,
      env: { ...process.env, PATH: root, GH_TOKEN: "ignored-smoke-fixture", ARIA_CI_SMOKE_RESPONSES: responses },
    });
    assert.equal(result.status, code, result.stderr || String(result.error));
    const row = JSON.parse(result.stdout);
    assert.equal(row.outcome, outcome);
    assert.equal(row.passed, count);
    assert.equal(row.http, http);
    assert.equal(row.read_failure, failure);
    assert.doesNotMatch(result.stdout, /mock diagnostic/);
    console.log(`ok npm ci-check ${outcome}`);
    if (python) {
      const py = spawnSync(python, ["-m", "aria_code.apps.cli.main", "ci-check", "--target", targetPath], {
        cwd: root, encoding: "utf8", timeout: 20000,
        env: { ...process.env, PATH: root, PYTHONPATH: path.resolve(__dirname, "../../src"),
          PYTHONDONTWRITEBYTECODE: "1", ARIA_CI_SMOKE_RESPONSES: responses },
      });
      assert.equal(py.status, code, py.stderr || String(py.error));
      const second = JSON.parse(py.stdout);
      for (const field of ["status","outcome","reason","passed","skipped","http","read_failure","source"]) {
        assert.deepEqual(second[field], row[field], `cross-runtime agreement for ${field}`);
      }
      compared++;
    }

    const workspaceReport = {
      status: "incomplete",
      changed: [{ path: "src/example.rs", added: 1, removed: 0 }],
      checks: [{ command: "cargo test", passed: true, exit_code: 0 }],
      verified: null,
    };
    const delivery = spawnSync(process.execPath, [path.join(root, "bin", "aria-code.js"), "delivery", "--ci-target", targetPath], {
      cwd: root, encoding: "utf8", timeout: 20000,
      input: JSON.stringify({ report: workspaceReport, github_ci: { outcome: "claimed", passed: 999 } }),
      env: { ...process.env, PATH: root, ARIA_CI_SMOKE_RESPONSES: responses },
    });
    assert.equal(delivery.status, 0, delivery.stderr || String(delivery.error));
    const combined = JSON.parse(delivery.stdout);
    assert.deepEqual(combined.report, workspaceReport);
    assert.equal(combined.github_ci.outcome, outcome);
    assert.equal(combined.github_ci.passed, count);
    assert.equal(combined.github_ci.http, http);
    assert.equal(combined.github_ci.read_failure, failure);
    if (http) assert.match(combined.text, new RegExp(String(http)));
    assert.match(combined.text, /src\/example\.rs/);
    assert.match(combined.text, /cargo test/);
    assert.match(combined.text, /不代表当前工作区的改动已通过/);
    if (count === null) assert.match(combined.text, /没有可核实的测试计数/);
    if (outcome === "logs_unavailable") assert.match(combined.github_ci.source, /github\.com/);
    console.log(`ok npm delivery with historical CI ${outcome}`);
  }
  const gatedResponses = path.join(root, "gated-responses.json");
  const calls = path.join(root, "gh-calls");
  fs.writeFileSync(gatedResponses, JSON.stringify(working));
  const local = {status:"done", changed:[{path:"src/example.rs", added:1}], verified:null};
  for (const [sha, expectedMatch, expectedOutcome, expectedCalls] of [
    ["0".repeat(40), false, "evidence_mismatch", 0],
    [target.sha, true, "verified", 4],
  ]) {
    fs.writeFileSync(calls, "");
    const probe = spawnSync(process.execPath, [
      path.join(root, "bin", "aria-code.js"), "delivery",
      "--delivery-commit", sha, "--ci-target", targetPath,
    ], {
      cwd: root, encoding: "utf8", timeout: 20000, input: JSON.stringify({report:local}),
      env: {...process.env, PATH: root, ARIA_CI_SMOKE_RESPONSES: gatedResponses, ARIA_CI_SMOKE_CALLS: calls},
    });
    assert.equal(probe.status, 0, probe.stderr || String(probe.error));
    const row = JSON.parse(probe.stdout);
    assert.deepEqual(row.report,local);
    assert.equal(row.github_ci.input_commit_match,expectedMatch);
    assert.equal(row.github_ci.delivery_commit,sha);
    assert.equal(row.github_ci.outcome,expectedOutcome);
    assert.equal(row.github_ci.passed,expectedMatch ? 242 : null);
    const trace = fs.readFileSync(calls,"utf8").trim();
    assert.equal(trace ? trace.split("\n").length : 0, expectedCalls);
    if (!expectedMatch) assert.match(row.text,/未请求 GitHub/);
    console.log("ok delivery commit guard: " + expectedOutcome + ", gh invocations=" + expectedCalls);
  }
  for (const [repo, matches, expectedCalls] of [
    ["example/Orbfolk", false, 0],
    ["cinsoul/orbfolk", true, 4],
  ]) {
    fs.writeFileSync(calls, "");
    const probe = spawnSync(process.execPath, [
      path.join(root, "bin", "aria-code.js"), "delivery", "--delivery-repo", repo,
      "--delivery-commit", target.sha, "--ci-target", targetPath,
    ], {
      cwd: root, encoding: "utf8", timeout: 20000, input: JSON.stringify({report:local}),
      env: {...process.env, PATH: root, ARIA_CI_SMOKE_RESPONSES: gatedResponses, ARIA_CI_SMOKE_CALLS: calls},
    });
    assert.equal(probe.status, 0, probe.stderr || String(probe.error));
    const row = JSON.parse(probe.stdout);
    assert.deepEqual(row.report,local);
    assert.equal(row.github_ci.input_commit_match,true);
    assert.equal(row.github_ci.input_repo_match,matches);
    assert.equal(row.github_ci.passed,matches ? 242 : null);
    assert.equal(row.github_ci.reason,matches ? undefined : "delivery_repo_mismatch");
    const trace = fs.readFileSync(calls,"utf8").trim();
    assert.equal(trace ? trace.split("\n").length : 0, expectedCalls);
    if (!matches) assert.match(row.text,/仓库不一致/);
    console.log("ok delivery repo guard: " + row.github_ci.outcome + ", gh invocations=" + expectedCalls);
  }
  for (const [data, repo, expectedOutcome, met, expectedCalls] of [
    [working, target.repo, "verified", true, 4],
    [failed, target.repo, "ci_failed", false, 2],
    [missing, target.repo, "logs_unavailable", false, 4],
    [working, "example/Orbfolk", "evidence_mismatch", false, 0],
  ]) {
    fs.writeFileSync(gatedResponses, JSON.stringify(data));
    fs.writeFileSync(calls, "");
    const probe = spawnSync(process.execPath, [
      path.join(root, "bin", "aria-code.js"), "delivery", "--require-ci",
      "--delivery-repo", repo, "--delivery-commit", target.sha, "--ci-target", targetPath,
    ], {
      cwd: root, encoding: "utf8", timeout: 20000, input: JSON.stringify({report:local}),
      env: {...process.env, PATH: root, ARIA_CI_SMOKE_RESPONSES: gatedResponses, ARIA_CI_SMOKE_CALLS: calls},
    });
    assert.equal(probe.status, met ? 0 : 3, probe.stderr || String(probe.error));
    const row = JSON.parse(probe.stdout);
    assert.equal(row.ok, true);
    assert.deepEqual(row.report,local);
    assert.equal(row.ci_requirement_met,met);
    assert.equal(row.github_ci.outcome,expectedOutcome);
    const trace = fs.readFileSync(calls,"utf8").trim();
    assert.equal(trace ? trace.split("\n").length : 0, expectedCalls);
    if (!met) assert.match(row.text,/未满足/);
    console.log("ok strict delivery gate: " + expectedOutcome + ", exit=" + probe.status);
  }
  fs.writeFileSync(calls, "");
  const unpinned = spawnSync(process.execPath, [
    path.join(root, "bin", "aria-code.js"), "delivery", "--require-ci", "--ci-target", targetPath,
  ], {
    cwd: root, encoding: "utf8", timeout: 20000, input: JSON.stringify({report:local}),
    env: {...process.env, PATH: root, ARIA_CI_SMOKE_CALLS: calls},
  });
  assert.equal(unpinned.status, 2);
  assert.equal(fs.readFileSync(calls,"utf8"), "");
  if (python) console.log(`ok native and Python agreed on ${compared} identical inputs`);
} finally {
  fs.rmSync(root, { recursive: true, force: true });
}
