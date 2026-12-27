/** Parts as one binary glTF file, in the quantized form the engine uses itself. */
export function toGlb(parts, images) {
  const json = {
    asset: { version: '2.0', generator: 'Nucleation Mesh Viewer' },
    extensionsUsed: ['KHR_mesh_quantization'], extensionsRequired: ['KHR_mesh_quantization'],
    scene: 0, scenes: [{ nodes: parts.map((_, i) => i) }], nodes: parts.map(({ label }) => ({ name: label || 'Build', children: [] })),
    meshes: [], materials: [], accessors: [], bufferViews: [], buffers: [],
  };
  const body = [], materials = new Map(), textures = new Map();
  let length = 0;
  const view = (array, extra) => {
    json.bufferViews.push({ buffer: 0, byteOffset: length, byteLength: array.byteLength, ...extra });
    body.push(array);
    length += array.byteLength;
    if (length % 4) { body.push(new Uint8Array(4 - length % 4)); length += 4 - length % 4; }
    return json.bufferViews.length - 1;
  };
  const COMPONENT = new Map([[Int8Array, 5120], [Uint8Array, 5121], [Int16Array, 5122], [Uint16Array, 5123], [Uint32Array, 5125], [Float32Array, 5126]]);
  const accessor = (array, type, step, normalized = false, extra = {}, target = 34962) => {
    json.accessors.push({
      bufferView: view(array, { target, ...(target === 34962 && { byteStride: step * array.BYTES_PER_ELEMENT }) }),
      componentType: COMPONENT.get(array.constructor), count: array.length / step, type, ...(normalized && { normalized }), ...extra,
    });
    return json.accessors.length - 1;
  };
  const range = (position) => {
    const min = [Infinity, Infinity, Infinity], max = [-Infinity, -Infinity, -Infinity];
    for (let i = 0; i < position.length; i += 4) for (let a = 0; a < 3; a++) { min[a] = Math.min(min[a], position[i + a]); max[a] = Math.max(max[a], position[i + a]); }
    return { min, max };
  };
  const texture = (image) => {
    if (!textures.has(image)) {
      json.samplers ??= [{ magFilter: 9728, minFilter: 9728 }];
      (json.images ??= []).push({ mimeType: images[image].type, bufferView: view(images[image].bytes) });
      (json.textures ??= []).push({ sampler: 0, source: textures.size });
      textures.set(image, textures.size);
    }
    return { index: textures.get(image) };
  };
  const material = ({ alphaMode, alphaCutoff, doubleSided, image }) => {
    const key = [alphaMode, alphaCutoff, doubleSided, image].join();
    if (!materials.has(key)) {
      materials.set(key, json.materials.length);
      json.materials.push({ alphaMode, ...(alphaMode === 'MASK' && { alphaCutoff }), doubleSided, pbrMetallicRoughness: { ...(image !== null && { baseColorTexture: texture(image) }), metallicFactor: 0, roughnessFactor: 1 } });
    }
    return materials.get(key);
  };
  parts.forEach(({ pieces }, part) => {
    for (const { position, normal, uv, color, index, scale, move, material: look } of pieces) {
      json.meshes.push({ primitives: [{
        attributes: {
          POSITION: accessor(position, 'VEC3', 4, false, range(position)), NORMAL: accessor(normal, 'VEC3', 4, true),
          TEXCOORD_0: accessor(uv, 'VEC2', 2), COLOR_0: accessor(color, 'VEC4', 4, !(color instanceof Float32Array)),
        },
        indices: accessor(index, 'SCALAR', 1, false, {}, 34963), material: material(look),
      }] });
      json.nodes[part].children.push(json.nodes.length);
      json.nodes.push({ mesh: json.meshes.length - 1, scale, translation: move });
    }
  });
  json.buffers.push({ byteLength: length });
  let text = new TextEncoder().encode(JSON.stringify(json));
  if (text.length % 4) { const padded = new Uint8Array(Math.ceil(text.length / 4) * 4).fill(32); padded.set(text); text = padded; }
  const MAGIC = 0x46546c67, JSON_CHUNK = 0x4e4f534a, BIN_CHUNK = 0x004e4942;
  return new Blob([new Uint32Array([MAGIC, 2, 28 + text.length + length, text.length, JSON_CHUNK]), text, new Uint32Array([length, BIN_CHUNK]), ...body], { type: 'model/gltf-binary' });
}
