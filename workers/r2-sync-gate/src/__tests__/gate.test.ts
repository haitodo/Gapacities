import { beforeEach, describe, expect, it } from "vitest";
import worker, {
  buildCanonicalPopMessage,
  type Env,
  type MemberPublicRecord,
  normalizeEtagForCompare,
  type R2BucketLite,
  type R2Conditional,
  type R2GetOptionsLite,
  type R2MultipartUploadLite,
  type R2ObjectBodyLite,
  type R2ObjectMetaLite,
  type R2PutOptionsLite,
  type R2UploadedPartLite,
  resetReplayCacheForTests,
  type SignedHead,
} from "../index";

const P256_ORDER_N = 0xffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551n;
const P256_HALF_ORDER = P256_ORDER_N >> 1n;

function bytesToHex(bytes: Uint8Array): string {
  return Array.from(bytes)
    .map((b) => b.toString(16).padStart(2, "0"))
    .join("");
}

function toExactArrayBuffer(bytes: Uint8Array): ArrayBuffer {
  const out = new ArrayBuffer(bytes.byteLength);
  new Uint8Array(out).set(bytes);
  return out;
}

function bytesToBase64Url(bytes: Uint8Array): string {
  let bin = "";
  for (let i = 0; i < bytes.length; i++) bin += String.fromCharCode(bytes[i]);
  return btoa(bin).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/g, "");
}

function bytesToBigInt(bytes: Uint8Array): bigint {
  let v = 0n;
  for (const b of bytes) v = (v << 8n) | BigInt(b);
  return v;
}

function bigIntTo32Bytes(val: bigint): Uint8Array {
  const out = new Uint8Array(32);
  let cur = val;
  for (let i = 31; i >= 0; i--) {
    out[i] = Number(cur & 0xffn);
    cur >>= 8n;
  }
  return out;
}

function normalizeLowS(sigP1363: Uint8Array): Uint8Array {
  const s = bytesToBigInt(sigP1363.subarray(32, 64));
  if (s <= P256_HALF_ORDER) return sigP1363;
  const lowS = P256_ORDER_N - s;
  const out = new Uint8Array(64);
  out.set(sigP1363.subarray(0, 32), 0);
  out.set(bigIntTo32Bytes(lowS), 32);
  return out;
}

function forceHighS(sigLowS: Uint8Array): Uint8Array {
  const s = bytesToBigInt(sigLowS.subarray(32, 64));
  const highS = P256_ORDER_N - s;
  const out = new Uint8Array(64);
  out.set(sigLowS.subarray(0, 32), 0);
  out.set(bigIntTo32Bytes(highS), 32);
  return out;
}

async function generateTestP256Identity() {
  const kp = await crypto.subtle.generateKey(
    { name: "ECDSA", namedCurve: "P-256" },
    true,
    ["sign", "verify"],
  );
  const rawPub = new Uint8Array(await crypto.subtle.exportKey("raw", kp.publicKey));
  return {
    privateKey: kp.privateKey,
    publicKeyB64: bytesToBase64Url(rawPub),
    async signLowS(msg: Uint8Array): Promise<Uint8Array> {
      const rawSig = new Uint8Array(
        await crypto.subtle.sign(
          { name: "ECDSA", hash: "SHA-256" },
          kp.privateKey,
          toExactArrayBuffer(msg),
        ),
      );
      return normalizeLowS(rawSig);
    },
  };
}

class MockR2Bucket implements R2BucketLite {
  private store = new Map<string, { bytes: Uint8Array; etag: string }>();
  private multiparts = new Map<string, Map<number, Uint8Array>>();
  private seq = 0;

  async head(key: string): Promise<R2ObjectMetaLite | null> {
    const entry = this.store.get(key);
    if (!entry) return null;
    return { key, size: entry.bytes.length, etag: entry.etag, httpEtag: `"${entry.etag}"` };
  }

  async get(key: string, options?: R2GetOptionsLite): Promise<R2ObjectBodyLite | null> {
    const entry = this.store.get(key);
    if (!entry) return null;
    let slice = entry.bytes;
    if (options?.range) {
      const off = options.range.offset ?? 0;
      const len = options.range.length ?? entry.bytes.length - off;
      slice = entry.bytes.subarray(off, off + len);
    }
    const copy = new Uint8Array(slice);
    return {
      key,
      size: entry.bytes.length,
      etag: entry.etag,
      httpEtag: `"${entry.etag}"`,
      body: new ReadableStream({
        start(ctrl) {
          ctrl.enqueue(copy);
          ctrl.close();
        },
      }),
      async arrayBuffer() {
        return copy.buffer.slice(copy.byteOffset, copy.byteOffset + copy.byteLength);
      },
    };
  }

  async put(
    key: string,
    value: ArrayBuffer | Uint8Array,
    options?: R2PutOptionsLite,
  ): Promise<R2ObjectMetaLite | null> {
    const cur = this.store.get(key);
    const cond: R2Conditional | undefined = options?.onlyIf;
    if (cond?.etagDoesNotMatch === "*" && cur) {
      return null;
    }
    if (cond?.etagMatches !== undefined && (!cur || cur.etag !== cond.etagMatches)) {
      return null;
    }
    this.seq += 1;
    const bytes = value instanceof Uint8Array ? new Uint8Array(value) : new Uint8Array(value);
    const etag = `mock-etag-${this.seq}`;
    this.store.set(key, { bytes, etag });
    return { key, size: bytes.length, etag, httpEtag: `"${etag}"` };
  }

  async createMultipartUpload(key: string): Promise<R2MultipartUploadLite> {
    this.seq += 1;
    const uploadId = `mp_${this.seq}`;
    this.multiparts.set(`${key}::${uploadId}`, new Map());
    return this.resumeMultipartUpload(key, uploadId);
  }

  resumeMultipartUpload(key: string, uploadId: string): R2MultipartUploadLite {
    const partsMap = this.multiparts.get(`${key}::${uploadId}`);
    return {
      uploadId,
      uploadPart: async (partNumber: number, value: ArrayBuffer | Uint8Array) => {
        if (!partsMap) throw new Error("Unknown uploadId");
        const b = value instanceof Uint8Array ? new Uint8Array(value) : new Uint8Array(value);
        partsMap.set(partNumber, b);
        return { partNumber, etag: `"part-${partNumber}"` };
      },
      complete: async (uploadedParts: R2UploadedPartLite[]) => {
        if (!partsMap) throw new Error("Unknown uploadId");
        const ordered = [...uploadedParts].sort((a, b) => a.partNumber - b.partNumber);
        const total = ordered.reduce((acc, p) => acc + (partsMap.get(p.partNumber)?.length ?? 0), 0);
        const merged = new Uint8Array(total);
        let off = 0;
        for (const p of ordered) {
          const chunk = partsMap.get(p.partNumber)!;
          merged.set(chunk, off);
          off += chunk.length;
        }
        this.multiparts.delete(`${key}::${uploadId}`);
        this.seq += 1;
        const etag = `mp-etag-${this.seq}`;
        this.store.set(key, { bytes: merged, etag });
        return { key, size: merged.length, etag, httpEtag: `"${etag}"` };
      },
      abort: async () => {
        this.multiparts.delete(`${key}::${uploadId}`);
      },
    };
  }
}

let nonceCounter = 0;
async function buildSignedRequest(
  url: string,
  method: string,
  vaultIdHex: string,
  deviceId: string,
  signer: { signLowS(msg: Uint8Array): Promise<Uint8Array> },
  body: Uint8Array = new Uint8Array(0),
  extraHeaders: Record<string, string> = {},
  overrideSig?: Uint8Array,
): Promise<Request> {
  const u = new URL(url);
  const pathWithQuery = u.pathname + u.search;
  const ts = Math.floor(Date.now() / 1000);
  nonceCounter += 1;
  const nonceHex = nonceCounter.toString(16).padStart(32, "0");
  const bodyShaHex = bytesToHex(
    new Uint8Array(await crypto.subtle.digest("SHA-256", toExactArrayBuffer(body))),
  );
  const msg = buildCanonicalPopMessage(vaultIdHex, deviceId, method, pathWithQuery, ts, nonceHex, bodyShaHex);
  const sig = overrideSig ?? (await signer.signLowS(msg));

  return new Request(url, {
    method,
    headers: {
      "X-Gap-Vault-Id": vaultIdHex,
      "X-Gap-Device-Id": deviceId,
      "X-Gap-Timestamp": String(ts),
      "X-Gap-Nonce": nonceHex,
      "X-Gap-Body-Sha256": bodyShaHex,
      "X-Gap-Signature": bytesToBase64Url(sig),
      ...extraHeaders,
    },
    body: method === "GET" ? undefined : toExactArrayBuffer(body),
  });
}

async function signHead(
  head: Omit<SignedHead, "signatureB64">,
  signer: { signLowS(msg: Uint8Array): Promise<Uint8Array> },
): Promise<SignedHead> {
  const unsigned = { ...head, signatureB64: "" };
  const msg = new TextEncoder().encode(`gapacities.v3.head_sig:${JSON.stringify(unsigned)}`);
  const sig = await signer.signLowS(msg);
  return { ...head, signatureB64: bytesToBase64Url(sig) };
}

describe("Stateless Cloudflare Worker R2 Sync Gate (v3)", () => {
  const vaultIdHex = "a1".repeat(32);
  let env: Env;

  beforeEach(() => {
    resetReplayCacheForTests();
    env = { VAULT_BUCKET: new MockR2Bucket() };
  });

  it("enforces Genesis, low-S P-256 PoP, replay protection, head CAS 412, revocation, and Shamir recovery", async () => {
    const rootId = await generateTestP256Identity();
    const winSign = await generateTestP256Identity();
    const winAdmin = await generateTestP256Identity();
    const andSign = await generateTestP256Identity();
    const andAdmin = await generateTestP256Identity();

    const winMember: MemberPublicRecord = {
      deviceId: "dev_win_01",
      displayName: "Windows Studio",
      platform: "windows",
      writerOrd: 1,
      signPubkeyB64: winSign.publicKeyB64,
      adminPubkeyB64: winAdmin.publicKeyB64,
      kemPubkeyB64: "kem_win",
      status: "active",
      addedAtSeq: 1,
      revokedAtSeq: null,
    };
    const andMember: MemberPublicRecord = {
      deviceId: "dev_and_02",
      displayName: "Pixel 9",
      platform: "android",
      writerOrd: 2,
      signPubkeyB64: andSign.publicKeyB64,
      adminPubkeyB64: andAdmin.publicKeyB64,
      kemPubkeyB64: "kem_and",
      status: "active",
      addedAtSeq: 2,
      revokedAtSeq: null,
    };

    // 1. Genesis commit + Genesis head (`If-None-Match: *`)
    const genesisCommitBytes = new TextEncoder().encode(
      JSON.stringify({ seq: 1, commitKind: "genesis", members: [winMember] }),
    );
    const commitHash1 = "11".repeat(32);
    const putCommitReq = await buildSignedRequest(
      `https://sync.example.com/v1/vault/${vaultIdHex}/obj/commits/${commitHash1}`,
      "PUT",
      vaultIdHex,
      winMember.deviceId,
      winSign,
      genesisCommitBytes,
      { "If-None-Match": "*" },
    );
    const putCommitResp = await worker.fetch(putCommitReq, env);
    expect(putCommitResp.status).toBe(201);
    expect(putCommitResp.headers.get("Cache-Control")).toContain("no-store");

    // Replay of identical request MUST fail with 409 REPLAYED_NONCE!
    const replayReq = new Request(putCommitReq.url, {
      method: "PUT",
      headers: putCommitReq.headers,
      body: genesisCommitBytes,
    });
    const replayCheck = await worker.fetch(replayReq, env);
    expect(replayCheck.status).toBe(409);

    const head1 = await signHead(
      {
        syncVaultIdHex: vaultIdHex,
        rootTrustPubkeyB64: rootId.publicKeyB64,
        headSeq: 1,
        headCommitHashHex: commitHash1,
        keyEpoch: 1,
        recoveryEpoch: 1,
        minCheckpointSeq: 1,
        activeMembers: [winMember, andMember],
        updatedAt: "2026-12-02T00:00:00Z",
        signerDeviceId: winMember.deviceId,
      },
      winAdmin,
    );
    const head1Bytes = new TextEncoder().encode(JSON.stringify(head1));
    const putHead1 = await worker.fetch(
      await buildSignedRequest(
        `https://sync.example.com/v1/vault/${vaultIdHex}/head`,
        "PUT",
        vaultIdHex,
        winMember.deviceId,
        winSign,
        head1Bytes,
        { "If-None-Match": "*" },
      ),
      env,
    );
    expect(putHead1.status).toBe(200);
    const etag1 = putHead1.headers.get("ETag")!;
    expect(etag1).toBeTruthy();

    // 2. Reject malleable High-S ECDSA signature!
    const getUrl = `https://sync.example.com/v1/vault/${vaultIdHex}/head`;
    const ts = Math.floor(Date.now() / 1000);
    const emptySha = bytesToHex(new Uint8Array(await crypto.subtle.digest("SHA-256", new Uint8Array(0))));
    const msgLow = buildCanonicalPopMessage(
      vaultIdHex,
      winMember.deviceId,
      "GET",
      `/v1/vault/${vaultIdHex}/head`,
      ts,
      "ff".repeat(16),
      emptySha,
    );
    const highSSig = forceHighS(await winSign.signLowS(msgLow));
    const highSResp = await worker.fetch(
      new Request(getUrl, {
        method: "GET",
        headers: {
          "X-Gap-Vault-Id": vaultIdHex,
          "X-Gap-Device-Id": winMember.deviceId,
          "X-Gap-Timestamp": String(ts),
          "X-Gap-Nonce": "ff".repeat(16),
          "X-Gap-Body-Sha256": emptySha,
          "X-Gap-Signature": bytesToBase64Url(highSSig),
        },
      }),
      env,
    );
    expect(highSResp.status).toBe(403);

    // 3. Stale ETag on head CAS returns 412 Precondition Failed + current ETag + current SignedHead!
    const head2RevokeAnd = await signHead(
      {
        syncVaultIdHex: vaultIdHex,
        rootTrustPubkeyB64: rootId.publicKeyB64,
        headSeq: 2,
        headCommitHashHex: "22".repeat(32),
        keyEpoch: 2,
        recoveryEpoch: 1,
        minCheckpointSeq: 1,
        activeMembers: [winMember], // `andMember` revoked!
        updatedAt: "2026-12-02T00:01:00Z",
        signerDeviceId: winMember.deviceId,
      },
      winAdmin,
    );
    const head2Bytes = new TextEncoder().encode(JSON.stringify(head2RevokeAnd));
    const cas412 = await worker.fetch(
      await buildSignedRequest(
        getUrl,
        "PUT",
        vaultIdHex,
        winMember.deviceId,
        winSign,
        head2Bytes,
        { "If-Match": '"wrong-etag"' },
      ),
      env,
    );
    expect(cas412.status).toBe(412);
    expect(cas412.headers.get("ETag")).toBe(etag1);

    // Succeeds with matching `etag1`
    const cas200 = await worker.fetch(
      await buildSignedRequest(
        getUrl,
        "PUT",
        vaultIdHex,
        winMember.deviceId,
        winSign,
        head2Bytes,
        { "If-Match": etag1 },
      ),
      env,
    );
    expect(cas200.status).toBe(200);
    const etag2 = cas200.headers.get("ETag")!;

    // 4. Revoked Android device is IMMEDIATELY denied (403) at Worker edge!
    const revokedRead = await worker.fetch(
      await buildSignedRequest(getUrl, "GET", vaultIdHex, andMember.deviceId, andSign),
      env,
    );
    expect(revokedRead.status).toBe(403);

    // 5. All-device-loss Shamir recovery (`owner_recovery`) succeeds ONLY when `recoveryEpoch` increments!
    const recDev = await generateTestP256Identity();
    const recMember: MemberPublicRecord = {
      deviceId: "dev_rec_03",
      displayName: "Recovered Device",
      platform: "windows",
      writerOrd: 3,
      signPubkeyB64: recDev.publicKeyB64,
      adminPubkeyB64: recDev.publicKeyB64,
      kemPubkeyB64: "kem_rec",
      status: "active",
      addedAtSeq: 3,
      revokedAtSeq: null,
    };
    const head3Rec = await signHead(
      {
        syncVaultIdHex: vaultIdHex,
        rootTrustPubkeyB64: rootId.publicKeyB64,
        headSeq: 3,
        headCommitHashHex: "33".repeat(32),
        keyEpoch: 3,
        recoveryEpoch: 2,
        minCheckpointSeq: 1,
        activeMembers: [recMember],
        updatedAt: "2026-12-02T00:02:00Z",
        signerDeviceId: "owner_recovery",
      },
      rootId,
    );
    const recPut = await worker.fetch(
      await buildSignedRequest(
        getUrl,
        "PUT",
        vaultIdHex,
        "owner_recovery",
        rootId,
        new TextEncoder().encode(JSON.stringify(head3Rec)),
        { "If-Match": etag2 },
      ),
      env,
    );
    expect(recPut.status).toBe(200);
  });

  it("supports Multipart Blob Upload and HTTP Range (206 Partial Content) chunk hydration", async () => {
    const rootId = await generateTestP256Identity();
    const dev = await generateTestP256Identity();
    const member: MemberPublicRecord = {
      deviceId: "dev_mp_01",
      displayName: "Desktop",
      platform: "windows",
      writerOrd: 1,
      signPubkeyB64: dev.publicKeyB64,
      adminPubkeyB64: dev.publicKeyB64,
      kemPubkeyB64: "kem_mp",
      status: "active",
      addedAtSeq: 1,
      revokedAtSeq: null,
    };
    const head = await signHead(
      {
        syncVaultIdHex: vaultIdHex,
        rootTrustPubkeyB64: rootId.publicKeyB64,
        headSeq: 1,
        headCommitHashHex: "aa".repeat(32),
        keyEpoch: 1,
        recoveryEpoch: 1,
        minCheckpointSeq: 1,
        activeMembers: [member],
        updatedAt: "2026-12-02T00:00:00Z",
        signerDeviceId: member.deviceId,
      },
      dev,
    );
    await worker.fetch(
      await buildSignedRequest(
        `https://sync.example.com/v1/vault/${vaultIdHex}/head`,
        "PUT",
        vaultIdHex,
        member.deviceId,
        dev,
        new TextEncoder().encode(JSON.stringify(head)),
        { "If-None-Match": "*" },
      ),
      env,
    );

    const blobId = "bb".repeat(16);
    const initResp = await worker.fetch(
      await buildSignedRequest(
        `https://sync.example.com/v1/vault/${vaultIdHex}/multipart/blobs/${blobId}`,
        "POST",
        vaultIdHex,
        member.deviceId,
        dev,
      ),
      env,
    );
    expect(initResp.status).toBe(200);
    const { uploadId } = (await initResp.json()) as { uploadId: string };

    const part1 = new TextEncoder().encode("0123456789ABCDEF");
    const part2 = new TextEncoder().encode("fedcba9876543210");

    const p1Resp = await worker.fetch(
      await buildSignedRequest(
        `https://sync.example.com/v1/vault/${vaultIdHex}/multipart/blobs/${blobId}/part/1?uploadId=${uploadId}`,
        "PUT",
        vaultIdHex,
        member.deviceId,
        dev,
        part1,
      ),
      env,
    );
    const p1Json = (await p1Resp.json()) as { partNumber: number; etag: string };

    const p2Resp = await worker.fetch(
      await buildSignedRequest(
        `https://sync.example.com/v1/vault/${vaultIdHex}/multipart/blobs/${blobId}/part/2?uploadId=${uploadId}`,
        "PUT",
        vaultIdHex,
        member.deviceId,
        dev,
        part2,
      ),
      env,
    );
    const p2Json = (await p2Resp.json()) as { partNumber: number; etag: string };

    const compBody = new TextEncoder().encode(
      JSON.stringify({ uploadId, parts: [p1Json, p2Json] }),
    );
    const compResp = await worker.fetch(
      await buildSignedRequest(
        `https://sync.example.com/v1/vault/${vaultIdHex}/multipart/blobs/${blobId}/complete`,
        "POST",
        vaultIdHex,
        member.deviceId,
        dev,
        compBody,
      ),
      env,
    );
    expect(compResp.status).toBe(200);

    // Android Range read (`bytes=10-21`) -> 206 Partial Content `"ABCDEFfedcba"`
    const rangeResp = await worker.fetch(
      await buildSignedRequest(
        `https://sync.example.com/v1/vault/${vaultIdHex}/obj/blobs/${blobId}`,
        "GET",
        vaultIdHex,
        member.deviceId,
        dev,
        new Uint8Array(0),
        { Range: "bytes=10-21" },
      ),
      env,
    );
    expect(rangeResp.status).toBe(206);
    expect(rangeResp.headers.get("Content-Range")).toBe("bytes 10-21/32");
    expect(new TextDecoder().decode(await rangeResp.arrayBuffer())).toBe("ABCDEFfedcba");
  });

  it("enforces BOOTSTRAP_TOKEN on Genesis, ALLOWED_VAULT_IDS allowlist, 1-RTT delta bundles, and zero-PSK pairing rendezvous", async () => {
    const protectedEnv: Env = {
      VAULT_BUCKET: new MockR2Bucket(),
      BOOTSTRAP_TOKEN: "super-secret-bootstrap-2026",
      ALLOWED_VAULT_IDS: vaultIdHex,
    };

    const pingResp = await worker.fetch(new Request("https://sync.example.com/v1/ping"), protectedEnv);
    expect(pingResp.status).toBe(200);
    const pingJson = (await pingResp.json()) as { ok: boolean; bootstrapProtected: boolean; vaultAllowlistActive: boolean };
    expect(pingJson.ok).toBe(true);
    expect(pingJson.bootstrapProtected).toBe(true);
    expect(pingJson.vaultAllowlistActive).toBe(true);

    const root = await generateTestP256Identity();
    const winDev = await generateTestP256Identity();
    const andDev = await generateTestP256Identity();

    const winMember: MemberPublicRecord = {
      deviceId: "dev_win_main",
      displayName: "Windows Studio",
      platform: "windows",
      writerOrd: 1,
      signPubkeyB64: winDev.publicKeyB64,
      adminPubkeyB64: winDev.publicKeyB64,
      kemPubkeyB64: "kem_win",
      status: "active",
      addedAtSeq: 1,
      revokedAtSeq: null,
    };

    // Unallowed vault ID is immediately rejected at edge
    const rogueVault = "ff".repeat(32);
    const rogueResp = await worker.fetch(
      await buildSignedRequest(
        `https://sync.example.com/v1/vault/${rogueVault}/head`,
        "GET",
        rogueVault,
        winMember.deviceId,
        winDev,
      ),
      protectedEnv,
    );
    expect(rogueResp.status).toBe(403);

    const c1Hash = "11".repeat(32);
    const c1Bytes = new TextEncoder().encode(
      JSON.stringify({
        seq: 1,
        prevCommitHashHex: "0".repeat(64),
        writerId: winMember.deviceId,
        commitKind: "genesis",
        members: [winMember],
        packs: [],
      }),
    );

    // Genesis commit WITHOUT bootstrap token is rejected (403 INVALID_BOOTSTRAP_TOKEN)
    const noBootResp = await worker.fetch(
      await buildSignedRequest(
        `https://sync.example.com/v1/vault/${vaultIdHex}/obj/commits/${c1Hash}`,
        "PUT",
        vaultIdHex,
        winMember.deviceId,
        winDev,
        c1Bytes,
      ),
      protectedEnv,
    );
    expect(noBootResp.status).toBe(403);

    // Genesis commit WITH valid bootstrap token succeeds
    const okBootCommit = await worker.fetch(
      await buildSignedRequest(
        `https://sync.example.com/v1/vault/${vaultIdHex}/obj/commits/${c1Hash}`,
        "PUT",
        vaultIdHex,
        winMember.deviceId,
        winDev,
        c1Bytes,
        { "X-Gap-Bootstrap-Token": "super-secret-bootstrap-2026" },
      ),
      protectedEnv,
    );
    expect(okBootCommit.status).toBe(201);

    const head1 = await signHead(
      {
        syncVaultIdHex: vaultIdHex,
        rootTrustPubkeyB64: root.publicKeyB64,
        headSeq: 1,
        headCommitHashHex: c1Hash,
        keyEpoch: 1,
        recoveryEpoch: 1,
        minCheckpointSeq: 1,
        activeMembers: [winMember],
        updatedAt: "2026-12-03T00:00:00Z",
        signerDeviceId: winMember.deviceId,
      },
      winDev,
    );
    const head1Bytes = new TextEncoder().encode(JSON.stringify(head1));
    const okBootHead = await worker.fetch(
      await buildSignedRequest(
        `https://sync.example.com/v1/vault/${vaultIdHex}/head`,
        "PUT",
        vaultIdHex,
        winMember.deviceId,
        winDev,
        head1Bytes,
        { "If-None-Match": "*", "X-Gap-Bootstrap-Token": "super-secret-bootstrap-2026" },
      ),
      protectedEnv,
    );
    expect(okBootHead.status).toBe(200);
    const head1Etag = okBootHead.headers.get("ETag")!;

    // Subsequent normal operations do NOT require X-Gap-Bootstrap-Token!
    const packId = "cc".repeat(16);
    const packCipher = new TextEncoder().encode("PADME_ENCRYPTED_PACK_PAYLOAD");
    const putPackResp = await worker.fetch(
      await buildSignedRequest(
        `https://sync.example.com/v1/vault/${vaultIdHex}/obj/packs/${packId}`,
        "PUT",
        vaultIdHex,
        winMember.deviceId,
        winDev,
        packCipher,
      ),
      protectedEnv,
    );
    expect(putPackResp.status).toBe(201);

    const c2Hash = "22".repeat(32);
    const c2Bytes = new TextEncoder().encode(
      JSON.stringify({
        seq: 2,
        prevCommitHashHex: c1Hash,
        writerId: winMember.deviceId,
        commitKind: "data",
        packs: [{ packId, byteLen: packCipher.length }],
      }),
    );
    await worker.fetch(
      await buildSignedRequest(
        `https://sync.example.com/v1/vault/${vaultIdHex}/obj/commits/${c2Hash}`,
        "PUT",
        vaultIdHex,
        winMember.deviceId,
        winDev,
        c2Bytes,
      ),
      protectedEnv,
    );

    const andMember: MemberPublicRecord = {
      deviceId: "dev_and_pixel",
      displayName: "Pixel 9",
      platform: "android",
      writerOrd: 2,
      signPubkeyB64: andDev.publicKeyB64,
      adminPubkeyB64: andDev.publicKeyB64,
      kemPubkeyB64: "kem_and",
      status: "active",
      addedAtSeq: 2,
      revokedAtSeq: null,
    };

    // Zero-PSK Pairing Rendezvous: Windows opens invite slot -> Android submits join request -> Windows polls it
    const inviteId = "dd".repeat(16);
    const slotBody = new TextEncoder().encode(
      JSON.stringify({ expiresAtEpoch: Math.floor(Date.now() / 1000) + 300 }),
    );
    const invSlotResp = await worker.fetch(
      await buildSignedRequest(
        `https://sync.example.com/v1/vault/${vaultIdHex}/pairing/invite/${inviteId}`,
        "PUT",
        vaultIdHex,
        winMember.deviceId,
        winDev,
        slotBody,
      ),
      protectedEnv,
    );
    expect(invSlotResp.status).toBe(201);

    const joinPayload = new TextEncoder().encode(
      JSON.stringify({
        syncVaultIdHex: vaultIdHex,
        deviceId: andMember.deviceId,
        displayName: andMember.displayName,
        platform: "android",
        signPubkeyB64: andDev.publicKeyB64,
        adminPubkeyB64: andDev.publicKeyB64,
        kemPubkeyB64: "kem_and",
        pskMacHex: "ee".repeat(32),
        signatureB64: "mock_sig",
      }),
    );
    const joinPutResp = await worker.fetch(
      await buildSignedRequest(
        `https://sync.example.com/v1/vault/${vaultIdHex}/pairing/join/${inviteId}`,
        "PUT",
        vaultIdHex,
        andMember.deviceId,
        andDev,
        joinPayload,
      ),
      protectedEnv,
    );
    expect(joinPutResp.status).toBe(201);

    const joinPollResp = await worker.fetch(
      await buildSignedRequest(
        `https://sync.example.com/v1/vault/${vaultIdHex}/pairing/join/${inviteId}`,
        "GET",
        vaultIdHex,
        winMember.deviceId,
        winDev,
      ),
      protectedEnv,
    );
    expect(joinPollResp.status).toBe(200);
    const polledJoin = (await joinPollResp.json()) as { deviceId: string };
    expect(polledJoin.deviceId).toBe(andMember.deviceId);

    // Windows publishes head2 including Android -> Android fetches 1-RTT delta bundle (`commits` + `packs` in 1 call!)
    const head2 = await signHead(
      {
        syncVaultIdHex: vaultIdHex,
        rootTrustPubkeyB64: root.publicKeyB64,
        headSeq: 2,
        headCommitHashHex: c2Hash,
        keyEpoch: 1,
        recoveryEpoch: 1,
        minCheckpointSeq: 1,
        activeMembers: [winMember, andMember],
        updatedAt: "2026-12-03T00:01:00Z",
        signerDeviceId: winMember.deviceId,
      },
      winDev,
    );
    await worker.fetch(
      await buildSignedRequest(
        `https://sync.example.com/v1/vault/${vaultIdHex}/head`,
        "PUT",
        vaultIdHex,
        winMember.deviceId,
        winDev,
        new TextEncoder().encode(JSON.stringify(head2)),
        { "If-Match": head1Etag },
      ),
      protectedEnv,
    );

    const bundleResp = await worker.fetch(
      await buildSignedRequest(
        `https://sync.example.com/v1/vault/${vaultIdHex}/bundle?sinceHash=${c1Hash}`,
        "GET",
        vaultIdHex,
        andMember.deviceId,
        andDev,
      ),
      protectedEnv,
    );
    expect(bundleResp.status).toBe(200);
    const bundle = (await bundleResp.json()) as {
      upToDate: boolean;
      truncated: boolean;
      commitsB64: string[];
      packsB64: Record<string, string>;
    };
    expect(bundle.upToDate).toBe(false);
    expect(bundle.truncated).toBe(false);
    expect(bundle.commitsB64).toHaveLength(1);
    expect(bundle.packsB64[packId]).toBe(bytesToBase64Url(packCipher));
  });

  it("accepts Cloudflare-weakened W/ ETag in If-Match while rejecting mismatched or wildcard ETags", async () => {
    expect(normalizeEtagForCompare('W/"abc123"')).toBe("abc123");
    expect(normalizeEtagForCompare('w/"abc123"')).toBe("abc123");
    expect(normalizeEtagForCompare('"abc123"')).toBe("abc123");
    expect(normalizeEtagForCompare("abc123")).toBe("abc123");
    expect(normalizeEtagForCompare('""')).toBeNull();
    expect(normalizeEtagForCompare(null)).toBeNull();

    const root = await generateTestP256Identity();
    const winDev = await generateTestP256Identity();
    const winMember: MemberPublicRecord = {
      deviceId: "dev_win_etag_01",
      displayName: "Windows ETag Test",
      platform: "windows",
      writerOrd: 1,
      signPubkeyB64: winDev.publicKeyB64,
      adminPubkeyB64: winDev.publicKeyB64,
      kemPubkeyB64: "kem_win",
      status: "active",
      addedAtSeq: 1,
      revokedAtSeq: null,
    };

    const head1 = await signHead(
      {
        syncVaultIdHex: vaultIdHex,
        rootTrustPubkeyB64: root.publicKeyB64,
        headSeq: 1,
        headCommitHashHex: "aa".repeat(32),
        keyEpoch: 1,
        recoveryEpoch: 1,
        minCheckpointSeq: 1,
        activeMembers: [winMember],
        updatedAt: "2026-12-04T00:00:00Z",
        signerDeviceId: winMember.deviceId,
      },
      winDev,
    );
    const put1 = await worker.fetch(
      await buildSignedRequest(
        `https://sync.example.com/v1/vault/${vaultIdHex}/head`,
        "PUT",
        vaultIdHex,
        winMember.deviceId,
        winDev,
        new TextEncoder().encode(JSON.stringify(head1)),
        { "If-None-Match": "*" },
      ),
      env,
    );
    expect(put1.status).toBe(200);
    const strongEtag1 = put1.headers.get("ETag")!;
    expect(put1.headers.get("X-Gap-Head-Etag")).toBe(strongEtag1);
    expect(put1.headers.get("Cache-Control")).toContain("no-transform");

    // GET /head also returns both ETag and X-Gap-Head-Etag plus Cache-Control: no-transform
    const getHead = await worker.fetch(
      await buildSignedRequest(
        `https://sync.example.com/v1/vault/${vaultIdHex}/head`,
        "GET",
        vaultIdHex,
        winMember.deviceId,
        winDev,
      ),
      env,
    );
    expect(getHead.status).toBe(200);
    expect(getHead.headers.get("ETag")).toBe(strongEtag1);
    expect(getHead.headers.get("X-Gap-Head-Etag")).toBe(strongEtag1);
    expect(getHead.headers.get("Cache-Control")).toContain("no-transform");

    const head2 = await signHead(
      {
        syncVaultIdHex: vaultIdHex,
        rootTrustPubkeyB64: root.publicKeyB64,
        headSeq: 2,
        headCommitHashHex: "bb".repeat(32),
        keyEpoch: 1,
        recoveryEpoch: 1,
        minCheckpointSeq: 1,
        activeMembers: [winMember],
        updatedAt: "2026-12-04T00:01:00Z",
        signerDeviceId: winMember.deviceId,
      },
      winDev,
    );
    const head2Bytes = new TextEncoder().encode(JSON.stringify(head2));

    // Mismatched weak ETag MUST still return 412 with X-Gap-Head-Etag
    const badWeak = await worker.fetch(
      await buildSignedRequest(
        `https://sync.example.com/v1/vault/${vaultIdHex}/head`,
        "PUT",
        vaultIdHex,
        winMember.deviceId,
        winDev,
        head2Bytes,
        { "If-Match": 'W/"wrong-etag"' },
      ),
      env,
    );
    expect(badWeak.status).toBe(412);
    expect(badWeak.headers.get("X-Gap-Head-Etag")).toBe(strongEtag1);

    // Wildcard If-Match MUST NOT bypass CAS
    const wildcard = await worker.fetch(
      await buildSignedRequest(
        `https://sync.example.com/v1/vault/${vaultIdHex}/head`,
        "PUT",
        vaultIdHex,
        winMember.deviceId,
        winDev,
        head2Bytes,
        { "If-Match": "*" },
      ),
      env,
    );
    expect(wildcard.status).toBe(412);

    // Weakened matching ETag (`W/"<etag>"`, matching Cloudflare compressed GET /head) SUCCEEDS!
    const weakMatch = await worker.fetch(
      await buildSignedRequest(
        `https://sync.example.com/v1/vault/${vaultIdHex}/head`,
        "PUT",
        vaultIdHex,
        winMember.deviceId,
        winDev,
        head2Bytes,
        { "If-Match": `W/${strongEtag1}` },
      ),
      env,
    );
    expect(weakMatch.status).toBe(200);
    expect(weakMatch.headers.get("X-Gap-Head-Etag")).toBe(weakMatch.headers.get("ETag"));
  });
});
