//! Compose the native mesher's single-buffer GLBs without decoding vertices,
//! atlas pixels, or KHR_mesh_quantization transforms.
use super::scene::{Camera, Scene};
use nucleation::{
    meshing::{MeshConfig, MeshOutput, ResourcePackSource},
    UniversalSchematic,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub fn config(a: &Value) -> Result<MeshConfig, String> {
    let mut c = MeshConfig::default();
    let flag = |k: &str, default| a[k].as_bool().unwrap_or(default);
    c.greedy_meshing = flag("greedy", flag("greedy_meshing", c.greedy_meshing));
    c.ambient_occlusion = flag("ao", flag("ambient_occlusion", c.ambient_occlusion));
    c.cull_occluded_blocks = flag("cull_occluded_blocks", c.cull_occluded_blocks);
    c.cull_hidden_faces = flag("cull_hidden_faces", c.cull_hidden_faces);
    if flag("full_geometry", false) {
        c.cull_occluded_blocks = false;
        c.cull_hidden_faces = false;
        c.greedy_meshing = false;
    }
    c.biome = a["biome"].as_str().map(String::from);
    if let Some(n) = a["ao_intensity"].as_f64() {
        if !(0.0..=1.).contains(&n) {
            return Err("ao_intensity must be 0..1".into());
        }
        c.ao_intensity = n as f32;
    }
    if let Some(n) = a["atlas_max_size"].as_u64() {
        if !n.is_power_of_two() || !(64..=16384).contains(&n) {
            return Err("atlas_max_size must be a power of two in 64..16384".into());
        }
        c.atlas_max_size = n as u32
    }
    Ok(c)
}
type V = [f64; 3];
fn sub(a: V, b: V) -> V {
    [0, 1, 2].map(|i| a[i] - b[i])
}
fn cross(a: V, b: V) -> V {
    [0, 1, 2].map(|i| a[(i + 1) % 3] * b[(i + 2) % 3] - a[(i + 2) % 3] * b[(i + 1) % 3])
}
fn unit(a: V) -> V {
    let n = a.iter().map(|x| x * x).sum::<f64>().sqrt();
    a.map(|x| x / n)
}
struct Document {
    root: Value,
    bin: Vec<u8>,
    emission: f64,
}
fn shift(index: &mut Value, offset: usize) {
    if let Some(i) = index.as_u64() {
        *index = json!(i + offset as u64)
    }
}
impl Document {
    fn new(emission: f64) -> Self {
        Self {
            root: json!({"asset":{"version":"2.0","generator":"Nucleation Studio"},"scene":0,"scenes":[{"nodes":[]}],"nodes":[],"buffers":[{}],"bufferViews":[],"accessors":[],"meshes":[],"textures":[],"images":[],"materials":[],"samplers":[],"cameras":[]}),
            bin: vec![],
            emission,
        }
    }
    fn push(&mut self, key: &str, v: Value) -> usize {
        let array = self.root[key].as_array_mut().unwrap();
        array.push(v);
        array.len() - 1
    }
    fn attach(&mut self, child: usize, parent: Option<usize>) {
        let ids = if let Some(i) = parent {
            &mut self.root["nodes"][i]["children"]
        } else {
            &mut self.root["scenes"][0]["nodes"]
        };
        if ids.is_null() {
            *ids = json!([])
        }
        ids.as_array_mut().unwrap().push(json!(child));
    }
    fn camera(&mut self, name: &str, c: &Camera) {
        // glTF cameras look along local -Z. Use a stable secondary up axis for overhead views.
        let z = unit(sub(c.position, c.target));
        let x = unit(cross(
            if z[1].abs() > 0.999 {
                [0., 0., -1.]
            } else {
                [0., 1., 0.]
            },
            z,
        ));
        let y = cross(z, x);
        let [a, b, d] = c.position;
        let i=self.push("cameras",json!({"name":name,"type":"perspective","perspective":{"yfov":c.fov.to_radians(),"znear":0.05}}));
        let n=self.push("nodes",json!({"name":name,"camera":i,"matrix":[x[0],x[1],x[2],0,y[0],y[1],y[2],0,z[0],z[1],z[2],0,a,b,d,1]}));
        self.attach(n, None)
    }
    fn append(
        &mut self,
        m: MeshOutput,
        name: &str,
        parent: Option<usize>,
        pivot: V,
    ) -> Result<(), String> {
        let bytes = m.to_glb().map_err(|e| format!("native glb: {e:?}"))?;
        let end = 20 + u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
        let mut glb: Value = serde_json::from_slice(&bytes[20..end]).map_err(|e| e.to_string())?;
        let len = |k: &str| self.root[k].as_array().unwrap().len();
        let (view, accessor, mesh, texture, image, material, sampler) = (
            len("bufferViews"),
            len("accessors"),
            len("meshes"),
            len("textures"),
            len("images"),
            len("materials"),
            len("samplers"),
        );
        for k in ["extensionsRequired", "extensionsUsed"] {
            if let Some(ext) = glb.get(k) {
                self.root[k] = ext.clone()
            }
        }
        for k in [
            "bufferViews",
            "accessors",
            "images",
            "samplers",
            "textures",
            "materials",
            "meshes",
            "nodes",
        ] {
            for mut v in glb[k]
                .take()
                .as_array_mut()
                .into_iter()
                .flatten()
                .map(Value::take)
            {
                match k {
                    "bufferViews" => {
                        v["byteOffset"] =
                            json!(v["byteOffset"].as_u64().unwrap_or(0) + self.bin.len() as u64);
                    }
                    "accessors" | "images" => shift(&mut v["bufferView"], view),
                    "textures" => {
                        shift(&mut v["sampler"], sampler);
                        shift(&mut v["source"], image)
                    }
                    "materials" => {
                        for path in [
                            "/pbrMetallicRoughness/baseColorTexture/index",
                            "/emissiveTexture/index",
                            "/normalTexture/index",
                            "/occlusionTexture/index",
                            "/pbrMetallicRoughness/metallicRoughnessTexture/index",
                        ] {
                            if let Some(n) = v.pointer_mut(path) {
                                shift(n, texture)
                            }
                        }
                        if let Some(f) = v.get_mut("emissiveFactor").and_then(Value::as_array_mut) {
                            for val in f {
                                *val = json!(val.as_f64().unwrap_or_default() * self.emission)
                            }
                        }
                    }
                    "meshes" => {
                        for p in v["primitives"].as_array_mut().unwrap() {
                            shift(&mut p["indices"], accessor);
                            shift(&mut p["material"], material);
                            for n in p["attributes"].as_object_mut().unwrap().values_mut() {
                                shift(n, accessor)
                            }
                        }
                    }
                    "nodes" => {
                        shift(&mut v["mesh"], mesh);
                        v["name"] = json!(name);
                        let t: V =
                            serde_json::from_value(v["translation"].take()).unwrap_or_default();
                        v["translation"] = json!(sub(t, pivot));
                        self.attach(self.root["nodes"].as_array().unwrap().len(), parent);
                    }
                    _ => {}
                }
                self.push(k, v);
            }
        }
        self.bin.extend_from_slice(&bytes[end + 8..]);
        while !self.bin.len().is_multiple_of(4) {
            self.bin.push(0)
        }
        Ok(())
    }
    fn finish(mut self) -> Result<Vec<u8>, String> {
        if self.bin.is_empty() {
            return Err("no visible mesh geometry".into());
        }
        self.root["buffers"][0]["byteLength"] = json!(self.bin.len());
        self.root
            .as_object_mut()
            .unwrap()
            .retain(|_, v| !v.as_array().is_some_and(Vec::is_empty));
        let mut data = serde_json::to_vec(&self.root).map_err(|e| e.to_string())?;
        while data.len() % 4 != 0 {
            data.push(b' ')
        }
        let size = u32::try_from(28 + data.len() + self.bin.len()).map_err(|_| "GLB too large")?;
        let mut bytes = Vec::with_capacity(size as usize);
        bytes.extend_from_slice(b"glTF");
        bytes.extend(2u32.to_le_bytes());
        bytes.extend(size.to_le_bytes());
        bytes.extend((data.len() as u32).to_le_bytes());
        bytes.extend(b"JSON");
        bytes.append(&mut data);
        bytes.extend((self.bin.len() as u32).to_le_bytes());
        bytes.extend(b"BIN\0");
        bytes.append(&mut self.bin);
        Ok(bytes)
    }
}
pub fn compose(
    mut schem: UniversalSchematic,
    scene: &Scene,
    pack: &ResourcePackSource,
    c: &MeshConfig,
    a: &Value,
) -> Result<Vec<u8>, String> {
    let emission = a["emission"].as_f64().unwrap_or(1.);
    if !(0.0..=1.).contains(&emission) {
        return Err("emission multiplier must be 0..1".into());
    }
    let mut doc = Document::new(emission);
    let err = |e| format!("meshing: {e:?}");
    match a["split_by"].as_str().unwrap_or("none") {
        "object" => {
            for &([x, y, z], ref b) in scene.underlay.iter() {
                schem
                    .set_block_from_string(x, y, z, b)
                    .map_err(|e| e.to_string())?;
            }
            if schem
                .iter_blocks()
                .any(|(_, b)| b.name.as_str() != "minecraft:air")
            {
                doc.append(schem.to_mesh(pack, c).map_err(err)?, "Base", None, [0.; 3])?
            }
            let hierarchy = a["preserve_hierarchy"] != false;
            let mut nodes = BTreeMap::new();
            for n in &scene.nodes {
                let (world, on) = scene.world(n)?;
                if !on {
                    continue;
                }
                let parent = if hierarchy {
                    n.parent.as_deref().map(|p| scene.node(p)).transpose()?
                } else {
                    None
                };
                let t = sub(
                    if hierarchy { n.offset } else { world }.map(f64::from),
                    parent.map_or([0.; 3], |p| p.pivot),
                );
                let translation = [0, 1, 2].map(|i| t[i] + n.pivot[i]);
                let idx=doc.push("nodes",json!({"name":n.name,"translation":translation,"extras":{"pivot":n.pivot,"offset":n.offset}}));
                nodes.insert(n.name.clone(), idx);
            }
            for n in &scene.nodes {
                let Some(&idx) = nodes.get(&n.name) else {
                    continue;
                };
                doc.attach(
                    idx,
                    n.parent
                        .as_ref()
                        .and_then(|p| nodes.get(p))
                        .copied()
                        .filter(|_| hierarchy),
                );
                if n.group {
                    continue;
                }
                let mut obj = UniversalSchematic::new(n.name.clone());
                for &([x, y, z], ref b) in n.cells.iter() {
                    obj.set_block_from_string(x, y, z, b)
                        .map_err(|e| e.to_string())?;
                }
                doc.append(
                    obj.to_mesh(pack, c).map_err(err)?,
                    &format!("{} geometry", n.name),
                    Some(idx),
                    n.pivot,
                )?;
            }
        }
        "region" => {
            let regions: BTreeMap<_, _> = schem
                .mesh_by_region(pack, c)
                .map_err(err)?
                .into_iter()
                .collect();
            for (name, m) in regions {
                doc.append(m, &name, None, [0.; 3])?
            }
        }
        "chunk" => {
            let size = a["chunk_size"].as_i64().unwrap_or(16);
            if !(1..=512).contains(&size) {
                return Err("chunk_size must be 1..512".into());
            }
            for m in schem.mesh_chunks(pack, c, size as i32) {
                let m = m.map_err(err)?;
                let (x, y, z) = m.chunk_coord.unwrap_or_default();
                doc.append(m, &format!("Chunk {x} {y} {z}"), None, [0.; 3])?
            }
        }
        "none" => doc.append(schem.to_mesh(pack, c).map_err(err)?, "World", None, [0.; 3])?,
        _ => return Err("split_by must be object, region, chunk or none".into()),
    }
    for (name, camera) in &scene.cameras {
        doc.camera(name, camera)
    }
    doc.finish()
}
