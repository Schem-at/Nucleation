//! JNI entrypoints for `io.schemat.nucleation.tick.NativeTickBridge`.
//!
//! Hot per-tick transfers use a single zero-copy `DirectByteBuffer` call
//! (`nativeStepIntoBuffer`) to eliminate per-tick JNI array/String allocations.

pub mod core_jni;
pub mod engine;
pub mod evolve_jni;
pub mod fuzz;
pub mod heatmap;
pub mod history;

use engine::{ContainerSnapshot, FabricRegionEngine, RegionSnapshot, ScheduledTickSnapshot};
use jni::objects::{JByteBuffer, JClass, JDoubleArray, JIntArray, JLongArray, JObjectArray, JString};
use jni::sys::{jboolean, jdouble, jfloat, jint, jlong, JNI_FALSE, JNI_TRUE};
use jni::JNIEnv;
use mc_tick::inventory::ItemStack;
use mc_tick::Pos;
use std::any::Any;
use std::panic::{catch_unwind, AssertUnwindSafe};

pub(crate) fn throw_runtime(env: &mut JNIEnv<'_>, msg: &str) {
    let _ = env.throw_new("java/lang/RuntimeException", msg);
}

/// Run a JNI entrypoint body, turning a Rust panic into a Java `RuntimeException`.
///
/// Unwinding out of an `extern "system"` function aborts the process, so without
/// this one panicking region would take the whole Minecraft server down. Java
/// callers already pause the region on a `RuntimeException`.
pub(crate) fn catch_panic<'local, R: Default>(
    env: &mut JNIEnv<'local>,
    body: impl FnOnce(&mut JNIEnv<'local>) -> R,
) -> R {
    match catch_unwind(AssertUnwindSafe(|| body(env))) {
        Ok(value) => value,
        Err(payload) => {
            let msg = format!("native panic: {}", panic_message(payload.as_ref()));
            throw_runtime(env, &msg);
            R::default()
        }
    }
}

/// The text of a caught panic payload.
pub fn panic_message(payload: &(dyn Any + Send)) -> &str {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("unknown cause")
}

fn read_string_array(env: &mut JNIEnv<'_>, arr: &JObjectArray<'_>) -> Result<Vec<String>, String> {
    let len = env
        .get_array_length(arr)
        .map_err(|e| format!("get_array_length: {e}"))?;
    let mut out = Vec::with_capacity(len as usize);
    for i in 0..len {
        let obj = env
            .get_object_array_element(arr, i)
            .map_err(|e| format!("get_object_array_element({i}): {e}"))?;
        let jstr = JString::from(obj);
        let rust_str: String = env
            .get_string(&jstr)
            .map_err(|e| format!("get_string({i}): {e}"))?
            .into();
        out.push(rust_str);
    }
    Ok(out)
}

fn read_int_array(env: &JNIEnv<'_>, arr: &JIntArray<'_>) -> Result<Vec<i32>, String> {
    let len = env
        .get_array_length(arr)
        .map_err(|e| format!("get_array_length: {e}"))?;
    let mut buf = vec![0i32; len as usize];
    if len > 0 {
        env.get_int_array_region(arr, 0, &mut buf)
            .map_err(|e| format!("get_int_array_region: {e}"))?;
    }
    Ok(buf)
}

/// Create a new `FabricRegionEngine` from packed arrays.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeCreate<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    origin_size_dv: JIntArray<'local>,
    palette: JObjectArray<'local>,
    blocks: JIntArray<'local>,
    block_entities: JIntArray<'local>,
    comparators: JIntArray<'local>,
    container_headers: JIntArray<'local>,
    container_names: JObjectArray<'local>,
    container_slots: JIntArray<'local>,
    item_names: JObjectArray<'local>,
    pending_ticks: JIntArray<'local>,
) -> jlong {
    catch_panic(&mut env, |env| {
        let res: Result<FabricRegionEngine, String> = (|| {
            let meta = read_int_array(env, &origin_size_dv)?;
            if meta.len() < 7 {
                return Err("originSizeDv requires 7 ints".into());
            }
            let origin = Pos::new(meta[0], meta[1], meta[2]);
            let size = (meta[3], meta[4], meta[5]);
            let data_version = meta[6];

            let pal = read_string_array(env, &palette)?;
            let raw_blocks = read_int_array(env, &blocks)?;
            let mut parsed_blocks = Vec::with_capacity(raw_blocks.len() / 4);
            for c in raw_blocks.as_chunks::<4>().0 {
                parsed_blocks.push((Pos::new(c[0], c[1], c[2]), c[3] as usize));
            }

            let raw_bes = read_int_array(env, &block_entities)?;
            let mut parsed_bes = Vec::with_capacity(raw_bes.len() / 3);
            for c in raw_bes.as_chunks::<3>().0 {
                parsed_bes.push(Pos::new(c[0], c[1], c[2]));
            }

            let raw_comps = read_int_array(env, &comparators)?;
            let mut parsed_comps = Vec::with_capacity(raw_comps.len() / 4);
            for c in raw_comps.as_chunks::<4>().0 {
                parsed_comps.push((Pos::new(c[0], c[1], c[2]), c[3].clamp(0, 15) as u8));
            }

            let c_headers = read_int_array(env, &container_headers)?;
            let c_names = read_string_array(env, &container_names)?;
            let c_slots = read_int_array(env, &container_slots)?;
            let i_names = read_string_array(env, &item_names)?;

            let mut containers = Vec::with_capacity(c_headers.len() / 6);
            let mut slot_cursor = 0usize;
            for h in c_headers.as_chunks::<6>().0 {
                let pos = Pos::new(h[0], h[1], h[2]);
                let block_name = c_names
                    .get(h[3] as usize)
                    .cloned()
                    .ok_or_else(|| format!("invalid container name index {}", h[3]))?;
                let blocked_slots = h[4] as u16;
                let stack_count = h[5].max(0) as usize;
                if stack_count > (c_slots.len() - slot_cursor) / 3 {
                    return Err("container_slots truncated".into());
                }
                let mut stacks = Vec::with_capacity(stack_count);
                for _ in 0..stack_count {
                    let slot = c_slots[slot_cursor] as u8;
                    let count = c_slots[slot_cursor + 1] as u8;
                    let raw_item = i_names
                        .get(c_slots[slot_cursor + 2] as usize)
                        .ok_or_else(|| "invalid item name index".to_string())?;
                    let (item_id, contents) = engine::decode_item_spec(raw_item);
                    slot_cursor += 3;
                    stacks.push(ItemStack {
                        slot,
                        id: item_id,
                        count,
                        contents,
                    });
                }
                containers.push(ContainerSnapshot {
                    pos,
                    block_name,
                    stacks,
                    blocked_slots,
                });
            }

            let raw_ticks = read_int_array(env, &pending_ticks)?;
            let mut parsed_ticks = Vec::with_capacity(raw_ticks.len() / 5);
            for c in raw_ticks.as_chunks::<5>().0 {
                parsed_ticks.push(ScheduledTickSnapshot {
                    pos: Pos::new(c[0], c[1], c[2]),
                    delay: c[3].max(1) as u64,
                    priority: c[4],
                });
            }

            FabricRegionEngine::from_snapshot(RegionSnapshot {
                origin,
                size,
                data_version,
                palette: pal,
                blocks: parsed_blocks,
                block_entities: parsed_bes,
                comparator_outputs: parsed_comps,
                containers,
                pending_ticks: parsed_ticks,
                entities: Vec::new(),
            })
        })();

        match res {
            Ok(engine) => Box::into_raw(Box::new(engine)) as jlong,
            Err(msg) => {
                throw_runtime(env, &msg);
                0
            }
        }
    })
}

/// Create a lossless `FabricRegionEngine` directly from a Vanilla Structure `.snbt` string,
/// preserving its original `DataVersion`, `NaN` minecart velocities, `EggLayTime`,
/// `creaking_hearts`, and world-hash block-entity ticker order.
/// Returns `long[5]`: `[handle, sizeX, sizeY, sizeZ, dataVersion]`.
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeCreateFromSnbt<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    snbt: JString<'local>,
    ox: jint,
    oy: jint,
    oz: jint,
) -> JLongArray<'local> {
    catch_panic(&mut env, |env| {
        let snbt_str: String = match env.get_string(&snbt) {
            Ok(s) => s.into(),
            Err(e) => {
                throw_runtime(env, &format!("get_string(snbt): {e}"));
                return JLongArray::default();
            }
        };
        match FabricRegionEngine::from_snbt(&snbt_str, Pos::new(ox, oy, oz)) {
            Ok((engine, dv)) => {
                let (sx, sy, sz) = engine.size();
                let handle = Box::into_raw(Box::new(engine)) as jlong;
                let meta = [handle, sx as jlong, sy as jlong, sz as jlong, dv as jlong];
                match env.new_long_array(5) {
                    Ok(arr) => {
                        let _ = env.set_long_array_region(&arr, 0, &meta);
                        arr
                    }
                    Err(e) => {
                        unsafe {
                            drop(Box::from_raw(handle as *mut FabricRegionEngine));
                        }
                        throw_runtime(env, &format!("new_long_array: {e}"));
                        JLongArray::default()
                    }
                }
            }
            Err(msg) => {
                throw_runtime(env, &msg);
                JLongArray::default()
            }
        }
    })
}

/// Export entity spawn specs in topological order (vehicles before riders) as
/// `"id|kind|lx|ly|lz|yaw|vehicleId"` strings for spawning visual mirror entities.
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeFetchEntitySpecs<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> JObjectArray<'local> {
    catch_panic(&mut env, |env| {
        if handle == 0 {
            return JObjectArray::default();
        }
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        let specs = engine.export_entity_specs();
        let Ok(str_cls) = env.find_class("java/lang/String") else {
            return JObjectArray::default();
        };
        let Ok(arr) = env.new_object_array(specs.len() as i32, str_cls, JString::default()) else {
            return JObjectArray::default();
        };
        for (i, s) in specs.iter().enumerate() {
            if let Ok(js) = env.new_string(s) {
                let _ = env.set_object_array_element(&arr, i as i32, js);
            }
        }
        arr
    })
}

/// Spawn a confined cauldron/hopper mob (`minecraft:chicken` with `eggLayTime`, or `minecraft:armadillo`).
/// Returns the native entity ID (`-1` on error).
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeAddConfinedMob<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    kind: JString<'local>,
    x: jdouble,
    y: jdouble,
    z: jdouble,
    egg_lay_time: jint,
) -> jint {
    catch_panic(&mut env, |env| {
        if handle == 0 {
            return -1;
        }
        let Ok(k) = env.get_string(&kind) else {
            return -1;
        };
        let kind_str: String = k.into();
        let egg = if kind_str == "minecraft:chicken" && egg_lay_time >= 0 {
            Some(egg_lay_time)
        } else {
            None
        };
        let ent = FabricRegionEngine::build_spawned_confined_mob(kind_str, [x, y, z], egg);
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        match engine.spawn_entity(&ent) {
            Ok(id) => id as jint,
            Err(e) => {
                throw_runtime(env, &e);
                -1
            }
        }
    })
}

/// Free a `FabricRegionEngine` handle.
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeDestroy<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) {
    catch_panic(&mut env, |_env| {
        if handle != 0 {
            unsafe {
                drop(Box::from_raw(handle as *mut FabricRegionEngine));
            }
        }
    })
}

/// Zero-copy single-call JNI step + delta drain into a caller-owned `DirectByteBuffer`.
///
/// Returns `0` on success, or `> 0` indicating the exact byte capacity required
/// (deltas stay staged so the caller can grow the buffer and retry with `ticks = 0`).
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeStepIntoBuffer<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    ticks: jlong,
    stop_on_quiescent: jboolean,
    drain_deltas: jboolean,
    force_full_sync: jboolean,
    out_buffer: JByteBuffer<'local>,
) -> jint {
    catch_panic(&mut env, |env| {
        if handle == 0 {
            throw_runtime(env, "null engine handle");
            return -1;
        }
        if out_buffer.is_null() {
            throw_runtime(env, "null output buffer");
            return -1;
        }
        let ptr = match env.get_direct_buffer_address(&out_buffer) {
            Ok(p) => p,
            Err(e) => {
                throw_runtime(env, &format!("get_direct_buffer_address: {e}"));
                return -1;
            }
        };
        let cap = match env.get_direct_buffer_capacity(&out_buffer) {
            Ok(c) => c,
            Err(e) => {
                throw_runtime(env, &format!("get_direct_buffer_capacity: {e}"));
                return -1;
            }
        };
        let mut empty = [];
        let slice = if cap == 0 || ptr.is_null() {
            &mut empty[..]
        } else {
            unsafe { std::slice::from_raw_parts_mut(ptr, cap) }
        };
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        let needed = engine.step_and_write_buffer(
            ticks.max(0) as u64,
            stop_on_quiescent == JNI_TRUE,
            drain_deltas == JNI_TRUE,
            force_full_sync == JNI_TRUE,
            slice,
        );
        needed.min(i32::MAX as usize) as jint
    })
}

/// Set the visual block-class skip mask (`VISUAL_SKIP_*` / `VISUAL_MAP_ONLY`).
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeSetVisualSkipMask<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    mask: jint,
) {
    catch_panic(&mut env, |_env| {
        if handle == 0 {
            return;
        }
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        engine.set_visual_skip_mask(mask as u32);
    })
}

/// Step-only fast path for background worker slices (zero delta draining, zero allocations).
/// Returns `long[7]`: `[ticksRun, stopReason, tier, compiledCompiles, jitCodeBytes, elapsedNs, totalTicks]`.
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeStep<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    ticks: jlong,
    stop_on_quiescent: jboolean,
) -> JLongArray<'local> {
    catch_panic(&mut env, |env| {
        if handle == 0 {
            throw_runtime(env, "null engine handle");
            return JLongArray::default();
        }
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        let stats = engine.step(ticks.max(0) as u64, stop_on_quiescent == JNI_TRUE);
        let arr_data = [
            stats.ticks_run as jlong,
            stats.stop_reason as jlong,
            stats.tier as jlong,
            stats.compiled_compiles as jlong,
            stats.jit_code_bytes as jlong,
            stats.elapsed_ns as jlong,
            stats.total_ticks as jlong,
        ];
        match env.new_long_array(arr_data.len() as i32) {
            Ok(out) => {
                let _ = env.set_long_array_region(&out, 0, &arr_data);
                out
            }
            Err(e) => {
                throw_runtime(env, &format!("new_long_array: {e}"));
                JLongArray::default()
            }
        }
    })
}

/// Spawn an arrow entity into the bound region (supports Breeze `AIM_DEFLECT` owner UUID).
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeAddArrow<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    x: jdouble,
    y: jdouble,
    z: jdouble,
    vx: jdouble,
    vy: jdouble,
    vz: jdouble,
    has_owner: jboolean,
    u0: jint,
    u1: jint,
    u2: jint,
    u3: jint,
    in_ground: jboolean,
    in_block_state: JString<'local>,
    life: jint,
    pickup: jint,
    damage: jdouble,
    left_owner: jboolean,
) {
    catch_panic(&mut env, |env| {
        if handle == 0 {
            return;
        }
        let in_block = if in_block_state.is_null() {
            None
        } else {
            env.get_string(&in_block_state)
                .ok()
                .map(String::from)
                .filter(|s| !s.is_empty())
        };
        let owner = (has_owner == JNI_TRUE).then_some([u0, u1, u2, u3]);
        let ent = FabricRegionEngine::build_spawned_arrow(
            [x, y, z],
            [vx, vy, vz],
            owner,
            in_ground == JNI_TRUE,
            in_block,
            life.max(0) as u32,
            pickup.clamp(0, 2) as u8,
            damage,
            left_owner == JNI_TRUE,
        );
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        if let Err(e) = engine.spawn_entity(&ent) {
            throw_runtime(env, &e);
        }
    })
}

/// Spawn a body entity (e.g. `minecraft:breeze`, `minecraft:boat`, `minecraft:armor_stand`).
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeAddBody<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    kind: JString<'local>,
    x: jdouble,
    y: jdouble,
    z: jdouble,
    vx: jdouble,
    vy: jdouble,
    vz: jdouble,
    leashed: jboolean,
) {
    catch_panic(&mut env, |env| {
        if handle == 0 {
            return;
        }
        let Ok(k) = env.get_string(&kind) else {
            return;
        };
        let ent = FabricRegionEngine::build_spawned_body(
            k.into(),
            [x, y, z],
            [vx, vy, vz],
            leashed == JNI_TRUE,
            Vec::new(),
        );
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        if let Err(e) = engine.spawn_entity(&ent) {
            throw_runtime(env, &e);
        }
    })
}

/// Spawn a body/vehicle entity (e.g. `minecraft:bamboo_chest_raft`, `minecraft:boat`)
/// along with its riding passengers (e.g. `minecraft:breeze`, `minecraft:silverfish`).
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeAddBodyWithPassengers<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    kind: JString<'local>,
    x: jdouble,
    y: jdouble,
    z: jdouble,
    vx: jdouble,
    vy: jdouble,
    vz: jdouble,
    leashed: jboolean,
    passenger_kinds: JObjectArray<'local>,
) {
    catch_panic(&mut env, |env| {
        if handle == 0 {
            return;
        }
        let Ok(k) = env.get_string(&kind) else {
            return;
        };
        let passengers = if passenger_kinds.is_null() {
            Vec::new()
        } else {
            match read_string_array(env, &passenger_kinds) {
                Ok(v) => v,
                Err(e) => {
                    throw_runtime(env, &e);
                    return;
                }
            }
        };
        let passenger_entities: Vec<mc_tick::structure::SpawnedEntity> = passengers
            .into_iter()
            .map(|pk| {
                FabricRegionEngine::build_spawned_body(pk, [x, y, z], [0.0, 0.0, 0.0], false, Vec::new())
            })
            .collect();
        let ent = FabricRegionEngine::build_spawned_body(
            k.into(),
            [x, y, z],
            [vx, vy, vz],
            leashed == JNI_TRUE,
            passenger_entities,
        );
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        if let Err(e) = engine.spawn_entity(&ent) {
            throw_runtime(env, &e);
        }
    })
}

/// Spawn a tracked body entity and return its native entity ID (`-1` on error).
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeAddTrackedBody<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    kind: JString<'local>,
    x: jdouble,
    y: jdouble,
    z: jdouble,
    vx: jdouble,
    vy: jdouble,
    vz: jdouble,
    leashed: jboolean,
) -> jint {
    catch_panic(&mut env, |env| {
        if handle == 0 {
            return -1;
        }
        let Ok(k) = env.get_string(&kind) else {
            return -1;
        };
        let ent = FabricRegionEngine::build_spawned_body(
            k.into(),
            [x, y, z],
            [vx, vy, vz],
            leashed == JNI_TRUE,
            Vec::new(),
        );
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        match engine.spawn_entity(&ent) {
            Ok(id) => id as jint,
            Err(e) => {
                throw_runtime(env, &e);
                -1
            }
        }
    })
}

/// Spawn any `AbstractMinecart` (`minecart`, `furnace_minecart`, `chest_minecart`,
/// `hopper_minecart`, `tnt_minecart`) with optional container stacks and riders.
/// Returns the native entity ID (`-1` on error).
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeAddMinecart<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    kind: JString<'local>,
    x: jdouble,
    y: jdouble,
    z: jdouble,
    vx: jdouble,
    vy: jdouble,
    vz: jdouble,
    yaw: jdouble,
    no_gravity: jboolean,
    on_ground: jboolean,
    fuel: jint,
    push_x: jdouble,
    push_z: jdouble,
    slots_counts: JIntArray<'local>,
    item_ids: JObjectArray<'local>,
    passenger_kinds: JObjectArray<'local>,
) -> jint {
    catch_panic(&mut env, |env| {
        if handle == 0 {
            return -1;
        }
        let Ok(k) = env.get_string(&kind) else {
            return -1;
        };
        let kind_str: String = k.into();

        let ent = if kind_str == "minecraft:furnace_minecart" {
            FabricRegionEngine::build_spawned_furnace_minecart(
                [x, y, z],
                [vx, vy, vz],
                yaw,
                fuel.max(0) as u32,
                [push_x, push_z],
                no_gravity == JNI_TRUE,
                on_ground == JNI_TRUE,
            )
        } else {
            let mut stacks = Vec::new();
            if !slots_counts.is_null() && !item_ids.is_null() {
                let sc = match read_int_array(env, &slots_counts) {
                    Ok(v) => v,
                    Err(e) => {
                        throw_runtime(env, &e);
                        return -1;
                    }
                };
                let ids = match read_string_array(env, &item_ids) {
                    Ok(v) => v,
                    Err(e) => {
                        throw_runtime(env, &e);
                        return -1;
                    }
                };
                for (idx, pair) in sc.as_chunks::<2>().0.iter().enumerate() {
                    if let Some(raw_item) = ids.get(idx) {
                        let (item_id, contents) = engine::decode_item_spec(raw_item);
                        stacks.push(ItemStack {
                            slot: pair[0].clamp(0, 255) as u8,
                            id: item_id,
                            count: pair[1].clamp(1, 64) as u8,
                            contents,
                        });
                    }
                }
            }
            let passengers = if passenger_kinds.is_null() {
                Vec::new()
            } else {
                match read_string_array(env, &passenger_kinds) {
                    Ok(v) => v
                        .into_iter()
                        .map(|pk| {
                            FabricRegionEngine::build_spawned_body(
                                pk,
                                [x, y, z],
                                [0.0, 0.0, 0.0],
                                false,
                                Vec::new(),
                            )
                        })
                        .collect(),
                    Err(e) => {
                        throw_runtime(env, &e);
                        return -1;
                    }
                }
            };
            FabricRegionEngine::build_spawned_minecart(
                kind_str,
                [x, y, z],
                [vx, vy, vz],
                yaw,
                no_gravity == JNI_TRUE,
                on_ground == JNI_TRUE,
                stacks,
                passengers,
            )
        };
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        match engine.spawn_entity(&ent) {
            Ok(id) => id as jint,
            Err(e) => {
                throw_runtime(env, &e);
                -1
            }
        }
    })
}

/// Export live minecart and body positions/velocities as packed 7-tuples:
/// `[id, lx, ly, lz, vx, vy, vz, ...]`.
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeFetchEntities<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> JDoubleArray<'local> {
    catch_panic(&mut env, |env| {
        if handle == 0 {
            return JDoubleArray::default();
        }
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        let data = engine.export_entities();
        match env.new_double_array(data.len() as i32) {
            Ok(arr) => {
                if !data.is_empty() {
                    let _ = env.set_double_array_region(&arr, 0, &data);
                }
                arr
            }
            Err(e) => {
                throw_runtime(env, &format!("new_double_array: {e}"));
                JDoubleArray::default()
            }
        }
    })
}

/// Export active in-flight piston moves as packed 8-tuples:
/// `[lx, ly, lz, moved_state_id, facing_3d_id, extending_01, source_piston_01, progress_milli]`.
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeFetchMovingBlocks<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> JIntArray<'local> {
    catch_panic(&mut env, |env| {
        if handle == 0 {
            return JIntArray::default();
        }
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        let data = engine.export_moving_blocks();
        match env.new_int_array(data.len() as i32) {
            Ok(arr) => {
                if !data.is_empty() {
                    let _ = env.set_int_array_region(&arr, 0, &data);
                }
                arr
            }
            Err(e) => {
                throw_runtime(env, &format!("new_int_array: {e}"));
                JIntArray::default()
            }
        }
    })
}

/// Enable or disable recording of executed vanilla block events for smooth client
/// piston animations (kept disabled during fast warps for zero overhead).
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeSetRecordBlockEvents<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    enabled: jboolean,
) {
    catch_panic(&mut env, |_env| {
        if handle == 0 {
            return;
        }
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        engine.set_record_block_events(enabled == JNI_TRUE);
    })
}

/// Drain recorded executed block events as packed 6-tuples:
/// `[lx, ly, lz, block_state_id, event_id, param]`.
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeDrainBlockEvents<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> JIntArray<'local> {
    catch_panic(&mut env, |env| {
        if handle == 0 {
            return JIntArray::default();
        }
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        let data = engine.drain_block_events();
        match env.new_int_array(data.len() as i32) {
            Ok(arr) => {
                if !data.is_empty() {
                    let _ = env.set_int_array_region(&arr, 0, &data);
                }
                arr
            }
            Err(e) => {
                throw_runtime(env, &format!("new_int_array: {e}"));
                JIntArray::default()
            }
        }
    })
}

/// Spawn a wind charge / breeze wind charge entity.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeAddWindCharge<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    kind: JString<'local>,
    x: jdouble,
    y: jdouble,
    z: jdouble,
    vx: jdouble,
    vy: jdouble,
    vz: jdouble,
    accel: jdouble,
    has_owner: jboolean,
    u0: jint,
    u1: jint,
    u2: jint,
    u3: jint,
) {
    catch_panic(&mut env, |env| {
        if handle == 0 {
            return;
        }
        let Ok(k) = env.get_string(&kind) else {
            return;
        };
        let owner = (has_owner == JNI_TRUE).then_some([u0, u1, u2, u3]);
        let ent = FabricRegionEngine::build_spawned_wind_charge(
            k.into(),
            [x, y, z],
            [vx, vy, vz],
            accel,
            owner,
        );
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        if let Err(e) = engine.spawn_entity(&ent) {
            throw_runtime(env, &e);
        }
    })
}

/// Spawn an item entity into the bound region.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeAddItem<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    item_id: JString<'local>,
    count: jint,
    x: jdouble,
    y: jdouble,
    z: jdouble,
    vx: jdouble,
    vy: jdouble,
    vz: jdouble,
    pickup_delay: jint,
    age: jint,
    on_ground: jboolean,
) {
    catch_panic(&mut env, |env| {
        if handle == 0 {
            return;
        }
        let Ok(id) = env.get_string(&item_id) else {
            return;
        };
        let ent = FabricRegionEngine::build_spawned_item(
            [x, y, z],
            [vx, vy, vz],
            id.into(),
            count.clamp(1, 64) as u8,
            pickup_delay.max(0) as u32,
            age.max(0) as u32,
            on_ground == JNI_TRUE,
        );
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        if let Err(e) = engine.spawn_entity(&ent) {
            throw_runtime(env, &e);
        }
    })
}

/// Sync a player-modified container inventory into native.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeSyncContainer<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    lx: jint,
    ly: jint,
    lz: jint,
    block_name: JString<'local>,
    blocked_slots: jint,
    slots_counts: JIntArray<'local>,
    item_ids: JObjectArray<'local>,
) {
    catch_panic(&mut env, |env| {
        if handle == 0 {
            return;
        }
        let res: Result<(), String> = (|| {
            let bname: String = env
                .get_string(&block_name)
                .map_err(|e| format!("get_string: {e}"))?
                .into();
            let sc = read_int_array(env, &slots_counts)?;
            let ids = read_string_array(env, &item_ids)?;
            let mut stacks = Vec::with_capacity(ids.len());
            for (i, raw_id) in ids.into_iter().enumerate() {
                if i * 2 + 1 >= sc.len() {
                    break;
                }
                let (id, contents) = engine::decode_item_spec(&raw_id);
                stacks.push(ItemStack {
                    slot: sc[i * 2] as u8,
                    count: sc[i * 2 + 1] as u8,
                    id,
                    contents,
                });
            }
            let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
            engine.sync_container(Pos::new(lx, ly, lz), &bname, stacks, blocked_slots as u16)
        })();
        if let Err(e) = res {
            throw_runtime(env, &e);
        }
    })
}

/// Export pending block ticks for seamless handoff back to vanilla `ServerLevel` on unbind:
/// packed `[lx, ly, lz, remainingDelay, ...]`.
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeExportPendingTicks<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> JIntArray<'local> {
    catch_panic(&mut env, |env| {
        if handle == 0 {
            return JIntArray::default();
        }
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        let ticks = engine.export_pending_ticks();
        let mut packed = Vec::with_capacity(ticks.len() * 4);
        for (pos, delay) in ticks {
            packed.push(pos.x);
            packed.push(pos.y);
            packed.push(pos.z);
            packed.push(delay.min(i32::MAX as u64) as i32);
        }
        match env.new_int_array(packed.len() as i32) {
            Ok(out) => {
                if !packed.is_empty() {
                    let _ = env.set_int_array_region(&out, 0, &packed);
                }
                out
            }
            Err(e) => {
                throw_runtime(env, &format!("new_int_array: {e}"));
                JIntArray::default()
            }
        }
    })
}

/// Fetch any newly interned block-state palette descriptors starting at `fromIndex`.
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeFetchPaletteSince<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    from_index: jint,
) -> JObjectArray<'local> {
    catch_panic(&mut env, |env| {
        if handle == 0 {
            return JObjectArray::default();
        }
        let engine = unsafe { &*(handle as *const FabricRegionEngine) };
        let descs = engine.palette_descriptors_since(from_index.max(0) as usize);
        let Ok(str_cls) = env.find_class("java/lang/String") else {
            return JObjectArray::default();
        };
        let Ok(out) = env.new_object_array(descs.len() as i32, str_cls, JString::default()) else {
            return JObjectArray::default();
        };
        for (i, d) in descs.iter().enumerate() {
            if let Ok(jstr) = env.new_string(d) {
                let _ = env.set_object_array_element(&out, i as i32, jstr);
            }
        }
        out
    })
}

/// Fetch any newly interned item IDs starting at `fromIndex`.
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeFetchItemPaletteSince<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    from_index: jint,
) -> JObjectArray<'local> {
    catch_panic(&mut env, |env| {
        if handle == 0 {
            return JObjectArray::default();
        }
        let engine = unsafe { &*(handle as *const FabricRegionEngine) };
        let ids = engine.item_palette_since(from_index.max(0) as usize);
        let Ok(str_cls) = env.find_class("java/lang/String") else {
            return JObjectArray::default();
        };
        let Ok(out) = env.new_object_array(ids.len() as i32, str_cls, JString::default()) else {
            return JObjectArray::default();
        };
        for (i, id) in ids.iter().enumerate() {
            if let Ok(jstr) = env.new_string(id) {
                let _ = env.set_object_array_element(&out, i as i32, jstr);
            }
        }
        out
    })
}

/// Return the refusal reason string, or null if none.
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeGetRefusal<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> JString<'local> {
    catch_panic(&mut env, |env| {
        if handle == 0 {
            return JString::default();
        }
        let engine = unsafe { &*(handle as *const FabricRegionEngine) };
        match engine.refusal() {
            Some(msg) => env.new_string(msg).unwrap_or_default(),
            None => JString::default(),
        }
    })
}

/// Trigger a player right-click (`use_block`) on a lever, button, or note block.
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeUseBlock<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    lx: jint,
    ly: jint,
    lz: jint,
) {
    catch_panic(&mut env, |env| {
        if handle == 0 {
            return;
        }
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        if let Err(e) = engine.use_block(Pos::new(lx, ly, lz)) {
            throw_runtime(env, &e);
        }
    })
}

/// Apply an external block edit inside the bound region or its 1-block boundary halo.
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeSetBlock<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    lx: jint,
    ly: jint,
    lz: jint,
    descriptor: JString<'local>,
) {
    catch_panic(&mut env, |env| {
        if handle == 0 {
            return;
        }
        let Ok(desc) = env.get_string(&descriptor) else {
            return;
        };
        let desc_str: String = desc.into();
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        if let Err(e) = engine.set_block(Pos::new(lx, ly, lz), &desc_str) {
            throw_runtime(env, &e);
        }
    })
}

/// Update a player's position and look direction `(yaw, pitch)` in local coordinates.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeSetPlayer<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    u0: jint,
    u1: jint,
    u2: jint,
    u3: jint,
    x: jdouble,
    y: jdouble,
    z: jdouble,
    yaw: jfloat,
    pitch: jfloat,
) {
    catch_panic(&mut env, |_env| {
        if handle == 0 {
            return;
        }
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        engine.set_player([u0, u1, u2, u3], [x, y, z], yaw, pitch);
    })
}

/// Update a player's look direction `(yaw, pitch)` for owned arrows (`AIM_DEFLECT`).
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeSetPlayerLook<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    u0: jint,
    u1: jint,
    u2: jint,
    u3: jint,
    yaw: jfloat,
    pitch: jfloat,
) {
    catch_panic(&mut env, |_env| {
        if handle == 0 {
            return;
        }
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        engine.set_player_look([u0, u1, u2, u3], yaw, pitch);
    })
}

/// Enable/disable Tier 2 Cranelift native JIT compilation.
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeSetJitEnabled<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    enabled: jboolean,
) {
    catch_panic(&mut env, |_env| {
        if handle == 0 {
            return;
        }
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        engine.set_jit_enabled(enabled == JNI_TRUE);
    })
}

/// Enable/disable fast wire-network collapsing.
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeSetFastWire<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    enabled: jboolean,
) {
    catch_panic(&mut env, |_env| {
        if handle == 0 {
            return;
        }
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        engine.set_fast_wire(enabled == JNI_TRUE);
    })
}

/// Apply a batch of external block edits in one call (e.g. live building or
/// WorldEdit pastes), rebuilding behaviours and physics tables at most once.
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeSetBlocksBatch<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    coords: JIntArray<'local>,
    descriptors: JObjectArray<'local>,
) {
    catch_panic(&mut env, |env| {
        if handle == 0 {
            return;
        }
        let res: Result<(), String> = (|| {
            let raw_coords = read_int_array(env, &coords)?;
            let raw_descs = read_string_array(env, &descriptors)?;
            let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
            engine.set_blocks_batch(&raw_coords, &raw_descs)
        })();
        if let Err(e) = res {
            throw_runtime(env, &e);
        }
    })
}

/// Enable/disable live debounced autocompile (`Dynamic -> LiveCompiled -> CraneliftJIT`).
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeSetAutocompile<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    enabled: jboolean,
) {
    catch_panic(&mut env, |_env| {
        if handle == 0 {
            return;
        }
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        engine.set_autocompile(enabled == JNI_TRUE);
    })
}

/// Save a full in-memory checkpoint of the region and return the checkpoint tick.
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeSaveCheckpoint<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jlong {
    catch_panic(&mut env, |_env| {
        if handle == 0 {
            return -1;
        }
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        engine.save_checkpoint() as jlong
    })
}

/// Restore the last saved checkpoint and return the restored tick (or throw if none).
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeRestoreCheckpoint<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jlong {
    catch_panic(&mut env, |env| {
        if handle == 0 {
            return -1;
        }
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        match engine.restore_checkpoint() {
            Ok(t) => t as jlong,
            Err(e) => {
                throw_runtime(env, &e);
                -1
            }
        }
    })
}

/// Attach a logic-analyzer probe at `(lx, ly, lz)`; returns its 1-based channel ID.
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeAddProbe<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    lx: jint,
    ly: jint,
    lz: jint,
) -> jint {
    catch_panic(&mut env, |env| {
        if handle == 0 {
            return -1;
        }
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        match engine.add_probe(Pos::new(lx, ly, lz)) {
            Ok(id) => id as jint,
            Err(e) => {
                throw_runtime(env, &e);
                -1
            }
        }
    })
}

/// Remove a probe by channel ID.
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeRemoveProbe<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    channel_id: jint,
) -> jboolean {
    catch_panic(&mut env, |_env| {
        if handle == 0 || channel_id <= 0 {
            return 0;
        }
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        u8::from(engine.remove_probe(channel_id as u32))
    })
}

/// Remove all probes on this region.
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeClearProbes<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) {
    catch_panic(&mut env, |_env| {
        if handle == 0 {
            return;
        }
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        engine.clear_probes();
    })
}

/// Configure edge trigger (`channel_id == 0` = free-run; `single_shot` = freeze once).
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeSetProbeTrigger<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    channel_id: jint,
    single_shot: jboolean,
) {
    catch_panic(&mut env, |_env| {
        if handle == 0 {
            return;
        }
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        engine.set_probe_trigger(channel_id.max(0) as u32, single_shot == JNI_TRUE);
    })
}

/// Re-arm a frozen oscilloscope trigger capture.
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeRearmProbeTrigger<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) {
    catch_panic(&mut env, |_env| {
        if handle == 0 {
            return;
        }
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        engine.rearm_probe_trigger();
    })
}

/// Fetch packed probe telemetry + 64-tick waveforms for all channels.
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeFetchProbes<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> JIntArray<'local> {
    catch_panic(&mut env, |env| {
        if handle == 0 {
            return JIntArray::default();
        }
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        let packed = engine.fetch_probes_packed();
        match env.new_int_array(packed.len() as i32) {
            Ok(out) => {
                if !packed.is_empty() {
                    let _ = env.set_int_array_region(&out, 0, &packed);
                }
                out
            }
            Err(e) => {
                throw_runtime(env, &format!("new_int_array: {e}"));
                JIntArray::default()
            }
        }
    })
}

/// Configure oscilloscope trigger with mode (`0=Rising, 1=Falling, 2=Gt, 3=Lt, 4=Eq`) & threshold (`0..=15`).
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeSetProbeTriggerEx<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    channel_id: jint,
    mode: jint,
    threshold: jint,
    single_shot: jboolean,
) {
    catch_panic(&mut env, |_env| {
        if handle == 0 {
            return;
        }
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        let brk_bit = if (mode & 0x80) != 0 { 0x80u8 } else { 0u8 };
        let base_mode = (mode & 0x7F).clamp(0, 4) as u8;
        engine.set_probe_trigger_ex(
            channel_id.max(0) as u32,
            base_mode | brk_bit,
            threshold.clamp(0, 15) as u8,
            single_shot == JNI_TRUE,
        );
    })
}

/// Export current/frozen 64-tick probe waveforms as standard IEEE 1364 `.vcd` text.
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeExportProbesVcd<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    region_name: JString<'local>,
    labels: JObjectArray<'local>,
) -> JString<'local> {
    catch_panic(&mut env, |env| {
        if handle == 0 {
            return JString::default();
        }
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        let rname: String = env
            .get_string(&region_name)
            .map(Into::into)
            .unwrap_or_else(|_| "region".into());
        let lbls = read_string_array(env, &labels).unwrap_or_default();
        let vcd = engine.export_probes_vcd(&rname, &lbls);
        env.new_string(vcd).unwrap_or_default()
    })
}

/// Set deterministic simulation RNG seed on a live region (for replaying failing fuzz seeds).
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeSetRngSeed<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    seed: jlong,
) {
    catch_panic(&mut env, |_env| {
        if handle == 0 {
            return;
        }
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        engine.set_rng_seed(seed);
    })
}

/// Clone a lock-free `FuzzSnapshot` handle for off-thread multi-core `mc-lab` fuzzing.
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeExportFuzzSnapshot<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jlong {
    catch_panic(&mut env, |_env| {
        if handle == 0 {
            return 0;
        }
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        let snap = engine.export_fuzz_snapshot();
        Box::into_raw(Box::new(snap)) as jlong
    })
}

/// Free a previously exported `FuzzSnapshot` handle.
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeFreeFuzzSnapshot<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    snap_handle: jlong,
) {
    catch_panic(&mut env, |_env| {
        if snap_handle != 0 {
            unsafe {
                drop(Box::from_raw(snap_handle as *mut fuzz::FuzzSnapshot));
            }
        }
    })
}

/// Run a multi-core `mc-lab` fuzzing sweep on a `FuzzSnapshot` (safe to call off-thread without holding region lock).
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeRunFuzzSnapshot<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    snap_handle: jlong,
    preset: JString<'local>,
    seeds: jint,
    seed_start: jlong,
    ox_span: jint,
    oy_span: jint,
    oz_span: jint,
    spam_delays: JIntArray<'local>,
    has_input: jboolean,
    in_x: jint,
    in_y: jint,
    in_z: jint,
    uses: jint,
    dwell: jlong,
    ticks: jlong,
    stop_first: jboolean,
) -> JString<'local> {
    catch_panic(&mut env, |env| {
        if snap_handle == 0 {
            return env.new_string("{}").unwrap_or_default();
        }
        let snap = unsafe { &*(snap_handle as *const fuzz::FuzzSnapshot) };
        let preset_str: String = env
            .get_string(&preset)
            .map(Into::into)
            .unwrap_or_else(|_| "door".into());
        let delays_i32 = read_int_array(env, &spam_delays).unwrap_or_default();
        let req = fuzz::FuzzRequest {
            preset: preset_str,
            seeds: seeds.max(0) as usize,
            seed_start,
            origin_span: [ox_span.max(1), oy_span.max(1), oz_span.max(1)],
            spam_delays: delays_i32.into_iter().filter(|&d| d > 0).map(|d| d as u64).collect(),
            input_local: if has_input == JNI_TRUE {
                Some([in_x, in_y, in_z])
            } else {
                None
            },
            uses: uses.max(1) as usize,
            dwell: dwell.max(1) as u64,
            ticks: ticks.max(1) as u64,
            stop_first: stop_first == JNI_TRUE,
        };
        let json = snap.run_fuzz_json(&req);
        env.new_string(json).unwrap_or_default()
    })
}

/// Clone a lock-free `EvolveSnapshot` handle for off-thread multi-core genetic optimization.
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeExportEvolveSnapshot<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jlong {
    catch_panic(&mut env, |_env| {
        if handle == 0 {
            return 0;
        }
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        let snap = engine.export_evolve_snapshot();
        Box::into_raw(Box::new(snap)) as jlong
    })
}

/// Free a previously exported `EvolveSnapshot` handle.
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeFreeEvolveSnapshot<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    snap_handle: jlong,
) {
    catch_panic(&mut env, |_env| {
        if snap_handle != 0 {
            unsafe {
                drop(Box::from_raw(snap_handle as *mut evolve_jni::EvolveSnapshot));
            }
        }
    })
}

/// Run genetic circuit optimization on an `EvolveSnapshot` off-thread; returns JSON report.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeRunEvolveSnapshot<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    snap_handle: jlong,
    preset: JString<'local>,
    generations: jint,
    population: jint,
    seed: jlong,
    has_input: jboolean,
    in_x: jint,
    in_y: jint,
    in_z: jint,
) -> JString<'local> {
    catch_panic(&mut env, |env| {
        if snap_handle == 0 {
            return env.new_string("{}").unwrap_or_default();
        }
        let snap = unsafe { &*(snap_handle as *const evolve_jni::EvolveSnapshot) };
        let preset_str: String = env
            .get_string(&preset)
            .map(Into::into)
            .unwrap_or_else(|_| "fast".into());
        let req = evolve_jni::EvolveRequest {
            preset: preset_str,
            generations: generations.max(1) as usize,
            population: population.max(4) as usize,
            seed: seed as u64,
            input_local: if has_input == JNI_TRUE {
                Some([in_x, in_y, in_z])
            } else {
                None
            },
        };
        let json = snap.run_evolve_json(&req);
        env.new_string(json).unwrap_or_default()
    })
}

/// Apply engine-originated block mutations (e.g. from `/nuc evolve apply`) into the live region
/// so the subsequent full-sync delta drain pushes them into `ServerLevel`.
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeApplyBlocksBatch<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    coords: JIntArray<'local>,
    descriptors: JObjectArray<'local>,
) -> jint {
    catch_panic(&mut env, |env| {
        if handle == 0 {
            return 0;
        }
        let res: Result<usize, String> = (|| {
            let raw_coords = read_int_array(env, &coords)?;
            let raw_descs = read_string_array(env, &descriptors)?;
            let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
            engine.apply_block_mutations(&raw_coords, &raw_descs)
        })();
        match res {
            Ok(n) => n.min(i32::MAX as usize) as jint,
            Err(e) => {
                throw_runtime(env, &e);
                0
            }
        }
    })
}

/// Enable or disable outgoing boundary pulse stretching for fast (`> 20 TPS`) regions.
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeSetPulseStretch<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    enabled: jboolean,
) {
    catch_panic(&mut env, |_env| {
        if handle == 0 {
            return;
        }
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        engine.set_pulse_stretch(enabled == JNI_TRUE);
    })
}

fn vec_string_to_java_array<'local>(
    env: &mut JNIEnv<'local>,
    items: &[String],
) -> jni::sys::jobjectArray {
    let Ok(str_cls) = env.find_class("java/lang/String") else {
        return std::ptr::null_mut();
    };
    let Ok(arr) = env.new_object_array(items.len() as i32, str_cls, jni::objects::JObject::null()) else {
        return std::ptr::null_mut();
    };
    for (i, s) in items.iter().enumerate() {
        if let Ok(js) = env.new_string(s) {
            let _ = env.set_object_array_element(&arr, i as i32, js);
        }
    }
    arr.into_raw()
}

/// Drain item entities that exited the region bounds as `"itemId|count|lx|ly|lz|vx|vy|vz|age|pickupDelay"`.
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeDrainExitedItems<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jni::sys::jobjectArray {
    catch_panic(&mut env, |env| {
        if handle == 0 {
            return std::ptr::null_mut();
        }
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        let items = engine.drain_exited_items();
        if items.is_empty() {
            return std::ptr::null_mut();
        }
        vec_string_to_java_array(env, &items)
    })
}

/// Export all live native item entities (for unbind handoff back to vanilla).
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeExportAllItems<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jni::sys::jobjectArray {
    catch_panic(&mut env, |env| {
        if handle == 0 {
            return std::ptr::null_mut();
        }
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        let items = engine.export_all_items();
        if items.is_empty() {
            return std::ptr::null_mut();
        }
        vec_string_to_java_array(env, &items)
    })
}

/// Drain minecarts that rolled outside the region bounds as `"id|lx|ly|lz|vx|vy|vz|yaw|slot:count:itemId,..."`.
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeDrainExitedMinecarts<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jni::sys::jobjectArray {
    catch_panic(&mut env, |env| {
        if handle == 0 {
            return std::ptr::null_mut();
        }
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        let carts = engine.drain_exited_minecarts();
        if carts.is_empty() {
            return std::ptr::null_mut();
        }
        vec_string_to_java_array(env, &carts)
    })
}

/// Drain airborne arrows that exited the region bounds as `"id|lx|ly|lz|vx|vy|vz|pickup|damage|hasOwner|u0|u1|u2|u3"`.
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeDrainExitedArrows<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jni::sys::jobjectArray {
    catch_panic(&mut env, |env| {
        if handle == 0 {
            return std::ptr::null_mut();
        }
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        let arrows = engine.drain_exited_arrows();
        if arrows.is_empty() {
            return std::ptr::null_mut();
        }
        vec_string_to_java_array(env, &arrows)
    })
}

/// Enable or disable per-region tick history recording (ring-buffer capacity `1..=4096`, `0` = default 512).
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeSetHistoryRecording<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    enabled: jboolean,
    capacity: jint,
) {
    catch_panic(&mut env, |_env| {
        if handle == 0 {
            return;
        }
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        engine.set_history_recording(enabled == JNI_TRUE, capacity.max(0) as usize);
    })
}

/// Clear all recorded tick history frames on this region.
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeClearHistory<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) {
    catch_panic(&mut env, |_env| {
        if handle == 0 {
            return;
        }
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        engine.clear_history();
    })
}

/// Return tick history metadata as `long[5]`:
/// `[recording?1:0, frame_count, cursor_idx, first_sim_tick, last_sim_tick]`.
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeGetHistoryInfo<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> JLongArray<'local> {
    catch_panic(&mut env, |env| {
        let info: [i64; 5] = if handle == 0 {
            [0, 0, -1, -1, -1]
        } else {
            let engine = unsafe { &*(handle as *const FabricRegionEngine) };
            engine.history_info()
        };
        match env.new_long_array(5) {
            Ok(out) => {
                let _ = env.set_long_array_region(&out, 0, &info);
                out
            }
            Err(e) => {
                throw_runtime(env, &format!("new_long_array: {e}"));
                JLongArray::default()
            }
        }
    })
}

/// Scrub tick history to `target` (relative offset if `relative == true`, else absolute 0-based frame index).
/// Returns the restored `sim_tick`, or `-1` if unavailable or out of range.
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeScrubHistory<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    target: jlong,
    relative: jboolean,
) -> jlong {
    catch_panic(&mut env, |_env| {
        if handle == 0 {
            return -1;
        }
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        engine
            .scrub_history(target, relative == JNI_TRUE)
            .unwrap_or(-1)
    })
}

/// Enable or disable opt-in 3D activity heatmap / signal wavefront tracking.
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeSetActivityTracking<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    enabled: jboolean,
) {
    catch_panic(&mut env, |_env| {
        if handle == 0 {
            return;
        }
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        engine.set_activity_tracking(enabled == JNI_TRUE);
    })
}

/// Export up to `max_voxels` active interior cells as packed `[lx, ly, lz, intensity_0_to_255, ...]`.
/// `mode == 0`: Wavefront (most recent 16 sim ticks), `mode == 1`: Heatmap (decayed EWMA toggle rate).
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeFetchActivityVoxels<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    mode: jint,
    max_voxels: jint,
) -> JIntArray<'local> {
    catch_panic(&mut env, |env| {
        if handle == 0 || max_voxels <= 0 {
            return JIntArray::default();
        }
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        let packed = engine.fetch_activity_voxels(mode.clamp(0, 255) as u8, max_voxels as usize);
        match env.new_int_array(packed.len() as i32) {
            Ok(out) => {
                if !packed.is_empty() {
                    let _ = env.set_int_array_region(&out, 0, &packed);
                }
                out
            }
            Err(e) => {
                throw_runtime(env, &format!("new_int_array: {e}"));
                JIntArray::default()
            }
        }
    })
}

/// Update dynamic local simulation bounds `[min..=max]` for sliding/expanding regions.
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeSetSimBounds<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    min_x: jint,
    min_y: jint,
    min_z: jint,
    max_x: jint,
    max_y: jint,
    max_z: jint,
) -> jboolean {
    catch_panic(&mut env, |env| {
        if handle == 0 {
            return JNI_FALSE;
        }
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        match engine.set_sim_bounds(Pos::new(min_x, min_y, min_z), Pos::new(max_x, max_y, max_z)) {
            Ok(()) => JNI_TRUE,
            Err(e) => {
                throw_runtime(env, &e);
                JNI_FALSE
            }
        }
    })
}

/// Silently ingest a host-world block inside a newly annexed leading-edge strip.
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeIngestHostBlockQuiet<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    lx: jint,
    ly: jint,
    lz: jint,
    descriptor: JString<'local>,
) {
    catch_panic(&mut env, |env| {
        if handle == 0 {
            return;
        }
        let Ok(desc) = env.get_string(&descriptor) else {
            return;
        };
        let desc_str: String = desc.into();
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        engine.ingest_host_block_quiet(Pos::new(lx, ly, lz), &desc_str);
    })
}

/// Return `[minLx, minLy, minLz, maxLx, maxLy, maxLz]` of active non-fluid non-air
/// writes & in-flight piston moves, or `null` if none.
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeGetActivityBounds<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> JIntArray<'local> {
    catch_panic(&mut env, |env| {
        if handle == 0 {
            return JIntArray::default();
        }
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        let Some(bounds) = engine.activity_bounds() else {
            return JIntArray::default();
        };
        match env.new_int_array(6) {
            Ok(arr) => {
                let _ = env.set_int_array_region(&arr, 0, &bounds);
                arr
            }
            Err(_) => JIntArray::default(),
        }
    })
}

/// Return `true` iff `[min..=max]` contains zero non-air non-fluid blocks,
/// zero pending piston moves, and zero tracked entities.
#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NativeTickBridge_nativeIsBoxEmpty<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    min_x: jint,
    min_y: jint,
    min_z: jint,
    max_x: jint,
    max_y: jint,
    max_z: jint,
) -> jboolean {
    catch_panic(&mut env, |_env| {
        if handle == 0 {
            return JNI_FALSE;
        }
        let engine = unsafe { &mut *(handle as *mut FabricRegionEngine) };
        if engine.is_box_empty(Pos::new(min_x, min_y, min_z), Pos::new(max_x, max_y, max_z)) {
            JNI_TRUE
        } else {
            JNI_FALSE
        }
    })
}
