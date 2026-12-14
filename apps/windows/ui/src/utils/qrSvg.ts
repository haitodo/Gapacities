/**
 * Pure local ISO/IEC 18004 QR Code SVG generator (Byte mode, ECC Level L, Versions 1..20).
 * Zero external dependencies and zero network calls — pairing keys never leave the local device!
 */

// Total data codewords & EC codewords per block structure for ECC Level L, Versions 1..20:
// [totalDataCodewords, ecCodewordsPerBlock, group1Blocks, group1DataPerBlock, group2Blocks, group2DataPerBlock]
const VERSION_L_SPECS: readonly [number, number, number, number, number, number][] = [
  [0, 0, 0, 0, 0, 0], // dummy v0
  [19, 7, 1, 19, 0, 0], // v1
  [34, 10, 1, 34, 0, 0], // v2
  [55, 15, 1, 55, 0, 0], // v3
  [80, 20, 1, 80, 0, 0], // v4
  [108, 26, 1, 108, 0, 0], // v5
  [136, 18, 2, 68, 0, 0], // v6
  [156, 20, 2, 78, 0, 0], // v7
  [194, 24, 2, 97, 0, 0], // v8
  [232, 30, 2, 116, 0, 0], // v9
  [274, 18, 2, 68, 2, 69], // v10
  [324, 20, 4, 81, 0, 0], // v11
  [370, 24, 2, 92, 2, 93], // v12
  [428, 26, 4, 107, 0, 0], // v13
  [461, 30, 3, 115, 1, 116], // v14
  [523, 22, 5, 87, 1, 88], // v15
  [589, 24, 5, 98, 1, 99], // v16
  [647, 28, 1, 107, 5, 108], // v17
  [721, 30, 5, 120, 1, 121], // v18
  [795, 28, 3, 113, 4, 114], // v19
  [861, 28, 3, 107, 5, 108], // v20
];

const ALIGNMENT_CENTERS: readonly (readonly number[])[] = [
  [],
  [],
  [6, 18],
  [6, 22],
  [6, 26],
  [6, 30],
  [6, 34],
  [6, 22, 38],
  [6, 24, 42],
  [6, 26, 46],
  [6, 28, 50],
  [6, 30, 54],
  [6, 32, 58],
  [6, 34, 62],
  [6, 26, 46, 66],
  [6, 26, 48, 70],
  [6, 26, 50, 74],
  [6, 30, 54, 78],
  [6, 30, 56, 82],
  [6, 30, 58, 86],
  [6, 34, 62, 90],
];

// GF(256) log/exp tables with primitive polynomial 0x11D
const GF_EXP = new Uint8Array(512);
const GF_LOG = new Uint8Array(256);
(() => {
  let x = 1;
  for (let i = 0; i < 255; i++) {
    GF_EXP[i] = x;
    GF_LOG[x] = i;
    x <<= 1;
    if (x & 0x100) x ^= 0x11d;
  }
  for (let i = 255; i < 512; i++) {
    GF_EXP[i] = GF_EXP[i - 255];
  }
})();

function gfMul(a: number, b: number): number {
  if (a === 0 || b === 0) return 0;
  return GF_EXP[GF_LOG[a] + GF_LOG[b]];
}

function buildRsGeneratorPoly(degree: number): Uint8Array {
  let poly = new Uint8Array([1]);
  for (let i = 0; i < degree; i++) {
    const next = new Uint8Array(poly.length + 1);
    const root = GF_EXP[i];
    for (let j = 0; j < poly.length; j++) {
      next[j] ^= poly[j];
      next[j + 1] ^= gfMul(poly[j], root);
    }
    poly = next;
  }
  return poly;
}

function computeRsRemainder(data: Uint8Array, ecLen: number): Uint8Array {
  const gen = buildRsGeneratorPoly(ecLen);
  const rem = new Uint8Array(ecLen);
  for (let i = 0; i < data.length; i++) {
    const factor = data[i] ^ rem[0];
    rem.copyWithin(0, 1);
    rem[ecLen - 1] = 0;
    if (factor !== 0) {
      for (let j = 0; j < ecLen; j++) {
        rem[j] ^= gfMul(gen[j + 1], factor);
      }
    }
  }
  return rem;
}

function chooseVersion(byteLen: number): number {
  for (let v = 1; v <= 20; v++) {
    const countBits = v <= 9 ? 8 : 16;
    const overheadBytes = Math.ceil((4 + countBits) / 8);
    if (byteLen + overheadBytes <= VERSION_L_SPECS[v][0]) {
      return v;
    }
  }
  throw new Error("QR payload exceeds Version 20 capacity");
}

function encodeDataCodewords(payload: Uint8Array, version: number): Uint8Array {
  const totalData = VERSION_L_SPECS[version][0];
  const bits: number[] = [];
  const pushBits = (val: number, len: number) => {
    for (let i = len - 1; i >= 0; i--) {
      bits.push((val >>> i) & 1);
    }
  };

  // Byte mode indicator = 0100
  pushBits(0b0100, 4);
  pushBits(payload.length, version <= 9 ? 8 : 16);
  for (let i = 0; i < payload.length; i++) {
    pushBits(payload[i], 8);
  }

  const maxBits = totalData * 8;
  const term = Math.min(4, maxBits - bits.length);
  for (let i = 0; i < term; i++) bits.push(0);
  while (bits.length % 8 !== 0) bits.push(0);

  const out = new Uint8Array(totalData);
  let byteIdx = 0;
  for (let i = 0; i < bits.length; i += 8) {
    let b = 0;
    for (let j = 0; j < 8; j++) b = (b << 1) | bits[i + j];
    out[byteIdx++] = b;
  }
  const pads = [0xec, 0x11];
  let padIdx = 0;
  while (byteIdx < totalData) {
    out[byteIdx++] = pads[padIdx & 1];
    padIdx++;
  }
  return out;
}

function interleaveCodewords(data: Uint8Array, version: number): Uint8Array {
  const [, ecLen, g1Blocks, g1Len, g2Blocks, g2Len] = VERSION_L_SPECS[version];
  const dataBlocks: Uint8Array[] = [];
  const ecBlocks: Uint8Array[] = [];
  let offset = 0;
  for (let i = 0; i < g1Blocks; i++) {
    const blk = data.subarray(offset, offset + g1Len);
    offset += g1Len;
    dataBlocks.push(blk);
    ecBlocks.push(computeRsRemainder(blk, ecLen));
  }
  for (let i = 0; i < g2Blocks; i++) {
    const blk = data.subarray(offset, offset + g2Len);
    offset += g2Len;
    dataBlocks.push(blk);
    ecBlocks.push(computeRsRemainder(blk, ecLen));
  }

  const maxDataLen = Math.max(g1Len, g2Len);
  const out: number[] = [];
  for (let col = 0; col < maxDataLen; col++) {
    for (const blk of dataBlocks) {
      if (col < blk.length) out.push(blk[col]);
    }
  }
  for (let col = 0; col < ecLen; col++) {
    for (const eblk of ecBlocks) {
      out.push(eblk[col]);
    }
  }
  return new Uint8Array(out);
}

function bchFormatBits(eclBits: number, mask: number): number {
  const data = (eclBits << 3) | mask;
  let rem = data << 10;
  for (let i = 14; i >= 10; i--) {
    if ((rem >>> i) & 1) rem ^= 0x537 << (i - 10);
  }
  return ((data << 10) | rem) ^ 0x5412;
}

function bchVersionBits(version: number): number {
  let rem = version << 12;
  for (let i = 17; i >= 12; i--) {
    if ((rem >>> i) & 1) rem ^= 0x1f25 << (i - 12);
  }
  return (version << 12) | rem;
}

function applyMaskBit(mask: number, r: number, c: number): boolean {
  switch (mask) {
    case 0:
      return (r + c) % 2 === 0;
    case 1:
      return r % 2 === 0;
    case 2:
      return c % 3 === 0;
    case 3:
      return (r + c) % 3 === 0;
    case 4:
      return (Math.floor(r / 2) + Math.floor(c / 3)) % 2 === 0;
    case 5:
      return ((r * c) % 2) + ((r * c) % 3) === 0;
    case 6:
      return (((r * c) % 2) + ((r * c) % 3)) % 2 === 0;
    default:
      return (((r + c) % 2) + ((r * c) % 3)) % 2 === 0;
  }
}

function computePenalty(modules: Uint8Array, size: number): number {
  let score = 0;
  // Rule 1: runs of >= 5 identical modules in rows & cols
  for (let r = 0; r < size; r++) {
    let runLen = 1;
    for (let c = 1; c < size; c++) {
      if (modules[r * size + c] === modules[r * size + c - 1]) {
        runLen++;
      } else {
        if (runLen >= 5) score += 3 + (runLen - 5);
        runLen = 1;
      }
    }
    if (runLen >= 5) score += 3 + (runLen - 5);
  }
  for (let c = 0; c < size; c++) {
    let runLen = 1;
    for (let r = 1; r < size; r++) {
      if (modules[r * size + c] === modules[(r - 1) * size + c]) {
        runLen++;
      } else {
        if (runLen >= 5) score += 3 + (runLen - 5);
        runLen = 1;
      }
    }
    if (runLen >= 5) score += 3 + (runLen - 5);
  }
  // Rule 2: 2x2 blocks
  for (let r = 0; r < size - 1; r++) {
    for (let c = 0; c < size - 1; c++) {
      const v = modules[r * size + c];
      if (
        v === modules[r * size + c + 1] &&
        v === modules[(r + 1) * size + c] &&
        v === modules[(r + 1) * size + c + 1]
      ) {
        score += 3;
      }
    }
  }
  return score;
}

export function generateQrMatrix(text: string): { size: number; modules: Uint8Array } {
  const payload = new TextEncoder().encode(text);
  const version = chooseVersion(payload.length);
  const size = version * 4 + 17;
  const base = new Uint8Array(size * size);
  const isFunc = new Uint8Array(size * size);

  const setFunc = (r: number, c: number, dark: boolean) => {
    if (r < 0 || r >= size || c < 0 || c >= size) return;
    isFunc[r * size + c] = 1;
    base[r * size + c] = dark ? 1 : 0;
  };

  const drawFinder = (top: number, left: number) => {
    for (let dr = -1; dr <= 7; dr++) {
      for (let dc = -1; dc <= 7; dc++) {
        const dark =
          dr >= 0 &&
          dr <= 6 &&
          dc >= 0 &&
          dc <= 6 &&
          (dr === 0 || dr === 6 || dc === 0 || dc === 6 || (dr >= 2 && dr <= 4 && dc >= 2 && dc <= 4));
        setFunc(top + dr, left + dc, dark);
      }
    }
  };

  drawFinder(0, 0);
  drawFinder(0, size - 7);
  drawFinder(size - 7, 0);

  // Timing patterns
  for (let i = 8; i < size - 8; i++) {
    setFunc(6, i, i % 2 === 0);
    setFunc(i, 6, i % 2 === 0);
  }

  // Alignment patterns
  const centers = ALIGNMENT_CENTERS[version];
  for (let i = 0; i < centers.length; i++) {
    for (let j = 0; j < centers.length; j++) {
      if (
        (i === 0 && j === 0) ||
        (i === 0 && j === centers.length - 1) ||
        (i === centers.length - 1 && j === 0)
      ) {
        continue;
      }
      const cr = centers[i];
      const cc = centers[j];
      for (let dr = -2; dr <= 2; dr++) {
        for (let dc = -2; dc <= 2; dc++) {
          const dark = Math.max(Math.abs(dr), Math.abs(dc)) !== 1;
          setFunc(cr + dr, cc + dc, dark);
        }
      }
    }
  }

  // Reserve format info & dark module
  for (let i = 0; i <= 8; i++) {
    if (i !== 6) {
      setFunc(8, i, false);
      setFunc(i, 8, false);
    }
  }
  for (let i = 0; i < 8; i++) {
    setFunc(8, size - 1 - i, false);
    setFunc(size - 1 - i, 8, false);
  }
  setFunc(size - 8, 8, true);

  // Version info (v >= 7)
  if (version >= 7) {
    const vbits = bchVersionBits(version);
    for (let i = 0; i < 18; i++) {
      const bit = ((vbits >>> i) & 1) === 1;
      const a = size - 11 + (i % 3);
      const b = Math.floor(i / 3);
      setFunc(b, a, bit);
      setFunc(a, b, bit);
    }
  }

  // Place interleaved codewords in upward/downward 2-column zig-zag
  const codewords = interleaveCodewords(encodeDataCodewords(payload, version), version);
  let bitIdx = 0;
  const totalBits = codewords.length * 8;
  let upward = true;
  for (let right = size - 1; right >= 1; right -= 2) {
    if (right === 6) right = 5;
    for (let vert = 0; vert < size; vert++) {
      const r = upward ? size - 1 - vert : vert;
      for (let j = 0; j < 2; j++) {
        const c = right - j;
        if (!isFunc[r * size + c]) {
          let dark = false;
          if (bitIdx < totalBits) {
            dark = ((codewords[bitIdx >>> 3] >>> (7 - (bitIdx & 7))) & 1) === 1;
            bitIdx++;
          }
          base[r * size + c] = dark ? 1 : 0;
        }
      }
    }
    upward = !upward;
  }

  const writeFormatInfo = (grid: Uint8Array, mask: number) => {
    // ECC Level L = 0b01; bit 0 = LSB, bit 14 = MSB (ISO/IEC 18004 §7.9)
    const fbits = bchFormatBits(0b01, mask);
    for (let i = 0; i <= 5; i++) grid[i * size + 8] = (fbits >>> i) & 1;
    grid[7 * size + 8] = (fbits >>> 6) & 1;
    grid[8 * size + 8] = (fbits >>> 7) & 1;
    grid[8 * size + 7] = (fbits >>> 8) & 1;
    for (let i = 9; i < 15; i++) grid[8 * size + (14 - i)] = (fbits >>> i) & 1;

    for (let i = 0; i < 8; i++) grid[8 * size + (size - 1 - i)] = (fbits >>> i) & 1;
    for (let i = 8; i < 15; i++) grid[(size - 15 + i) * size + 8] = (fbits >>> i) & 1;
  };

  let bestMask = 0;
  let bestScore = Number.POSITIVE_INFINITY;
  let bestGrid = base;

  for (let mask = 0; mask < 8; mask++) {
    const cand = new Uint8Array(base);
    for (let r = 0; r < size; r++) {
      for (let c = 0; c < size; c++) {
        if (!isFunc[r * size + c] && applyMaskBit(mask, r, c)) {
          cand[r * size + c] ^= 1;
        }
      }
    }
    writeFormatInfo(cand, mask);
    const pen = computePenalty(cand, size);
    if (pen < bestScore) {
      bestScore = pen;
      bestMask = mask;
      bestGrid = cand;
    }
  }
  void bestMask;
  return { size, modules: bestGrid };
}

export function generateQrSvgPath(text: string, margin = 4): { viewBoxSize: number; pathD: string } {
  const { size, modules } = generateQrMatrix(text);
  const viewBoxSize = size + margin * 2;
  let d = "";
  for (let r = 0; r < size; r++) {
    let c = 0;
    while (c < size) {
      if (modules[r * size + c] === 1) {
        let run = 1;
        while (c + run < size && modules[r * size + c + run] === 1) run++;
        const x = c + margin;
        const y = r + margin;
        d += `M${x} ${y}h${run}v1h-${run}z`;
        c += run;
      } else {
        c++;
      }
    }
  }
  return { viewBoxSize, pathD: d };
}
