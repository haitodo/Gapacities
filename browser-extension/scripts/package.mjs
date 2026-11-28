import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { spawnSync } from "node:child_process";

const EXT_DIR = path.resolve(import.meta.dirname, "..");
const ROOT_DIR = path.resolve(EXT_DIR, "..");
const DIST_DIR = path.join(EXT_DIR, "dist");
const RELEASE_DIR = path.join(EXT_DIR, "release");
const KEYS_DIR = path.join(EXT_DIR, "keys");
const PEM_PATH = path.join(KEYS_DIR, "gapacities-clipper.pem");

function run(cmd, args, cwd = EXT_DIR) {
  const isWin = process.platform === "win32";
  const actualCmd = isWin && cmd === "pnpm" ? "cmd.exe" : cmd;
  const actualArgs = isWin && cmd === "pnpm" ? ["/d", "/s", "/c", "pnpm", ...args] : args;
  const res = spawnSync(actualCmd, actualArgs, {
    cwd,
    stdio: "inherit",
  });
  if (res.status !== 0) {
    throw new Error(`Command failed (${res.status}): ${cmd} ${args.join(" ")}`);
  }
}

function ensureSigningKey() {
  fs.mkdirSync(KEYS_DIR, { recursive: true });
  if (!fs.existsSync(PEM_PATH)) {
    console.log("[1/5] 署名用の秘密鍵 (RSA-2048) を新規生成しています...");
    const { privateKey } = crypto.generateKeyPairSync("rsa", {
      modulusLength: 2048,
      privateKeyEncoding: { type: "pkcs8", format: "pem" },
      publicKeyEncoding: { type: "spki", format: "pem" },
    });
    fs.writeFileSync(PEM_PATH, privateKey, { encoding: "utf8", mode: 0o600 });
  } else {
    console.log("[1/5] 既存の署名鍵を使用します:", PEM_PATH);
  }

  const privPem = fs.readFileSync(PEM_PATH, "utf8");
  const pubKey = crypto.createPublicKey(privPem);
  const spkiDer = pubKey.export({ type: "spki", format: "der" });
  const pubKeyBase64 = spkiDer.toString("base64");
  const hash = crypto.createHash("sha256").update(spkiDer).digest();
  let extensionId = "";
  for (let i = 0; i < 16; i++) {
    extensionId += String.fromCharCode(97 + (hash[i] >> 4));
    extensionId += String.fromCharCode(97 + (hash[i] & 15));
  }
  return { pubKeyBase64, extensionId };
}

function findChromiumBinary() {
  const candidates = [
    path.join(process.env["PROGRAMFILES"] || "C:\\Program Files", "Google\\Chrome\\Application\\chrome.exe"),
    path.join(process.env["PROGRAMFILES(X86)"] || "C:\\Program Files (x86)", "Google\\Chrome\\Application\\chrome.exe"),
    path.join(process.env["LOCALAPPDATA"] || "", "Google\\Chrome\\Application\\chrome.exe"),
    path.join(process.env["PROGRAMFILES(X86)"] || "C:\\Program Files (x86)", "Microsoft\\Edge\\Application\\msedge.exe"),
    path.join(process.env["PROGRAMFILES"] || "C:\\Program Files", "Microsoft\\Edge\\Application\\msedge.exe"),
  ];
  for (const cand of candidates) {
    if (cand && fs.existsSync(cand)) return cand;
  }
  return null;
}

function main() {
  const { pubKeyBase64, extensionId } = ensureSigningKey();

  console.log("[2/5] 拡張機能をビルドしています...");
  run("pnpm", ["build:extension"], ROOT_DIR);

  const manifestPath = path.join(DIST_DIR, "manifest.json");
  const manifest = JSON.parse(fs.readFileSync(manifestPath, "utf8"));
  const version = manifest.version || "1.0.0";
  // Keep manifest public key synchronized with the signing PEM so unpacked and CRX share the exact same Extension ID
  manifest.key = pubKeyBase64;
  fs.writeFileSync(manifestPath, JSON.stringify(manifest, null, 2) + "\n", "utf8");

  fs.mkdirSync(RELEASE_DIR, { recursive: true });

  // 3. Generate ZIP (for store submission / portable archive)
  console.log("[3/5] ZIP パッケージを生成しています...");
  const zipVersioned = path.join(RELEASE_DIR, `gapacities-clipper-v${version}.zip`);
  const zipLatest = path.join(RELEASE_DIR, "gapacities-clipper.zip");
  for (const z of [zipVersioned, zipLatest]) {
    if (fs.existsSync(z)) fs.rmSync(z, { force: true });
  }
  const psZipCmd = `Compress-Archive -Path '${DIST_DIR.replace(/'/g, "''")}\\*' -DestinationPath '${zipVersioned.replace(/'/g, "''")}' -Force`;
  run("powershell.exe", ["-NoProfile", "-Command", psZipCmd]);
  fs.copyFileSync(zipVersioned, zipLatest);

  // 4. Generate CRX via Chrome / Edge --pack-extension
  console.log("[4/5] CRX パッケージを生成しています...");
  const browserBin = findChromiumBinary();
  const crxVersioned = path.join(RELEASE_DIR, `gapacities-clipper-v${version}.crx`);
  const crxLatest = path.join(RELEASE_DIR, "gapacities-clipper.crx");

  if (!browserBin) {
    console.warn("[警告] Chrome / Edge が見つからないため CRX 生成をスキップしました（ZIP は生成済みです）。");
  } else {
    const tmpStage = path.join(RELEASE_DIR, "_pack_stage");
    if (fs.existsSync(tmpStage)) fs.rmSync(tmpStage, { recursive: true, force: true });
    fs.cpSync(DIST_DIR, tmpStage, { recursive: true });
    // CRX packer rejects `key` field inside manifest.json when packing with an external PEM; strip only in stage copy
    const stageManifestPath = path.join(tmpStage, "manifest.json");
    const stageManifest = JSON.parse(fs.readFileSync(stageManifestPath, "utf8"));
    delete stageManifest.key;
    fs.writeFileSync(stageManifestPath, JSON.stringify(stageManifest, null, 2) + "\n", "utf8");

    const packRes = spawnSync(
      browserBin,
      [`--pack-extension=${tmpStage}`, `--pack-extension-key=${PEM_PATH}`],
      { cwd: RELEASE_DIR, stdio: "inherit" },
    );

    const producedCrx = `${tmpStage}.crx`;
    fs.rmSync(tmpStage, { recursive: true, force: true });

    if (packRes.status !== 0 || !fs.existsSync(producedCrx)) {
      throw new Error("CRX ファイルの生成に失敗しました。");
    }
    fs.copyFileSync(producedCrx, crxVersioned);
    fs.copyFileSync(producedCrx, crxLatest);
    fs.rmSync(producedCrx, { force: true });
  }

  // 5. Write update.xml & extension-id.txt for install.bat
  console.log("[5/5] update.xml およびメタ情報を出力しています...");
  const crxFileUrl = `file:///${crxLatest.replace(/\\/g, "/")}`;
  const updateXml = `<?xml version='1.0' encoding='UTF-8'?>
<gupdate xmlns='http://www.google.com/update2/response' protocol='2.0'>
  <app appid='${extensionId}'>
    <updatecheck codebase='${crxFileUrl}' version='${version}' />
  </app>
</gupdate>
`;
  fs.writeFileSync(path.join(RELEASE_DIR, "update.xml"), updateXml, "utf8");
  fs.writeFileSync(path.join(RELEASE_DIR, "extension-id.txt"), `${extensionId}\n`, "utf8");

  console.log("");
  console.log("======================================================================");
  console.log("  パッケージ化が完了しました！");
  console.log(`  Extension ID : ${extensionId}`);
  console.log(`  ZIP          : ${zipVersioned}`);
  if (fs.existsSync(crxVersioned)) {
    console.log(`  CRX          : ${crxVersioned}`);
  }
  console.log("======================================================================");
}

main();
