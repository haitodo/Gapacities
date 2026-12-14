/**
 * Gapacities v3 — Stateless Zero-Knowledge Cloudflare Worker R2 Sync Gate.
 *
 * Security, Speed & Reliability Guarantees:
 * 1. Zero plaintext or metadata visibility: R2 stores only `SignedHead`, `CommitRecord`,
 *    `PADME`-padded (>= 4 KiB) `XChaCha20-Poly1305` packs, and `GCBLOB02` encrypted attachments.
 * 2. Proof-of-Possession (`GAPACITIES-POP-V3`) on every request using hardware-compatible
 *    `ECDSA P-256` with strict canonical low-S scalar enforcement (`s <= n / 2`), `±300s`
 *    timestamp window, bounded replay nonce cache, and SHA-256 body binding.
 * 3. Optional Edge Genesis Gatekeeping (`BOOTSTRAP_TOKEN` constant-time SHA-256 verification +
 *    `ALLOWED_VAULT_IDS` edge allowlist) so unauthorized callers can never squat R2 storage,
 *    while initialized vaults authenticate purely with per-device `ECDSA P-256` keys.
 * 4. Immediate revocation enforcement at the edge: once `<vaultId>/head` exists, only `active`
 *    members in `SignedHead.activeMembers` (or `owner_recovery` signed by `rootTrustPubkeyB64`
 *    during 2-of-3 Shamir disaster recovery) are permitted to read or write.
 * 5. Atomic `head` Compare-And-Swap (`If-Match` / `If-None-Match: *`) via R2 conditional `onlyIf`,
 *    returning `412 Precondition Failed` with the current `ETag` + `SignedHead` on contention.
 * 6. 1-RTT Delta Bundle Fetch (`GET /v1/vault/:vid/bundle?sinceHash=...`) walking content-addressed
 *    commits on Cloudflare's edge-local R2 network and fetching encrypted packs concurrently via
 *    `Promise.all` to collapse puluhan WAN round-trips into a single HTTP request.
 * 7. Zero-PSK Pairing Rendezvous (`/v1/vault/:vid/pairing/invite/:id` & `/pairing/join/:id`)
 *    relaying public-key `PairingJoinRequest` envelopes gated by 128-bit ephemeral invite slots
 *    while `pairing_psk` never touches the cloud.
 */

export interface R2Conditional {
  etagMatches?: string;
  etagDoesNotMatch?: string;
}

export interface R2RangeSpec {
  offset?: number;
  length?: number;
}

export interface R2PutOptionsLite {
  onlyIf?: R2Conditional;
  httpMetadata?: { contentType?: string; cacheControl?: string };
}

export interface R2GetOptionsLite {
  range?: R2RangeSpec;
}

export interface R2ObjectMetaLite {
  readonly key: string;
  readonly size: number;
  readonly etag: string;
  readonly httpEtag: string;
}

export interface R2ObjectBodyLite extends R2ObjectMetaLite {
  readonly body: ReadableStream<Uint8Array>;
  arrayBuffer(): Promise<ArrayBuffer>;
}

export interface R2UploadedPartLite {
  partNumber: number;
  etag: string;
}

export interface R2MultipartUploadLite {
  readonly uploadId: string;
  uploadPart(partNumber: number, value: ArrayBuffer | Uint8Array): Promise<R2UploadedPartLite>;
  complete(uploadedParts: R2UploadedPartLite[]): Promise<R2ObjectMetaLite>;
  abort(): Promise<void>;
}

export interface R2BucketLite {
  head(key: string): Promise<R2ObjectMetaLite | null>;
  get(key: string, options?: R2GetOptionsLite): Promise<R2ObjectBodyLite | null>;
  put(
    key: string,
    value: ArrayBuffer | Uint8Array,
    options?: R2PutOptionsLite,
  ): Promise<R2ObjectMetaLite | null>;
  createMultipartUpload(key: string): Promise<R2MultipartUploadLite>;
  resumeMultipartUpload(key: string, uploadId: string): R2MultipartUploadLite;
}

export interface Env {
  VAULT_BUCKET: R2BucketLite;
  /** Optional secret required via `X-Gap-Bootstrap-Token` ONLY when creating a Genesis vault (`!existingHead`). */
  BOOTSTRAP_TOKEN?: string;
  /** Optional comma-separated allowlist of 64-hex `syncVaultIdHex` values permitted at the edge. */
  ALLOWED_VAULT_IDS?: string;
}

export interface MemberPublicRecord {
  deviceId: string;
  displayName: string;
  platform: string;
  writerOrd: number;
  signPubkeyB64: string;
  adminPubkeyB64: string;
  kemPubkeyB64: string;
  status: "active" | "revoked";
  addedAtSeq: number;
  revokedAtSeq: number | null;
}

export interface SignedHead {
  syncVaultIdHex: string;
  rootTrustPubkeyB64: string;
  headSeq: number;
  headCommitHashHex: string;
  keyEpoch: number;
  recoveryEpoch: number;
  minCheckpointSeq: number;
  activeMembers: MemberPublicRecord[];
  updatedAt: string;
  signerDeviceId: string;
  signatureB64: string;
}

interface PairingInviteSlot {
  expiresAtEpoch: number;
  issuerDeviceId: string;
}

interface CommitLite {
  seq?: number;
  prevCommitHashHex?: string;
  writerId?: string;
  commitKind?: string;
  members?: MemberPublicRecord[];
  packs?: { packId: string; byteLen?: number }[];
}

const OWNER_RECOVERY_ID = "owner_recovery";
const MAX_CLOCK_SKEW_SECS = 300;
const MAX_SINGLE_PUT_BYTES = 32 * 1024 * 1024; // 32 MiB single PUT ceiling (larger uses Multipart)
const MAX_HEAD_BYTES = 256 * 1024; // 256 KiB cap on SignedHead JSON
const MAX_PAIRING_BYTES = 16 * 1024; // 16 KiB cap on PairingJoinRequest JSON
const MAX_BUNDLE_COMMITS = 512;
const DEFAULT_BUNDLE_PACK_BUDGET_BYTES = 6 * 1024 * 1024; // 6 MiB inline pack budget per 1-RTT bundle
const MAX_BUNDLE_PACK_BUDGET_BYTES = 12 * 1024 * 1024;
const MAX_NONCE_CACHE = 4096;

// NIST P-256 curve order `n` and `n / 2` for strict canonical low-S signature verification
const P256_ORDER_N = 0xffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551n;
const P256_HALF_ORDER = P256_ORDER_N >> 1n;

const VAULT_ID_RE = /^[0-9a-f]{64}$/;
const INVITE_ID_RE = /^[0-9a-f]{32}$/;
const DEVICE_ID_RE = /^[A-Za-z0-9_-]{8,64}$/;
const NONCE_HEX_RE = /^[0-9a-f]{16,64}$/;
const SHA256_HEX_RE = /^[0-9a-f]{64}$/;
const SAFE_OBJ_KEY_RE = /^(commits\/[0-9a-f]{64}|packs\/[0-9a-f]{32}|blobs\/[0-9a-f]{32}|invites\/[0-9a-f]{32})$/;

const SECURITY_HEADERS: Record<string, string> = {
  "Cache-Control": "no-store, no-cache, must-revalidate, no-transform",
  "X-Content-Type-Options": "nosniff",
  "Strict-Transport-Security": "max-age=63072000; includeSubDomains; preload",
  "Referrer-Policy": "no-referrer",
};

/**
 * Normalize HTTP ETag strings for CAS comparison (`"abc"`, `W/"abc"`, or `abc` -> `abc`).
 * Cloudflare's automatic edge compression can weaken strong ETags (`"abc"` -> `W/"abc"`)
 * on compressible JSON responses; normalizing prevents spurious 412 conflicts while still
 * enforcing exact opaque tag equality and atomic R2 `onlyIf.etagMatches`.
 */
export function normalizeEtagForCompare(etag: string | null): string | null {
  if (!etag) return null;
  let s = etag.trim();
  if (!s) return null;
  if (s.startsWith("W/") || s.startsWith("w/")) {
    s = s.slice(2).trim();
  }
  if (s.startsWith('"') && s.endsWith('"') && s.length >= 2) {
    s = s.slice(1, -1);
  }
  return s.length > 0 ? s : null;
}

// Isolate-scoped replay nonce cache (`<vault_id>:<device_id>:<nonce>` -> expiry epoch seconds)
const seenNonces = new Map<string, number>();

function recordAndCheckReplayNonce(scopeKey: string, nowSecs: number): boolean {
  if (seenNonces.size >= MAX_NONCE_CACHE) {
    for (const [k, exp] of seenNonces) {
      if (exp < nowSecs) seenNonces.delete(k);
    }
    if (seenNonces.size >= MAX_NONCE_CACHE) {
      const oldest = seenNonces.keys().next().value;
      if (oldest !== undefined) seenNonces.delete(oldest);
    }
  }
  const existingExp = seenNonces.get(scopeKey);
  if (existingExp !== undefined && existingExp >= nowSecs) {
    return false;
  }
  seenNonces.set(scopeKey, nowSecs + MAX_CLOCK_SKEW_SECS + 30);
  return true;
}

export function resetReplayCacheForTests(): void {
  seenNonces.clear();
}

function jsonError(status: number, code: string, extraHeaders?: Record<string, string>): Response {
  return new Response(JSON.stringify({ error: code }), {
    status,
    headers: {
      ...SECURITY_HEADERS,
      "Content-Type": "application/json",
      ...(extraHeaders ?? {}),
    },
  });
}

function bytesToHex(bytes: Uint8Array): string {
  let out = "";
  for (let i = 0; i < bytes.length; i++) {
    out += bytes[i].toString(16).padStart(2, "0");
  }
  return out;
}

function toExactArrayBuffer(bytes: Uint8Array): ArrayBuffer {
  const out = new ArrayBuffer(bytes.byteLength);
  new Uint8Array(out).set(bytes);
  return out;
}

function bytesToBase64Url(bytes: Uint8Array): string {
  let bin = "";
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    bin += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(bin).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/g, "");
}

function base64UrlToBytes(b64url: string): Uint8Array | null {
  if (!b64url || /[^A-Za-z0-9_-]/.test(b64url)) return null;
  let padded = b64url.replace(/-/g, "+").replace(/_/g, "/");
  while (padded.length % 4 !== 0) padded += "=";
  try {
    const bin = atob(padded);
    const out = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i++) {
      out[i] = bin.charCodeAt(i);
    }
    return out;
  } catch {
    return null;
  }
}

function bytesToBigInt(bytes: Uint8Array): bigint {
  let v = 0n;
  for (let i = 0; i < bytes.length; i++) {
    v = (v << 8n) | BigInt(bytes[i]);
  }
  return v;
}

/**
 * Constant-time string comparison via fixed-width SHA-256 digest XOR (zero length or timing oracle).
 */
async function timingSafeEqualSecret(expected: string, candidate: string): Promise<boolean> {
  const enc = new TextEncoder();
  const [ha, hb] = await Promise.all([
    crypto.subtle.digest("SHA-256", enc.encode(expected)),
    crypto.subtle.digest("SHA-256", enc.encode(candidate)),
  ]);
  const a = new Uint8Array(ha);
  const b = new Uint8Array(hb);
  let diff = expected.length === candidate.length ? 0 : 1;
  for (let i = 0; i < a.length; i++) {
    diff |= a[i] ^ b[i];
  }
  return diff === 0;
}

async function verifyGenesisBootstrapIfConfigured(req: Request, env: Env): Promise<Response | null> {
  const expected = env.BOOTSTRAP_TOKEN?.trim();
  if (!expected) return null;
  const provided = (req.headers.get("X-Gap-Bootstrap-Token") ?? "").trim();
  if (!provided || !(await timingSafeEqualSecret(expected, provided))) {
    return jsonError(403, "INVALID_BOOTSTRAP_TOKEN");
  }
  return null;
}

function isVaultAllowedByEnv(vaultIdHex: string, env: Env): boolean {
  const raw = env.ALLOWED_VAULT_IDS?.trim();
  if (!raw) return true;
  const allowed = raw
    .split(",")
    .map((s) => s.trim().toLowerCase())
    .filter(Boolean);
  if (allowed.length === 0) return true;
  return allowed.includes(vaultIdHex);
}

/**
 * Verify a canonical 64-byte IEEE P1363 low-S ECDSA-P256-SHA256 signature against an
 * uncompressed 65-byte SEC1 public key (`0x04 || X || Y`).
 */
export async function verifyP256LowSSignature(
  pubkeySec1: Uint8Array,
  message: Uint8Array,
  sigP1363: Uint8Array,
): Promise<boolean> {
  if (pubkeySec1.length !== 65 || pubkeySec1[0] !== 0x04) return false;
  if (sigP1363.length !== 64) return false;

  const r = bytesToBigInt(sigP1363.subarray(0, 32));
  const s = bytesToBigInt(sigP1363.subarray(32, 64));
  if (r <= 0n || r >= P256_ORDER_N || s <= 0n || s > P256_HALF_ORDER) {
    return false;
  }

  try {
    const key = await crypto.subtle.importKey(
      "raw",
      toExactArrayBuffer(pubkeySec1),
      { name: "ECDSA", namedCurve: "P-256" },
      false,
      ["verify"],
    );
    return await crypto.subtle.verify(
      { name: "ECDSA", hash: "SHA-256" },
      key,
      toExactArrayBuffer(sigP1363),
      toExactArrayBuffer(message),
    );
  } catch {
    return false;
  }
}

export function buildCanonicalPopMessage(
  vaultIdHex: string,
  deviceId: string,
  method: string,
  pathWithQuery: string,
  timestampSecs: number,
  nonceHex: string,
  bodySha256Hex: string,
): Uint8Array {
  const canonical =
    `GAPACITIES-POP-V3\n` +
    `${vaultIdHex.toLowerCase()}\n` +
    `${deviceId}\n` +
    `${method.toUpperCase()}\n` +
    `${pathWithQuery}\n` +
    `${timestampSecs}\n` +
    `${nonceHex.toLowerCase()}\n` +
    `${bodySha256Hex.toLowerCase()}`;
  return new TextEncoder().encode(canonical);
}

interface ParsedPopHeaders {
  vaultIdHex: string;
  deviceId: string;
  timestampSecs: number;
  nonceHex: string;
  bodySha256Hex: string;
  signatureBytes: Uint8Array;
}

function parseAndPrecheckPopHeaders(
  req: Request,
  expectedVaultIdHex: string,
  nowSecs: number,
): ParsedPopHeaders | Response {
  const vaultId = (req.headers.get("X-Gap-Vault-Id") ?? "").toLowerCase();
  const deviceId = req.headers.get("X-Gap-Device-Id") ?? "";
  const tsRaw = req.headers.get("X-Gap-Timestamp") ?? "";
  const nonceHex = (req.headers.get("X-Gap-Nonce") ?? "").toLowerCase();
  const bodySha = (req.headers.get("X-Gap-Body-Sha256") ?? "").toLowerCase();
  const sigB64 = req.headers.get("X-Gap-Signature") ?? "";

  if (
    vaultId !== expectedVaultIdHex ||
    !DEVICE_ID_RE.test(deviceId) ||
    !/^[0-9]{1,12}$/.test(tsRaw) ||
    !NONCE_HEX_RE.test(nonceHex) ||
    !SHA256_HEX_RE.test(bodySha)
  ) {
    return jsonError(401, "INVALID_AUTH_HEADERS");
  }
  const ts = Number(tsRaw);
  if (!Number.isSafeInteger(ts) || Math.abs(nowSecs - ts) > MAX_CLOCK_SKEW_SECS) {
    return jsonError(401, "TIMESTAMP_OUT_OF_RANGE");
  }
  const sigBytes = base64UrlToBytes(sigB64);
  if (!sigBytes || sigBytes.length !== 64) {
    return jsonError(401, "MALFORMED_SIGNATURE");
  }
  return {
    vaultIdHex: vaultId,
    deviceId,
    timestampSecs: ts,
    nonceHex,
    bodySha256Hex: bodySha,
    signatureBytes: sigBytes,
  };
}

async function verifyBodyHashAndPop(
  pop: ParsedPopHeaders,
  method: string,
  pathWithQuery: string,
  bodyBytes: Uint8Array,
  candidatePubkeysB64: string[],
  nowSecs: number,
): Promise<Response | null> {
  const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", toExactArrayBuffer(bodyBytes)));
  if (bytesToHex(digest) !== pop.bodySha256Hex) {
    return jsonError(400, "BODY_SHA256_MISMATCH");
  }

  const msg = buildCanonicalPopMessage(
    pop.vaultIdHex,
    pop.deviceId,
    method,
    pathWithQuery,
    pop.timestampSecs,
    pop.nonceHex,
    pop.bodySha256Hex,
  );

  let verified = false;
  for (const pkB64 of candidatePubkeysB64) {
    const pkBytes = base64UrlToBytes(pkB64);
    if (pkBytes && (await verifyP256LowSSignature(pkBytes, msg, pop.signatureBytes))) {
      verified = true;
      break;
    }
  }
  if (!verified) {
    return jsonError(403, "AUTH_SIGNATURE_REJECTED");
  }

  if (!recordAndCheckReplayNonce(`${pop.vaultIdHex}:${pop.deviceId}:${pop.nonceHex}`, nowSecs)) {
    return jsonError(409, "REPLAYED_NONCE");
  }
  return null;
}

/**
 * Reconstruct exact canonical unsigned `SignedHead` bytes (`"gapacities.v3.head_sig:" || JSON_with_empty_sig`)
 * matching `head_unsigned_bytes` in `crates/gapacities-core/src/sync_engine.rs`!
 */
function buildUnsignedSignedHeadMessage(head: SignedHead): Uint8Array {
  const ordered = {
    syncVaultIdHex: head.syncVaultIdHex,
    rootTrustPubkeyB64: head.rootTrustPubkeyB64,
    headSeq: head.headSeq,
    headCommitHashHex: head.headCommitHashHex,
    keyEpoch: head.keyEpoch,
    recoveryEpoch: head.recoveryEpoch,
    minCheckpointSeq: head.minCheckpointSeq,
    activeMembers: head.activeMembers.map((m) => ({
      deviceId: m.deviceId,
      displayName: m.displayName,
      platform: m.platform,
      writerOrd: m.writerOrd,
      signPubkeyB64: m.signPubkeyB64,
      adminPubkeyB64: m.adminPubkeyB64,
      kemPubkeyB64: m.kemPubkeyB64,
      status: m.status,
      addedAtSeq: m.addedAtSeq,
      revokedAtSeq: m.revokedAtSeq,
    })),
    updatedAt: head.updatedAt,
    signerDeviceId: head.signerDeviceId,
    signatureB64: "",
  };
  return new TextEncoder().encode(`gapacities.v3.head_sig:${JSON.stringify(ordered)}`);
}

async function verifySignedHeadPayload(head: SignedHead, expectedVaultIdHex: string): Promise<boolean> {
  if (
    !head ||
    typeof head !== "object" ||
    head.syncVaultIdHex?.toLowerCase() !== expectedVaultIdHex ||
    !Number.isSafeInteger(head.headSeq) ||
    head.headSeq < 1 ||
    !SHA256_HEX_RE.test(head.headCommitHashHex ?? "") ||
    !Array.isArray(head.activeMembers) ||
    head.activeMembers.length === 0
  ) {
    return false;
  }
  const sigBytes = base64UrlToBytes(head.signatureB64 ?? "");
  if (!sigBytes) return false;
  const msg = buildUnsignedSignedHeadMessage(head);

  if (head.signerDeviceId === OWNER_RECOVERY_ID) {
    const rootPk = base64UrlToBytes(head.rootTrustPubkeyB64);
    return rootPk ? verifyP256LowSSignature(rootPk, msg, sigBytes) : false;
  }

  const signerMember = head.activeMembers.find(
    (m) => m.deviceId === head.signerDeviceId && m.status === "active",
  );
  if (!signerMember) return false;

  for (const pkB64 of [signerMember.signPubkeyB64, signerMember.adminPubkeyB64]) {
    const pk = base64UrlToBytes(pkB64);
    if (pk && (await verifyP256LowSSignature(pk, msg, sigBytes))) {
      return true;
    }
  }
  return false;
}

async function loadExistingHead(
  bucket: R2BucketLite,
  vaultIdHex: string,
): Promise<{ head: SignedHead; rawBytes: Uint8Array; etag: string; r2Etag: string } | null> {
  const obj = await bucket.get(`${vaultIdHex}/head`);
  if (!obj) return null;
  const rawBytes = new Uint8Array(await obj.arrayBuffer());
  const head = JSON.parse(new TextDecoder().decode(rawBytes)) as SignedHead;
  return { head, rawBytes, etag: obj.httpEtag, r2Etag: obj.etag };
}

function resolveAuthorizedDevicePubkeys(head: SignedHead, deviceId: string): string[] {
  if (deviceId === OWNER_RECOVERY_ID) {
    return [head.rootTrustPubkeyB64];
  }
  const active = head.activeMembers.find((m) => m.deviceId === deviceId && m.status === "active");
  if (!active) return [];
  return [active.signPubkeyB64, active.adminPubkeyB64];
}

function parseHttpByteRange(rangeHeader: string | null, totalSize: number): { offset: number; length: number } | null {
  if (!rangeHeader) return null;
  const m = /^bytes=(\d+)-(\d*)$/.exec(rangeHeader.trim());
  if (!m) return null;
  const start = Number(m[1]);
  const end = m[2] === "" ? totalSize - 1 : Number(m[2]);
  if (!Number.isSafeInteger(start) || !Number.isSafeInteger(end) || start > end || start >= totalSize) {
    return null;
  }
  const clampedEnd = Math.min(end, totalSize - 1);
  return { offset: start, length: clampedEnd - start + 1 };
}

export default {
  async fetch(req: Request, env: Env): Promise<Response> {
    const url = new URL(req.url);
    const pathWithQuery = url.pathname + url.search;
    const nowSecs = Math.floor(Date.now() / 1000);

    // Lightweight unauthenticated health probe for connectivity testing in Settings UI
    if (req.method === "GET" && url.pathname === "/v1/ping") {
      return new Response(
        JSON.stringify({
          ok: true,
          service: "gapacities-r2-sync-gate",
          version: 3,
          bootstrapProtected: Boolean(env.BOOTSTRAP_TOKEN?.trim()),
          vaultAllowlistActive: Boolean(env.ALLOWED_VAULT_IDS?.trim()),
        }),
        {
          status: 200,
          headers: { ...SECURITY_HEADERS, "Content-Type": "application/json" },
        },
      );
    }

    // Match `/v1/vault/<vaultIdHex>/<rest...>`
    const routeMatch = /^\/v1\/vault\/([0-9a-fA-F]{64})\/(.+)$/.exec(url.pathname);
    if (!routeMatch) {
      return jsonError(404, "ROUTE_NOT_FOUND");
    }
    const vaultIdHex = routeMatch[1].toLowerCase();
    const subPath = routeMatch[2];
    if (!VAULT_ID_RE.test(vaultIdHex) || subPath.includes("..") || subPath.includes("\\")) {
      return jsonError(400, "INVALID_VAULT_PATH");
    }
    if (!isVaultAllowedByEnv(vaultIdHex, env)) {
      return jsonError(403, "VAULT_NOT_ALLOWED");
    }

    const popOrErr = parseAndPrecheckPopHeaders(req, vaultIdHex, nowSecs);
    if (popOrErr instanceof Response) return popOrErr;

    const existingHeadWrap = await loadExistingHead(env.VAULT_BUCKET, vaultIdHex);

    // 1. `GET /v1/vault/:vid/head` or `PUT /v1/vault/:vid/head`
    if (subPath === "head") {
      if (req.method === "GET") {
        if (!existingHeadWrap) {
          return jsonError(404, "HEAD_NOT_INITIALIZED");
        }
        const pubkeys = resolveAuthorizedDevicePubkeys(existingHeadWrap.head, popOrErr.deviceId);
        if (pubkeys.length === 0) return jsonError(403, "DEVICE_NOT_AUTHORIZED");
        const authErr = await verifyBodyHashAndPop(
          popOrErr,
          "GET",
          pathWithQuery,
          new Uint8Array(0),
          pubkeys,
          nowSecs,
        );
        if (authErr) return authErr;

        return new Response(toExactArrayBuffer(existingHeadWrap.rawBytes), {
          status: 200,
          headers: {
            ...SECURITY_HEADERS,
            "Content-Type": "application/json",
            ETag: existingHeadWrap.etag,
            "X-Gap-Head-Etag": existingHeadWrap.etag,
          },
        });
      }

      if (req.method === "PUT") {
        const bodyBuf = new Uint8Array(await req.arrayBuffer());
        if (bodyBuf.length === 0 || bodyBuf.length > MAX_HEAD_BYTES) {
          return jsonError(413, "HEAD_PAYLOAD_TOO_LARGE");
        }
        let nextHead: SignedHead;
        try {
          nextHead = JSON.parse(new TextDecoder().decode(bodyBuf)) as SignedHead;
        } catch {
          return jsonError(400, "MALFORMED_HEAD_JSON");
        }
        if (!(await verifySignedHeadPayload(nextHead, vaultIdHex))) {
          return jsonError(400, "INVALID_SIGNED_HEAD");
        }

        const ifMatch = req.headers.get("If-Match");
        const ifNoneMatch = req.headers.get("If-None-Match");

        if (!existingHeadWrap) {
          const bootErr = await verifyGenesisBootstrapIfConfigured(req, env);
          if (bootErr) return bootErr;

          // Genesis head creation: requires `If-None-Match: *` and `headSeq === 1`
          if (ifNoneMatch !== "*" || nextHead.headSeq !== 1) {
            return jsonError(412, "GENESIS_PRECONDITION_FAILED");
          }
          const genesisPubkeys = resolveAuthorizedDevicePubkeys(nextHead, popOrErr.deviceId);
          if (genesisPubkeys.length === 0) return jsonError(403, "DEVICE_NOT_IN_GENESIS_HEAD");
          const authErr = await verifyBodyHashAndPop(
            popOrErr,
            "PUT",
            pathWithQuery,
            bodyBuf,
            genesisPubkeys,
            nowSecs,
          );
          if (authErr) return authErr;

          const putRes = await env.VAULT_BUCKET.put(`${vaultIdHex}/head`, bodyBuf, {
            onlyIf: { etagDoesNotMatch: "*" },
            httpMetadata: { contentType: "application/json", cacheControl: "no-store" },
          });
          if (!putRes) {
            const latest = await loadExistingHead(env.VAULT_BUCKET, vaultIdHex);
            return new Response(toExactArrayBuffer(latest ? latest.rawBytes : new Uint8Array(0)), {
              status: 412,
              headers: {
                ...SECURITY_HEADERS,
                ...(latest
                  ? { ETag: latest.etag, "X-Gap-Head-Etag": latest.etag }
                  : {}),
              },
            });
          }
          return new Response(JSON.stringify({ ok: true, etag: putRes.httpEtag }), {
            status: 200,
            headers: {
              ...SECURITY_HEADERS,
              "Content-Type": "application/json",
              ETag: putRes.httpEtag,
              "X-Gap-Head-Etag": putRes.httpEtag,
            },
          });
        }

        // Subsequent head CAS update
        const pubkeys = resolveAuthorizedDevicePubkeys(existingHeadWrap.head, popOrErr.deviceId);
        if (pubkeys.length === 0) return jsonError(403, "DEVICE_REVOKED_OR_UNKNOWN");
        const authErr = await verifyBodyHashAndPop(
          popOrErr,
          "PUT",
          pathWithQuery,
          bodyBuf,
          pubkeys,
          nowSecs,
        );
        if (authErr) return authErr;

        const normalizedIfMatch = normalizeEtagForCompare(ifMatch);
        const expectedEtag = normalizeEtagForCompare(existingHeadWrap.etag) ?? existingHeadWrap.r2Etag;
        if (!normalizedIfMatch || normalizedIfMatch !== expectedEtag) {
          return new Response(toExactArrayBuffer(existingHeadWrap.rawBytes), {
            status: 412,
            headers: {
              ...SECURITY_HEADERS,
              "Content-Type": "application/json",
              ETag: existingHeadWrap.etag,
              "X-Gap-Head-Etag": existingHeadWrap.etag,
            },
          });
        }
        // Strict anti-rollback & root trust continuity enforcement at the Worker edge!
        if (
          nextHead.headSeq <= existingHeadWrap.head.headSeq ||
          nextHead.rootTrustPubkeyB64 !== existingHeadWrap.head.rootTrustPubkeyB64 ||
          nextHead.keyEpoch < existingHeadWrap.head.keyEpoch ||
          nextHead.recoveryEpoch < existingHeadWrap.head.recoveryEpoch
        ) {
          return jsonError(409, "NON_MONOTONIC_HEAD_REJECTED");
        }
        if (
          popOrErr.deviceId === OWNER_RECOVERY_ID &&
          nextHead.recoveryEpoch <= existingHeadWrap.head.recoveryEpoch
        ) {
          return jsonError(409, "RECOVERY_EPOCH_MUST_INCREMENT");
        }

        const putRes = await env.VAULT_BUCKET.put(`${vaultIdHex}/head`, bodyBuf, {
          onlyIf: { etagMatches: existingHeadWrap.r2Etag },
          httpMetadata: { contentType: "application/json", cacheControl: "no-store" },
        });
        if (!putRes) {
          const latest = await loadExistingHead(env.VAULT_BUCKET, vaultIdHex);
          const latestEtag = latest ? latest.etag : existingHeadWrap.etag;
          return new Response(
            toExactArrayBuffer(latest ? latest.rawBytes : existingHeadWrap.rawBytes),
            {
              status: 412,
              headers: {
                ...SECURITY_HEADERS,
                "Content-Type": "application/json",
                ETag: latestEtag,
                "X-Gap-Head-Etag": latestEtag,
              },
            },
          );
        }
        return new Response(JSON.stringify({ ok: true, etag: putRes.httpEtag }), {
          status: 200,
          headers: {
            ...SECURITY_HEADERS,
            "Content-Type": "application/json",
            ETag: putRes.httpEtag,
            "X-Gap-Head-Etag": putRes.httpEtag,
          },
        });
      }

      return jsonError(405, "METHOD_NOT_ALLOWED");
    }

    // 2. 1-RTT Fast Delta Bundle: `GET /v1/vault/:vid/bundle?sinceHash=<64hex>&maxPackBytes=<n>`
    if (subPath === "bundle" && req.method === "GET") {
      if (!existingHeadWrap) {
        return jsonError(404, "HEAD_NOT_INITIALIZED");
      }
      const pubkeys = resolveAuthorizedDevicePubkeys(existingHeadWrap.head, popOrErr.deviceId);
      if (pubkeys.length === 0) return jsonError(403, "DEVICE_NOT_AUTHORIZED");
      const authErr = await verifyBodyHashAndPop(
        popOrErr,
        "GET",
        pathWithQuery,
        new Uint8Array(0),
        pubkeys,
        nowSecs,
      );
      if (authErr) return authErr;

      const sinceHash = (url.searchParams.get("sinceHash") ?? "").toLowerCase();
      if (sinceHash !== "" && !SHA256_HEX_RE.test(sinceHash)) {
        return jsonError(400, "INVALID_SINCE_HASH");
      }
      const requestedBudget = Number(url.searchParams.get("maxPackBytes") ?? DEFAULT_BUNDLE_PACK_BUDGET_BYTES);
      const packBudget = Number.isSafeInteger(requestedBudget) && requestedBudget >= 0
        ? Math.min(requestedBudget, MAX_BUNDLE_PACK_BUDGET_BYTES)
        : DEFAULT_BUNDLE_PACK_BUDGET_BYTES;

      const head = existingHeadWrap.head;
      const headB64 = bytesToBase64Url(existingHeadWrap.rawBytes);
      if (sinceHash && sinceHash === head.headCommitHashHex.toLowerCase()) {
        return new Response(
          JSON.stringify({
            upToDate: true,
            truncated: false,
            headB64,
            etag: existingHeadWrap.etag,
            commitsB64: [],
            packsB64: {},
          }),
          {
            status: 200,
            headers: {
              ...SECURITY_HEADERS,
              "Content-Type": "application/json",
              ETag: existingHeadWrap.etag,
              "X-Gap-Head-Etag": existingHeadWrap.etag,
            },
          },
        );
      }

      const stopHash = sinceHash || "0".repeat(64);
      const commitsRevB64: string[] = [];
      const packIdsToFetch: string[] = [];
      let packBytesPlanned = 0;
      let cursor = head.headCommitHashHex.toLowerCase();
      let truncated = false;

      for (let step = 0; step < MAX_BUNDLE_COMMITS; step++) {
        if (cursor === stopHash || cursor === "0".repeat(64)) {
          break;
        }
        const cObj = await env.VAULT_BUCKET.get(`${vaultIdHex}/commits/${cursor}`);
        if (!cObj) {
          truncated = true;
          break;
        }
        const rawCommit = new Uint8Array(await cObj.arrayBuffer());
        commitsRevB64.push(bytesToBase64Url(rawCommit));
        let parsed: CommitLite;
        try {
          parsed = JSON.parse(new TextDecoder().decode(rawCommit)) as CommitLite;
        } catch {
          truncated = true;
          break;
        }
        if (parsed.writerId !== popOrErr.deviceId && Array.isArray(parsed.packs)) {
          for (const p of parsed.packs) {
            if (p?.packId && /^[0-9a-f]{32}$/.test(p.packId)) {
              const est = typeof p.byteLen === "number" && p.byteLen > 0 ? p.byteLen : 8192;
              if (packBytesPlanned + est <= packBudget) {
                packBytesPlanned += est;
                packIdsToFetch.push(p.packId);
              }
            }
          }
        }
        const prev = (parsed.prevCommitHashHex ?? "").toLowerCase();
        if (!SHA256_HEX_RE.test(prev)) {
          truncated = true;
          break;
        }
        cursor = prev;
        if (step === MAX_BUNDLE_COMMITS - 1 && cursor !== stopHash && cursor !== "0".repeat(64)) {
          truncated = true;
        }
      }

      if (cursor !== stopHash) {
        truncated = true;
      }

      commitsRevB64.reverse();
      const packsB64: Record<string, string> = {};
      if (!truncated && packIdsToFetch.length > 0) {
        const uniquePackIds = [...new Set(packIdsToFetch)];
        const fetched = await Promise.all(
          uniquePackIds.map(async (pid) => {
            const pObj = await env.VAULT_BUCKET.get(`${vaultIdHex}/packs/${pid}`);
            if (!pObj) return null;
            return [pid, bytesToBase64Url(new Uint8Array(await pObj.arrayBuffer()))] as const;
          }),
        );
        for (const entry of fetched) {
          if (entry) packsB64[entry[0]] = entry[1];
        }
      }

      return new Response(
        JSON.stringify({
          upToDate: false,
          truncated,
          headB64,
          etag: existingHeadWrap.etag,
          commitsB64: truncated ? [] : commitsRevB64,
          packsB64,
        }),
        {
          status: 200,
          headers: {
            ...SECURITY_HEADERS,
            "Content-Type": "application/json",
            ETag: existingHeadWrap.etag,
            "X-Gap-Head-Etag": existingHeadWrap.etag,
          },
        },
      );
    }

    // 3. Zero-PSK Pairing Rendezvous:
    //    - `PUT /v1/vault/:vid/pairing/invite/:inviteId` (active admin member registers ephemeral slot)
    //    - `PUT /v1/vault/:vid/pairing/join/:inviteId`   (joining device submits public keys + PSK MAC)
    //    - `GET /v1/vault/:vid/pairing/join/:inviteId`   (active admin member polls pending join request)
    const pairMatch = /^pairing\/(invite|join)\/([0-9a-f]{32})$/.exec(subPath);
    if (pairMatch) {
      const kind = pairMatch[1];
      const inviteId = pairMatch[2];
      if (!INVITE_ID_RE.test(inviteId)) {
        return jsonError(400, "INVALID_INVITE_ID");
      }
      if (!existingHeadWrap) {
        return jsonError(404, "VAULT_NOT_INITIALIZED");
      }
      const inviteKey = `${vaultIdHex}/pairing_invites/${inviteId}`;
      const joinKey = `${vaultIdHex}/pairing_joins/${inviteId}`;

      if (kind === "invite" && req.method === "PUT") {
        const pubkeys = resolveAuthorizedDevicePubkeys(existingHeadWrap.head, popOrErr.deviceId);
        if (pubkeys.length === 0) return jsonError(403, "DEVICE_NOT_AUTHORIZED");
        const bodyBuf = new Uint8Array(await req.arrayBuffer());
        if (bodyBuf.length === 0 || bodyBuf.length > 1024) {
          return jsonError(413, "INVITE_SLOT_TOO_LARGE");
        }
        const authErr = await verifyBodyHashAndPop(
          popOrErr,
          "PUT",
          pathWithQuery,
          bodyBuf,
          pubkeys,
          nowSecs,
        );
        if (authErr) return authErr;

        let slot: PairingInviteSlot;
        try {
          const parsed = JSON.parse(new TextDecoder().decode(bodyBuf)) as { expiresAtEpoch?: number };
          const exp = Number(parsed.expiresAtEpoch ?? 0);
          if (!Number.isSafeInteger(exp) || exp <= nowSecs || exp > nowSecs + 900) {
            return jsonError(400, "INVALID_INVITE_EXPIRY");
          }
          slot = { expiresAtEpoch: exp, issuerDeviceId: popOrErr.deviceId };
        } catch {
          return jsonError(400, "MALFORMED_INVITE_SLOT");
        }

        const slotBytes = new TextEncoder().encode(JSON.stringify(slot));
        await env.VAULT_BUCKET.put(inviteKey, slotBytes, {
          httpMetadata: { contentType: "application/json", cacheControl: "no-store" },
        });
        return new Response(JSON.stringify({ ok: true }), {
          status: 201,
          headers: { ...SECURITY_HEADERS, "Content-Type": "application/json" },
        });
      }

      if (kind === "join" && req.method === "PUT") {
        const invObj = await env.VAULT_BUCKET.get(inviteKey);
        if (!invObj) {
          return jsonError(404, "INVITE_NOT_FOUND");
        }
        const slot = JSON.parse(
          new TextDecoder().decode(new Uint8Array(await invObj.arrayBuffer())),
        ) as PairingInviteSlot;
        if (!slot || slot.expiresAtEpoch < nowSecs) {
          return jsonError(410, "INVITE_EXPIRED");
        }

        const bodyBuf = new Uint8Array(await req.arrayBuffer());
        if (bodyBuf.length === 0 || bodyBuf.length > MAX_PAIRING_BYTES) {
          return jsonError(413, "JOIN_PAYLOAD_TOO_LARGE");
        }
        let joinReq: {
          syncVaultIdHex?: string;
          deviceId?: string;
          signPubkeyB64?: string;
          pskMacHex?: string;
          signatureB64?: string;
        };
        try {
          joinReq = JSON.parse(new TextDecoder().decode(bodyBuf));
        } catch {
          return jsonError(400, "MALFORMED_JOIN_JSON");
        }
        if (
          joinReq.syncVaultIdHex?.toLowerCase() !== vaultIdHex ||
          joinReq.deviceId !== popOrErr.deviceId ||
          !joinReq.signPubkeyB64 ||
          !SHA256_HEX_RE.test(joinReq.pskMacHex ?? "")
        ) {
          return jsonError(400, "INVALID_JOIN_FIELDS");
        }

        // Joining device proves possession of its newly minted P-256 `signPubkeyB64`
        const authErr = await verifyBodyHashAndPop(
          popOrErr,
          "PUT",
          pathWithQuery,
          bodyBuf,
          [joinReq.signPubkeyB64],
          nowSecs,
        );
        if (authErr) return authErr;

        const putRes = await env.VAULT_BUCKET.put(joinKey, bodyBuf, {
          onlyIf: { etagDoesNotMatch: "*" },
          httpMetadata: { contentType: "application/json", cacheControl: "no-store" },
        });
        if (!putRes) {
          return jsonError(409, "JOIN_ALREADY_SUBMITTED_FOR_INVITE");
        }
        return new Response(JSON.stringify({ ok: true }), {
          status: 201,
          headers: { ...SECURITY_HEADERS, "Content-Type": "application/json" },
        });
      }

      if (kind === "join" && req.method === "GET") {
        const pubkeys = resolveAuthorizedDevicePubkeys(existingHeadWrap.head, popOrErr.deviceId);
        if (pubkeys.length === 0) return jsonError(403, "DEVICE_NOT_AUTHORIZED");
        const authErr = await verifyBodyHashAndPop(
          popOrErr,
          "GET",
          pathWithQuery,
          new Uint8Array(0),
          pubkeys,
          nowSecs,
        );
        if (authErr) return authErr;

        const joinObj = await env.VAULT_BUCKET.get(joinKey);
        if (!joinObj) {
          return jsonError(404, "JOIN_REQUEST_PENDING");
        }
        return new Response(await joinObj.arrayBuffer(), {
          status: 200,
          headers: { ...SECURITY_HEADERS, "Content-Type": "application/json" },
        });
      }

      return jsonError(405, "METHOD_NOT_ALLOWED");
    }

    // 4. Immutable Objects: `/v1/vault/:vid/obj/<commits|packs|blobs|invites>/...`
    const objMatch = /^obj\/(.+)$/.exec(subPath);
    if (objMatch) {
      const relKey = objMatch[1];
      if (!SAFE_OBJ_KEY_RE.test(relKey)) {
        return jsonError(400, "INVALID_OBJECT_KEY");
      }
      const r2Key = `${vaultIdHex}/${relKey}`;

      if (req.method === "PUT") {
        const bodyBuf = new Uint8Array(await req.arrayBuffer());
        if (bodyBuf.length > MAX_SINGLE_PUT_BYTES) {
          return jsonError(413, "OBJECT_TOO_LARGE_USE_MULTIPART");
        }

        // Bootstrap exception ONLY for `commits/<64_hex>` (`seq === 1` genesis commit) before `head` exists
        let pubkeys: string[] = [];
        if (!existingHeadWrap && relKey.startsWith("commits/")) {
          const bootErr = await verifyGenesisBootstrapIfConfigured(req, env);
          if (bootErr) return bootErr;
          try {
            const cJson = JSON.parse(new TextDecoder().decode(bodyBuf)) as {
              seq?: number;
              commitKind?: string;
              members?: MemberPublicRecord[];
            };
            const first = cJson.members?.[0];
            if (cJson.seq === 1 && cJson.commitKind === "genesis" && first && first.deviceId === popOrErr.deviceId) {
              pubkeys = [first.signPubkeyB64, first.adminPubkeyB64];
            }
          } catch {
            return jsonError(400, "MALFORMED_GENESIS_COMMIT");
          }
        } else if (existingHeadWrap) {
          pubkeys = resolveAuthorizedDevicePubkeys(existingHeadWrap.head, popOrErr.deviceId);
        }
        if (pubkeys.length === 0) return jsonError(403, "DEVICE_NOT_AUTHORIZED");

        const authErr = await verifyBodyHashAndPop(
          popOrErr,
          "PUT",
          pathWithQuery,
          bodyBuf,
          pubkeys,
          nowSecs,
        );
        if (authErr) return authErr;

        const putRes = await env.VAULT_BUCKET.put(r2Key, bodyBuf, {
          onlyIf: { etagDoesNotMatch: "*" },
          httpMetadata: { contentType: "application/octet-stream", cacheControl: "no-store" },
        });
        if (!putRes) {
          return jsonError(409, "IMMUTABLE_OBJECT_ALREADY_EXISTS");
        }
        return new Response(JSON.stringify({ ok: true, etag: putRes.httpEtag }), {
          status: 201,
          headers: { ...SECURITY_HEADERS, "Content-Type": "application/json" },
        });
      }

      if (req.method === "GET") {
        if (!existingHeadWrap) return jsonError(404, "VAULT_NOT_INITIALIZED");
        const pubkeys = resolveAuthorizedDevicePubkeys(existingHeadWrap.head, popOrErr.deviceId);
        if (pubkeys.length === 0) return jsonError(403, "DEVICE_NOT_AUTHORIZED");
        const authErr = await verifyBodyHashAndPop(
          popOrErr,
          "GET",
          pathWithQuery,
          new Uint8Array(0),
          pubkeys,
          nowSecs,
        );
        if (authErr) return authErr;

        const rangeHdr = req.headers.get("Range");
        if (rangeHdr) {
          const meta = await env.VAULT_BUCKET.head(r2Key);
          if (!meta) return jsonError(404, "OBJECT_NOT_FOUND");
          const parsedRange = parseHttpByteRange(rangeHdr, meta.size);
          if (!parsedRange) return jsonError(416, "INVALID_BYTE_RANGE");
          const obj = await env.VAULT_BUCKET.get(r2Key, { range: parsedRange });
          if (!obj) return jsonError(404, "OBJECT_NOT_FOUND");
          const endIncl = parsedRange.offset + parsedRange.length - 1;
          return new Response(obj.body, {
            status: 206,
            headers: {
              ...SECURITY_HEADERS,
              "Content-Type": "application/octet-stream",
              "Content-Length": String(parsedRange.length),
              "Content-Range": `bytes ${parsedRange.offset}-${endIncl}/${meta.size}`,
              ETag: obj.httpEtag,
            },
          });
        }

        const obj = await env.VAULT_BUCKET.get(r2Key);
        if (!obj) return jsonError(404, "OBJECT_NOT_FOUND");
        return new Response(obj.body, {
          status: 200,
          headers: {
            ...SECURITY_HEADERS,
            "Content-Type": "application/octet-stream",
            "Content-Length": String(obj.size),
            ETag: obj.httpEtag,
          },
        });
      }

      return jsonError(405, "METHOD_NOT_ALLOWED");
    }

    // 5. 16 MiB Multipart Upload for Large `GCBLOB02` Attachments:
    //    - `POST /v1/vault/:vid/multipart/blobs/<id>` (init)
    //    - `PUT  /v1/vault/:vid/multipart/blobs/<id>/part/<n>?uploadId=...`
    //    - `POST /v1/vault/:vid/multipart/blobs/<id>/complete`
    const mpInitMatch = /^multipart\/(blobs\/[0-9a-f]{32})$/.exec(subPath);
    if (mpInitMatch && req.method === "POST") {
      if (!existingHeadWrap) return jsonError(404, "VAULT_NOT_INITIALIZED");
      const pubkeys = resolveAuthorizedDevicePubkeys(existingHeadWrap.head, popOrErr.deviceId);
      if (pubkeys.length === 0) return jsonError(403, "DEVICE_NOT_AUTHORIZED");
      const authErr = await verifyBodyHashAndPop(
        popOrErr,
        "POST",
        pathWithQuery,
        new Uint8Array(0),
        pubkeys,
        nowSecs,
      );
      if (authErr) return authErr;

      const r2Key = `${vaultIdHex}/${mpInitMatch[1]}`;
      if (await env.VAULT_BUCKET.head(r2Key)) {
        return jsonError(409, "IMMUTABLE_BLOB_ALREADY_EXISTS");
      }
      const mp = await env.VAULT_BUCKET.createMultipartUpload(r2Key);
      return new Response(JSON.stringify({ uploadId: mp.uploadId }), {
        status: 200,
        headers: { ...SECURITY_HEADERS, "Content-Type": "application/json" },
      });
    }

    const mpPartMatch = /^multipart\/(blobs\/[0-9a-f]{32})\/part\/([0-9]{1,5})$/.exec(subPath);
    if (mpPartMatch && req.method === "PUT") {
      if (!existingHeadWrap) return jsonError(404, "VAULT_NOT_INITIALIZED");
      const pubkeys = resolveAuthorizedDevicePubkeys(existingHeadWrap.head, popOrErr.deviceId);
      if (pubkeys.length === 0) return jsonError(403, "DEVICE_NOT_AUTHORIZED");

      const uploadId = url.searchParams.get("uploadId") ?? "";
      const partNum = Number(mpPartMatch[2]);
      if (!uploadId || partNum < 1 || partNum > 10000) {
        return jsonError(400, "INVALID_MULTIPART_PARAMS");
      }
      const chunk = new Uint8Array(await req.arrayBuffer());
      if (chunk.length === 0 || chunk.length > MAX_SINGLE_PUT_BYTES) {
        return jsonError(413, "INVALID_PART_SIZE");
      }
      const authErr = await verifyBodyHashAndPop(
        popOrErr,
        "PUT",
        pathWithQuery,
        chunk,
        pubkeys,
        nowSecs,
      );
      if (authErr) return authErr;

      const mp = env.VAULT_BUCKET.resumeMultipartUpload(`${vaultIdHex}/${mpPartMatch[1]}`, uploadId);
      const uploaded = await mp.uploadPart(partNum, chunk);
      return new Response(JSON.stringify({ partNumber: uploaded.partNumber, etag: uploaded.etag }), {
        status: 200,
        headers: { ...SECURITY_HEADERS, "Content-Type": "application/json" },
      });
    }

    const mpCompMatch = /^multipart\/(blobs\/[0-9a-f]{32})\/complete$/.exec(subPath);
    if (mpCompMatch && req.method === "POST") {
      if (!existingHeadWrap) return jsonError(404, "VAULT_NOT_INITIALIZED");
      const pubkeys = resolveAuthorizedDevicePubkeys(existingHeadWrap.head, popOrErr.deviceId);
      if (pubkeys.length === 0) return jsonError(403, "DEVICE_NOT_AUTHORIZED");

      const bodyBuf = new Uint8Array(await req.arrayBuffer());
      const authErr = await verifyBodyHashAndPop(
        popOrErr,
        "POST",
        pathWithQuery,
        bodyBuf,
        pubkeys,
        nowSecs,
      );
      if (authErr) return authErr;

      const r2Key = `${vaultIdHex}/${mpCompMatch[1]}`;
      if (await env.VAULT_BUCKET.head(r2Key)) {
        return jsonError(409, "IMMUTABLE_BLOB_ALREADY_EXISTS");
      }
      const parsed = JSON.parse(new TextDecoder().decode(bodyBuf)) as {
        uploadId: string;
        parts: R2UploadedPartLite[];
      };
      const mp = env.VAULT_BUCKET.resumeMultipartUpload(r2Key, parsed.uploadId);
      const completed = await mp.complete(parsed.parts);
      return new Response(JSON.stringify({ ok: true, etag: completed.httpEtag }), {
        status: 200,
        headers: { ...SECURITY_HEADERS, "Content-Type": "application/json" },
      });
    }

    return jsonError(404, "ENDPOINT_NOT_FOUND");
  },
};
