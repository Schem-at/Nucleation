import type { ChunkBlocksResponse } from "./types";

// NCS1 uses palette indices and contiguous runs in X, Z, Y order.
// All integers are little endian. Missing spans represent air.
export function decodeSection(
  data: ArrayBuffer, workspace: string, chunk: [number, number, number],
): ChunkBlocksResponse {
  const view = new DataView(data);
  if (view.byteLength < 16 || view.getUint32(0) !== 0x4e435331) throw new Error("Invalid terrain section");
  const revision = Number(view.getBigUint64(4, true));
  const size = view.getUint32(12, true);
  if (16 + size > data.byteLength || (data.byteLength - 16 - size) % 6) throw new Error("Truncated terrain section");
  const palette: [string, Record<string, string>][] =
    JSON.parse(new TextDecoder().decode(new Uint8Array(data, 16, size)));
  const blocks: ChunkBlocksResponse["blocks"] = [];
  const [cx, cy, cz] = chunk;
  let end = 0;
  for (let off = 16 + size; off < data.byteLength; off += 6) {
    const start = view.getUint16(off, true);
    const length = view.getUint16(off + 2, true);
    const entry = palette[view.getUint16(off + 4, true)];
    if (!entry || !length || start < end || start + length > 4096) throw new Error("Invalid terrain run");
    end = start + length;
    const [name, properties] = entry;
    for (let i = start; i < end; i++) {
      blocks.push({ x: cx * 16 + (i & 15), y: cy * 16 + (i >> 8), z: cz * 16 + ((i >> 4) & 15), name, properties });
    }
  }
  return { workspace, revision, chunk, count: blocks.length, blocks };
}
