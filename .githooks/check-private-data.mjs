import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";

const patternFile = ".githooks/private-data-patterns.ere";
const messagePatterns = readFileSync(patternFile, "utf8").trimEnd().split(/\r?\n/);
// Last commit before the reviewed lockfile was removed in 91a1c8c.
const legacyCargoLockTip = "ceebace4ce02ff5d4001d31e103f2ae4fe467812";
const [mode, remoteName] = process.argv.slice(2);
const findings = new Set();

function git(args, { input, allowNoMatch = false } = {}) {
  const result = spawnSync("git", args, { input, encoding: "utf8", maxBuffer: 16 * 1024 * 1024 });
  if (result.status !== 0 && !(allowNoMatch && result.status === 1)) {
    throw new Error(`git ${args[0]} failed. Review the Git state and retry.`);
  }
  return result.stdout;
}

function reportFiles(description, paths) {
  for (const path of paths.split("\0").filter(Boolean)) {
    const finding = `${description} ${JSON.stringify(path)}`;
    if (findings.has(finding)) continue;
    findings.add(finding);
    console.error(finding);
    process.exitCode = 1;
  }
}

function checkTree(revision, allowLegacyCargoLock = false) {
  const paths = revision
    ? git(["ls-tree", "-r", "--name-only", "-z", revision])
    : git(["ls-files", "--cached", "-z"]);
  if (paths) {
    let ignoredPaths = git(
      ["check-ignore", "--no-index", "-z", "--stdin"],
      { input: paths, allowNoMatch: true },
    );
    if (allowLegacyCargoLock) {
      ignoredPaths = ignoredPaths.split("\0").filter((path) => path !== "src-tauri/Cargo.lock").join("\0");
    }
    reportFiles("Ignored/local file tracked by Git:", ignoredPaths);
  }

  const source = revision ? [revision] : ["--cached"];
  reportFiles("Possible credential or personal data in:", git(
    ["grep", "-I", "-l", "-z", "-E", "-f", patternFile, ...source, "--"],
    { allowNoMatch: true },
  ));
}

function outgoingCommits() {
  const commits = new Set();
  const refs = readFileSync(0, "utf8").trim();
  for (const line of refs.split(/\r?\n/).filter(Boolean)) {
    const [, localId, , remoteId] = line.split(" ");
    if (/^0+$/.test(localId)) continue;
    const tip = git(["rev-parse", "--verify", `${localId}^{commit}`]).trim();
    const exclude = /^0+$/.test(remoteId)
      ? ["--not", `--remotes=${remoteName}`]
      : [`^${remoteId}`];
    for (const commit of git(["rev-list", tip, ...exclude]).trim().split("\n").filter(Boolean)) {
      commits.add(commit);
    }
  }
  return commits;
}

try {
  if (mode === "staged") {
    checkTree();
  } else if (mode === "push" || mode === "history") {
    const commits = mode === "push" ? outgoingCommits() : git(["rev-list", "--all"]).trim().split("\n").filter(Boolean);
    const legacyCargoLockCommits = mode === "history" && commits.includes(legacyCargoLockTip)
      ? new Set(git(["rev-list", legacyCargoLockTip]).trim().split("\n"))
      : new Set();
    for (const commit of commits) {
      checkTree(commit, legacyCargoLockCommits.has(commit));
      const match = git([
        "log", "--no-walk", "--format=%h", "-E",
        ...messagePatterns.map((pattern) => `--grep=${pattern}`), commit, "--",
      ]);
      if (match) {
        console.error(`Possible credential or personal data in commit message ${match.trim()}.`);
        process.exitCode = 1;
      }
    }
  } else {
    throw new Error("Expected staged, push, or history mode.");
  }
  if (process.exitCode) console.error("Remove or replace the flagged data before publishing.");
} catch (error) {
  console.error(`Privacy check could not finish: ${error.message}`);
  process.exitCode = 1;
}
