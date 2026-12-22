// 32-lane (`u32`) bit-sliced combinational & tick-accurate sequential redstone
// circuit compute shaders for `mc-lab` (`wgpu` / Metal / Vulkan / DX12).
//
// Each GPU invocation executes 32 independent bit-sliced circuit lanes in
// lockstep:
// - `comb_digital_main`       : general pure-digital combinational IR
// - `comb_analog_main`        : 4-bit analog combinational DAG (compare/subtract/loss)
// - `seq_digital_main`        : 1-bit tick-accurate sequential mutated-variant engine
// - `seq_analog_main`         : 4-bit analog tick-accurate sequential engine
// - `seq_ga_score_digital_main`: multi-scenario on-GPU digital GA fitness scorer
// - `seq_ga_score_analog_main` : multi-scenario on-GPU analog GA fitness scorer

struct Params {
  // Meaning per entry point:
  // Sequential / GA:
  //   p0 = (num_words, num_nodes, num_ticks, num_events)
  //   p1 = (num_sample_outputs, trace_mode, analog_out_mode, num_scenarios)
  // Combinational:
  //   p0 = (num_words, num_nodes_or_ops, num_inputs, num_outputs)
  //   p1 = (return_analog, total_slots, 0, 0)
  p0: vec4<u32>,
  p1: vec4<u32>,
}

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var<storage, read> nodes: array<u32>;
@group(0) @binding(2) var<storage, read> edges: array<u32>;
@group(0) @binding(3) var<storage, read> fanouts: array<u32>;
@group(0) @binding(4) var<storage, read> variants: array<u32>;
@group(0) @binding(5) var<storage, read> schedule: array<u32>;
@group(0) @binding(6) var<storage, read_write> state: array<u32>;
@group(0) @binding(7) var<storage, read_write> outputs: array<u32>;

const KIND_LEVER: u32 = 0u;
const KIND_REPEATER: u32 = 1u;
const KIND_COMPARATOR: u32 = 2u;
const KIND_TORCH: u32 = 3u;
const KIND_LAMP: u32 = 4u;

const PRIO_EXTREMELY_HIGH: u32 = 0u;
const PRIO_VERY_HIGH: u32 = 1u;
const PRIO_HIGH: u32 = 2u;
const PRIO_NORMAL: u32 = 3u;

const DIG_STRIDE: u32 = 8u;
const ANA_STRIDE: u32 = 11u;

// Per-invocation private state (zero cross-thread sharing).
var<private> g_tid: u32;
var<private> g_nw: u32;
var<private> g_num_nodes: u32;
var<private> g_tile_dig_base: u32;
var<private> g_tile_ana_base: u32;
var<private> g_sub: u32;
var<private> g_sp_lo: u32;
var<private> g_sp_hi: u32;
var<private> g_pend_lo: u32;
var<private> g_pend_hi: u32;

// ------------------- Split-Plane Tiled AoSoA Accessors ---------------------
// Digital tile layout (tile size = num_nodes * 8 * 32 u32s):
//   Plane 0 [0 .. num_nodes)                : dig_out (hot L1-coalesced!)
//   Plane 1 [num_nodes .. 2*num_nodes)      : pend_any (hot L1-coalesced!)
//   Plane 2 [2*num_nodes .. 8*num_nodes)    : pend_slot[0..4], pend_prio[0..2]

fn read_dig(nid: u32) -> u32 {
  return state[(g_tile_dig_base + nid) * 32u + g_sub];
}

fn write_dig(nid: u32, v: u32) {
  state[(g_tile_dig_base + nid) * 32u + g_sub] = v;
}

fn read_dig_pa(nid: u32) -> u32 {
  return state[(g_tile_dig_base + g_num_nodes + nid) * 32u + g_sub];
}

fn write_dig_pa(nid: u32, v: u32) {
  state[(g_tile_dig_base + g_num_nodes + nid) * 32u + g_sub] = v;
}

fn dig_meta_base(nid: u32) -> u32 {
  return g_tile_dig_base + g_num_nodes * 2u + nid * 6u;
}

// Analog tile layout (tile size = num_nodes * 11 * 32 u32s):
//   Plane 0 [0 .. 4*num_nodes)              : ana_out[0..4] (hot!)
//   Plane 1 [4*num_nodes .. 5*num_nodes)    : pend_any
//   Plane 2 [5*num_nodes .. 11*num_nodes)   : pend_slot[0..4], pend_prio[0..2]

fn read_ana(nid: u32) -> vec4<u32> {
  let b = g_tile_ana_base + nid * 4u;
  return vec4<u32>(
    state[(b + 0u) * 32u + g_sub],
    state[(b + 1u) * 32u + g_sub],
    state[(b + 2u) * 32u + g_sub],
    state[(b + 3u) * 32u + g_sub],
  );
}

fn write_ana(nid: u32, v: vec4<u32>) {
  let b = g_tile_ana_base + nid * 4u;
  state[(b + 0u) * 32u + g_sub] = v.x;
  state[(b + 1u) * 32u + g_sub] = v.y;
  state[(b + 2u) * 32u + g_sub] = v.z;
  state[(b + 3u) * 32u + g_sub] = v.w;
}

fn ana_pa_idx(nid: u32) -> u32 {
  return (g_tile_ana_base + g_num_nodes * 4u + nid) * 32u + g_sub;
}

fn ana_meta_base(nid: u32) -> u32 {
  return g_tile_ana_base + g_num_nodes * 5u + nid * 6u;
}

// --------------------- 4-Bit Bit-Sliced Analog Helpers ---------------------

fn bit_u4_splat(v: u32) -> vec4<u32> {
  return vec4<u32>(
    select(0u, 0xffffffffu, (v & 1u) != 0u),
    select(0u, 0xffffffffu, (v & 2u) != 0u),
    select(0u, 0xffffffffu, (v & 4u) != 0u),
    select(0u, 0xffffffffu, (v & 8u) != 0u),
  );
}

fn bit_u4_from_bool(m: u32) -> vec4<u32> {
  return vec4<u32>(m, m, m, m);
}

fn bit_u4_nonzero(a: vec4<u32>) -> u32 {
  return a.x | a.y | a.z | a.w;
}

fn bit_u4_ne(a: vec4<u32>, b: vec4<u32>) -> u32 {
  return (a.x ^ b.x) | (a.y ^ b.y) | (a.z ^ b.z) | (a.w ^ b.w);
}

fn bit_u4_ge(a: vec4<u32>, b: vec4<u32>) -> u32 {
  let gt3 = a.w & (~b.w);
  let eq3 = ~(a.w ^ b.w);
  let gt2 = a.z & (~b.z);
  let eq2 = ~(a.z ^ b.z);
  let gt1 = a.y & (~b.y);
  let eq1 = ~(a.y ^ b.y);
  let ge0 = a.x | (~b.x);
  return gt3 | (eq3 & (gt2 | (eq2 & (gt1 | (eq1 & ge0)))));
}

fn bit_u4_max(a: vec4<u32>, b: vec4<u32>) -> vec4<u32> {
  let m = bit_u4_ge(a, b);
  let nm = ~m;
  return vec4<u32>(
    (a.x & m) | (b.x & nm),
    (a.y & m) | (b.y & nm),
    (a.z & m) | (b.z & nm),
    (a.w & m) | (b.w & nm),
  );
}

fn bit_u4_sub(a: vec4<u32>, b: vec4<u32>) -> vec4<u32> {
  let d0 = a.x ^ b.x;
  let br0 = (~a.x) & b.x;

  let x1 = a.y ^ b.y;
  let d1 = x1 ^ br0;
  let br1 = ((~a.y) & b.y) | ((~x1) & br0);

  let x2 = a.z ^ b.z;
  let d2 = x2 ^ br1;
  let br2 = ((~a.z) & b.z) | ((~x2) & br1);

  let x3 = a.w ^ b.w;
  let d3 = x3 ^ br2;
  let br3 = ((~a.w) & b.w) | ((~x3) & br2);

  let keep = ~br3;
  return vec4<u32>(d0 & keep, d1 & keep, d2 & keep, d3 & keep);
}

fn bit_u4_compare(a: vec4<u32>, b: vec4<u32>) -> vec4<u32> {
  let m = bit_u4_ge(a, b);
  return vec4<u32>(a.x & m, a.y & m, a.z & m, a.w & m);
}

fn bit_u4_select(m: u32, when_one: vec4<u32>, when_zero: vec4<u32>) -> vec4<u32> {
  let nm = ~m;
  return vec4<u32>(
    (when_one.x & m) | (when_zero.x & nm),
    (when_one.y & m) | (when_zero.y & nm),
    (when_one.z & m) | (when_zero.z & nm),
    (when_one.w & m) | (when_zero.w & nm),
  );
}

// --------------- Slot/Priority & Active-Node Occupancy Bitsets -------------

fn mark_slot_prio(due_slot: u32, prio: u32) {
  let bit_idx = due_slot * 4u + prio;
  if (bit_idx < 32u) {
    g_sp_lo = g_sp_lo | (1u << bit_idx);
  } else {
    g_sp_hi = g_sp_hi | (1u << (bit_idx - 32u));
  }
}

fn get_slot_nibble(slot: u32) -> u32 {
  let shift = slot * 4u;
  if (shift < 32u) {
    return (g_sp_lo >> shift) & 15u;
  } else {
    return (g_sp_hi >> (shift - 32u)) & 15u;
  }
}

fn clear_slot_prios(slot: u32) {
  let shift = slot * 4u;
  if (shift < 32u) {
    g_sp_lo = g_sp_lo & (~(15u << shift));
  } else {
    g_sp_hi = g_sp_hi & (~(15u << (shift - 32u)));
  }
}

fn mark_pend_node(nid: u32) {
  if (nid < 32u) {
    g_pend_lo = g_pend_lo | (1u << nid);
  } else if (nid < 64u) {
    g_pend_hi = g_pend_hi | (1u << (nid - 32u));
  }
}

fn clear_pend_node(nid: u32) {
  if (nid < 32u) {
    g_pend_lo = g_pend_lo & (~(1u << nid));
  } else if (nid < 64u) {
    g_pend_hi = g_pend_hi & (~(1u << (nid - 32u)));
  }
}

// ------------------- Variant Parameter & Edge Evaluation -------------------

fn get_repeater_delays(nid: u32) -> vec4<u32> {
  let w0 = nodes[nid * 8u];
  let w1 = nodes[nid * 8u + 1u];
  let voff = (w1 >> 16u) & 0xffffu;
  if (voff != 0xffffu) {
    let b0 = variants[voff * g_nw + g_tid];
    let b1 = variants[(voff + 1u) * g_nw + g_tid];
    return vec4<u32>(
      (~b1) & (~b0),
      (~b1) & b0,
      b1 & (~b0),
      b1 & b0,
    );
  }
  let def_d = (w0 >> 18u) & 3u;
  return vec4<u32>(
    select(0u, 0xffffffffu, def_d == 0u),
    select(0u, 0xffffffffu, def_d == 1u),
    select(0u, 0xffffffffu, def_d == 2u),
    select(0u, 0xffffffffu, def_d == 3u),
  );
}

fn get_comparator_sub_mask(nid: u32) -> u32 {
  let w0 = nodes[nid * 8u];
  let w1 = nodes[nid * 8u + 1u];
  let voff = (w1 >> 16u) & 0xffffu;
  if (voff != 0xffffu) {
    return variants[voff * g_nw + g_tid];
  }
  return select(0u, 0xffffffffu, ((w0 >> 17u) & 1u) != 0u);
}

fn eval_edges_dig(floor_val: u32, start: u32, len: u32) -> u32 {
  if (floor_val > 0u) {
    return 0xffffffffu;
  }
  var acc = 0u;
  for (var i = 0u; i < len; i = i + 1u) {
    let src = edges[start + i] >> 4u;
    acc = acc | read_dig(src);
  }
  return acc;
}

fn eval_edges_ana(floor_val: u32, start: u32, len: u32) -> vec4<u32> {
  var acc = bit_u4_splat(floor_val);
  if (floor_val == 15u) {
    return acc;
  }
  for (var i = 0u; i < len; i = i + 1u) {
    let e = edges[start + i];
    let src = e >> 4u;
    let loss = e & 15u;
    var sv = read_ana(src);
    if (loss > 0u) {
      sv = bit_u4_sub(sv, bit_u4_splat(loss));
    }
    acc = bit_u4_max(acc, sv);
  }
  return acc;
}

fn eval_cmp_rear_ana(nid: u32, floor_val: u32, start: u32, len: u32) -> vec4<u32> {
  let w1 = nodes[nid * 8u + 1u];
  let c_dir = w1 & 255u;
  if (c_dir < 16u) {
    return bit_u4_splat(c_dir);
  }
  let rear = eval_edges_ana(floor_val, start, len);
  let c_thr = (w1 >> 8u) & 255u;
  if (c_thr < 16u) {
    let is_15 = rear.x & rear.y & rear.z & rear.w;
    return bit_u4_select(is_15, bit_u4_splat(15u), bit_u4_splat(c_thr));
  }
  return rear;
}

// =================== PURE-DIGITAL SEQUENTIAL ENGINE ========================

fn schedule_dig(nid: u32, due_tick: u32, prio: u32, mask: u32) {
  if (mask == 0u) {
    return;
  }
  let due = due_tick & 15u;
  let nm = ~mask;
  write_dig_pa(nid, read_dig_pa(nid) | mask);
  let mb = dig_meta_base(nid);
  state[(mb + 0u) * 32u + g_sub] = (state[(mb + 0u) * 32u + g_sub] & nm) | select(0u, mask, (due & 1u) != 0u);
  state[(mb + 1u) * 32u + g_sub] = (state[(mb + 1u) * 32u + g_sub] & nm) | select(0u, mask, (due & 2u) != 0u);
  state[(mb + 2u) * 32u + g_sub] = (state[(mb + 2u) * 32u + g_sub] & nm) | select(0u, mask, (due & 4u) != 0u);
  state[(mb + 3u) * 32u + g_sub] = (state[(mb + 3u) * 32u + g_sub] & nm) | select(0u, mask, (due & 8u) != 0u);
  state[(mb + 4u) * 32u + g_sub] = (state[(mb + 4u) * 32u + g_sub] & nm) | select(0u, mask, (prio & 1u) != 0u);
  state[(mb + 5u) * 32u + g_sub] = (state[(mb + 5u) * 32u + g_sub] & nm) | select(0u, mask, (prio & 2u) != 0u);
  mark_slot_prio(due, prio);
  mark_pend_node(nid);
}

fn notify_fanout_dig(src: u32, changed: u32, boundary: bool, cur_tick: u32) {
  let f_start = nodes[src * 8u + 6u];
  let f_len = nodes[src * 8u + 7u];
  for (var fi = 0u; fi < f_len; fi = fi + 1u) {
    let dst = fanouts[f_start + fi];
    let w0 = nodes[dst * 8u];
    let kind = w0 & 15u;
    let rear_const = (w0 >> 8u) & 15u;
    let side_const = (w0 >> 12u) & 15u;
    let prioritize = ((w0 >> 16u) & 1u) != 0u;
    let r_start = nodes[dst * 8u + 2u];
    let r_len = nodes[dst * 8u + 3u];
    let s_start = nodes[dst * 8u + 4u];
    let s_len = nodes[dst * 8u + 5u];
    let pend_any = read_dig_pa(dst);

    if (kind == KIND_REPEATER) {
      let eligible = changed & (~pend_any);
      if (eligible == 0u) { continue; }
      let locked = eval_edges_dig(side_const, s_start, s_len);
      let inp = eval_edges_dig(rear_const, r_start, r_len);
      let cur = read_dig(dst);
      let want = eligible & (~locked) & (cur ^ inp);
      if (want == 0u) { continue; }
      let dm = get_repeater_delays(dst);
      let d_adj = select(0u, 1u, boundary);
      for (var d = 0u; d < 4u; d = d + 1u) {
        let m = want & dm[d];
        if (m != 0u) {
          let delay = (d + 1u) * 2u - d_adj;
          if (prioritize) {
            schedule_dig(dst, cur_tick + delay, PRIO_EXTREMELY_HIGH, m);
          } else {
            let off_m = m & cur;
            let on_m = m & (~cur);
            if (off_m != 0u) {
              schedule_dig(dst, cur_tick + delay, PRIO_VERY_HIGH, off_m);
            }
            if (on_m != 0u) {
              schedule_dig(dst, cur_tick + delay, PRIO_HIGH, on_m);
            }
          }
        }
      }
    } else if (kind == KIND_TORCH) {
      let eligible = changed & (~pend_any);
      if (eligible == 0u) { continue; }
      let powered = eval_edges_dig(rear_const, r_start, r_len);
      let cur_lit = read_dig(dst);
      let want = eligible & (~(cur_lit ^ powered));
      if (want != 0u) {
        let delay = select(2u, 1u, boundary);
        schedule_dig(dst, cur_tick + delay, PRIO_NORMAL, want);
      }
    } else if (kind == KIND_COMPARATOR) {
      let eligible = changed & (~pend_any);
      if (eligible == 0u) { continue; }
      let sub_mask = get_comparator_sub_mask(dst);
      let w1 = nodes[dst * 8u + 1u];
      let c_dir = w1 & 255u;
      var rear = 0u;
      if (c_dir < 16u) {
        rear = select(0u, 0xffffffffu, c_dir > 0u);
      } else {
        rear = eval_edges_dig(rear_const, r_start, r_len);
      }
      let side = eval_edges_dig(side_const, s_start, s_len);
      let desired = rear & (~(side & sub_mask));
      let want = eligible & (read_dig(dst) ^ desired);
      if (want != 0u) {
        let delay = select(2u, 1u, boundary);
        let prio = select(PRIO_NORMAL, PRIO_HIGH, prioritize);
        schedule_dig(dst, cur_tick + delay, prio, want);
      }
    } else if (kind == KIND_LAMP) {
      let sig = eval_edges_dig(rear_const, r_start, r_len);
      let cur_lit = read_dig(dst);
      let turn_on = changed & (~cur_lit) & sig;
      if (turn_on != 0u) {
        write_dig(dst, cur_lit | turn_on);
      }
      let turn_off = changed & cur_lit & (~sig) & (~pend_any);
      if (turn_off != 0u) {
        let delay = select(4u, 3u, boundary);
        schedule_dig(dst, cur_tick + delay, PRIO_NORMAL, turn_off);
      }
    }
  }
}

fn fire_node_dig(nid: u32, fire: u32, cur_tick: u32) {
  let w0 = nodes[nid * 8u];
  let kind = w0 & 15u;
  let rear_const = (w0 >> 8u) & 15u;
  let side_const = (w0 >> 12u) & 15u;
  let r_start = nodes[nid * 8u + 2u];
  let r_len = nodes[nid * 8u + 3u];
  let s_start = nodes[nid * 8u + 4u];
  let s_len = nodes[nid * 8u + 5u];

  if (kind == KIND_REPEATER) {
    let locked = eval_edges_dig(side_const, s_start, s_len);
    let act_mask = fire & (~locked);
    if (act_mask == 0u) { return; }
    let inp = eval_edges_dig(rear_const, r_start, r_len);
    let cur = read_dig(nid);
    let turn_off = act_mask & cur & (~inp);
    let turn_on = act_mask & (~cur);
    let changed = turn_off | turn_on;
    if (changed != 0u) {
      let next_v = (cur & (~turn_off)) | turn_on;
      write_dig(nid, next_v);
      notify_fanout_dig(nid, changed, false, cur_tick);
    }
    let stretch = turn_on & (~inp);
    if (stretch != 0u) {
      let dm = get_repeater_delays(nid);
      for (var d = 0u; d < 4u; d = d + 1u) {
        let m = stretch & dm[d];
        if (m != 0u) {
          schedule_dig(nid, cur_tick + (d + 1u) * 2u, PRIO_VERY_HIGH, m);
        }
      }
    }
  } else if (kind == KIND_TORCH) {
    let powered = eval_edges_dig(rear_const, r_start, r_len);
    let cur_lit = read_dig(nid);
    let flip = fire & (~(cur_lit ^ powered));
    if (flip != 0u) {
      write_dig(nid, cur_lit ^ flip);
      notify_fanout_dig(nid, flip, false, cur_tick);
    }
  } else if (kind == KIND_COMPARATOR) {
    let sub_mask = get_comparator_sub_mask(nid);
    let w1 = nodes[nid * 8u + 1u];
    let c_dir = w1 & 255u;
    var rear = 0u;
    if (c_dir < 16u) {
      rear = select(0u, 0xffffffffu, c_dir > 0u);
    } else {
      rear = eval_edges_dig(rear_const, r_start, r_len);
    }
    let side = eval_edges_dig(side_const, s_start, s_len);
    let desired = rear & (~(side & sub_mask));
    let cur = read_dig(nid);
    let changed = fire & (cur ^ desired);
    if (changed != 0u) {
      write_dig(nid, (cur & (~fire)) | (desired & fire));
      notify_fanout_dig(nid, changed, false, cur_tick);
    }
  } else if (kind == KIND_LAMP) {
    let sig = eval_edges_dig(rear_const, r_start, r_len);
    let cur_lit = read_dig(nid);
    let turn_off = fire & cur_lit & (~sig);
    if (turn_off != 0u) {
      write_dig(nid, cur_lit & (~turn_off));
    }
  }
}

fn check_and_fire_dig(
  nid: u32,
  cur_tick: u32,
  s0_one: bool,
  s1_one: bool,
  s2_one: bool,
  s3_one: bool,
  p0_one: bool,
  p1_one: bool,
) -> u32 {
  let pa = read_dig_pa(nid);
  if (pa == 0u) {
    return 0u;
  }
  let mb = dig_meta_base(nid);
  let ps0 = state[(mb + 0u) * 32u + g_sub];
  let ps1 = state[(mb + 1u) * 32u + g_sub];
  let ps2 = state[(mb + 2u) * 32u + g_sub];
  let ps3 = state[(mb + 3u) * 32u + g_sub];
  let pp0 = state[(mb + 4u) * 32u + g_sub];
  let pp1 = state[(mb + 5u) * 32u + g_sub];

  let ms0 = select(~ps0, ps0, s0_one);
  let ms1 = select(~ps1, ps1, s1_one);
  let ms2 = select(~ps2, ps2, s2_one);
  let ms3 = select(~ps3, ps3, s3_one);
  let mp0 = select(~pp0, pp0, p0_one);
  let mp1 = select(~pp1, pp1, p1_one);
  let fire = pa & ms0 & ms1 & ms2 & ms3 & mp0 & mp1;
  if (fire != 0u) {
    let new_pa = pa & (~fire);
    write_dig_pa(nid, new_pa);
    if (new_pa == 0u) {
      clear_pend_node(nid);
    }
    fire_node_dig(nid, fire, cur_tick);
  }
  return fire;
}

fn step_dig(cur_tick: u32) -> u32 {
  let cur_slot = cur_tick & 15u;
  let nibble = get_slot_nibble(cur_slot);
  if (nibble == 0u) {
    return 0u;
  }
  clear_slot_prios(cur_slot);
  var active_lanes = 0u;
  let s0_one = (cur_slot & 1u) != 0u;
  let s1_one = (cur_slot & 2u) != 0u;
  let s2_one = (cur_slot & 4u) != 0u;
  let s3_one = (cur_slot & 8u) != 0u;

  for (var prio = 0u; prio < 4u; prio = prio + 1u) {
    if ((nibble & (1u << prio)) == 0u) {
      continue;
    }
    let p0_one = (prio & 1u) != 0u;
    let p1_one = (prio & 2u) != 0u;

    if (g_num_nodes <= 64u) {
      var rem_lo = g_pend_lo;
      while (rem_lo != 0u) {
        let nid = countTrailingZeros(rem_lo);
        rem_lo = rem_lo & (rem_lo - 1u);
        active_lanes = active_lanes | check_and_fire_dig(nid, cur_tick, s0_one, s1_one, s2_one, s3_one, p0_one, p1_one);
      }
      var rem_hi = g_pend_hi;
      while (rem_hi != 0u) {
        let nid = 32u + countTrailingZeros(rem_hi);
        rem_hi = rem_hi & (rem_hi - 1u);
        active_lanes = active_lanes | check_and_fire_dig(nid, cur_tick, s0_one, s1_one, s2_one, s3_one, p0_one, p1_one);
      }
    } else {
      for (var nid = 0u; nid < g_num_nodes; nid = nid + 1u) {
        active_lanes = active_lanes | check_and_fire_dig(nid, cur_tick, s0_one, s1_one, s2_one, s3_one, p0_one, p1_one);
      }
    }
  }
  return active_lanes;
}

fn init_state_dig() {
  g_sp_lo = 0u;
  g_sp_hi = 0u;
  g_pend_lo = 0u;
  g_pend_hi = 0u;
  for (var nid = 0u; nid < g_num_nodes; nid = nid + 1u) {
    let w0 = nodes[nid * 8u];
    let init_out = (w0 >> 4u) & 15u;
    write_dig(nid, select(0u, 0xffffffffu, init_out > 0u));
    write_dig_pa(nid, 0u);
  }
}

fn set_input_dig(lever_nid: u32, new_mask: u32, cur_tick: u32) {
  let old = read_dig(lever_nid);
  let changed = old ^ new_mask;
  if (changed != 0u) {
    write_dig(lever_nid, new_mask);
    notify_fanout_dig(lever_nid, changed, true, cur_tick);
  }
}

fn pending_lanes_dig() -> u32 {
  if (g_sp_lo == 0u && g_sp_hi == 0u) {
    return 0u;
  }
  var mask = 0u;
  if (g_num_nodes <= 64u) {
    var rem_lo = g_pend_lo;
    while (rem_lo != 0u) {
      let nid = countTrailingZeros(rem_lo);
      rem_lo = rem_lo & (rem_lo - 1u);
      mask = mask | read_dig_pa(nid);
    }
    var rem_hi = g_pend_hi;
    while (rem_hi != 0u) {
      let nid = 32u + countTrailingZeros(rem_hi);
      rem_hi = rem_hi & (rem_hi - 1u);
      mask = mask | read_dig_pa(nid);
    }
  } else {
    for (var nid = 0u; nid < g_num_nodes; nid = nid + 1u) {
      mask = mask | read_dig_pa(nid);
    }
  }
  return mask;
}

// ===================== 4-BIT ANALOG SEQUENTIAL ENGINE ======================

fn schedule_ana(nid: u32, due_tick: u32, prio: u32, mask: u32) {
  if (mask == 0u) {
    return;
  }
  let due = due_tick & 15u;
  let nm = ~mask;
  let pa_i = ana_pa_idx(nid);
  state[pa_i] = state[pa_i] | mask;
  let mb = ana_meta_base(nid);
  state[(mb + 0u) * 32u + g_sub] = (state[(mb + 0u) * 32u + g_sub] & nm) | select(0u, mask, (due & 1u) != 0u);
  state[(mb + 1u) * 32u + g_sub] = (state[(mb + 1u) * 32u + g_sub] & nm) | select(0u, mask, (due & 2u) != 0u);
  state[(mb + 2u) * 32u + g_sub] = (state[(mb + 2u) * 32u + g_sub] & nm) | select(0u, mask, (due & 4u) != 0u);
  state[(mb + 3u) * 32u + g_sub] = (state[(mb + 3u) * 32u + g_sub] & nm) | select(0u, mask, (due & 8u) != 0u);
  state[(mb + 4u) * 32u + g_sub] = (state[(mb + 4u) * 32u + g_sub] & nm) | select(0u, mask, (prio & 1u) != 0u);
  state[(mb + 5u) * 32u + g_sub] = (state[(mb + 5u) * 32u + g_sub] & nm) | select(0u, mask, (prio & 2u) != 0u);
  mark_slot_prio(due, prio);
  mark_pend_node(nid);
}

fn notify_fanout_ana(src: u32, changed: u32, boundary: bool, cur_tick: u32) {
  let f_start = nodes[src * 8u + 6u];
  let f_len = nodes[src * 8u + 7u];
  for (var fi = 0u; fi < f_len; fi = fi + 1u) {
    let dst = fanouts[f_start + fi];
    let w0 = nodes[dst * 8u];
    let kind = w0 & 15u;
    let rear_const = (w0 >> 8u) & 15u;
    let side_const = (w0 >> 12u) & 15u;
    let prioritize = ((w0 >> 16u) & 1u) != 0u;
    let r_start = nodes[dst * 8u + 2u];
    let r_len = nodes[dst * 8u + 3u];
    let s_start = nodes[dst * 8u + 4u];
    let s_len = nodes[dst * 8u + 5u];
    let pend_any = state[ana_pa_idx(dst)];

    if (kind == KIND_REPEATER) {
      let eligible = changed & (~pend_any);
      if (eligible == 0u) { continue; }
      let locked = bit_u4_nonzero(eval_edges_ana(side_const, s_start, s_len));
      let inp = bit_u4_nonzero(eval_edges_ana(rear_const, r_start, r_len));
      let cur = bit_u4_nonzero(read_ana(dst));
      let want = eligible & (~locked) & (cur ^ inp);
      if (want == 0u) { continue; }
      let dm = get_repeater_delays(dst);
      let d_adj = select(0u, 1u, boundary);
      for (var d = 0u; d < 4u; d = d + 1u) {
        let m = want & dm[d];
        if (m != 0u) {
          let delay = (d + 1u) * 2u - d_adj;
          if (prioritize) {
            schedule_ana(dst, cur_tick + delay, PRIO_EXTREMELY_HIGH, m);
          } else {
            let off_m = m & cur;
            let on_m = m & (~cur);
            if (off_m != 0u) {
              schedule_ana(dst, cur_tick + delay, PRIO_VERY_HIGH, off_m);
            }
            if (on_m != 0u) {
              schedule_ana(dst, cur_tick + delay, PRIO_HIGH, on_m);
            }
          }
        }
      }
    } else if (kind == KIND_TORCH) {
      let eligible = changed & (~pend_any);
      if (eligible == 0u) { continue; }
      let powered = bit_u4_nonzero(eval_edges_ana(rear_const, r_start, r_len));
      let cur_lit = bit_u4_nonzero(read_ana(dst));
      let want = eligible & (~(cur_lit ^ powered));
      if (want != 0u) {
        let delay = select(2u, 1u, boundary);
        schedule_ana(dst, cur_tick + delay, PRIO_NORMAL, want);
      }
    } else if (kind == KIND_COMPARATOR) {
      let eligible = changed & (~pend_any);
      if (eligible == 0u) { continue; }
      let sub_mask = get_comparator_sub_mask(dst);
      let rear = eval_cmp_rear_ana(dst, rear_const, r_start, r_len);
      let side = eval_edges_ana(side_const, s_start, s_len);
      let cmp_out = bit_u4_compare(rear, side);
      let sub_out = bit_u4_sub(rear, side);
      let desired = bit_u4_select(sub_mask, sub_out, cmp_out);
      let want = eligible & bit_u4_ne(read_ana(dst), desired);
      if (want != 0u) {
        let delay = select(2u, 1u, boundary);
        let prio = select(PRIO_NORMAL, PRIO_HIGH, prioritize);
        schedule_ana(dst, cur_tick + delay, prio, want);
      }
    } else if (kind == KIND_LAMP) {
      let sig = bit_u4_nonzero(eval_edges_ana(rear_const, r_start, r_len));
      let cur_lit = bit_u4_nonzero(read_ana(dst));
      let turn_on = changed & (~cur_lit) & sig;
      if (turn_on != 0u) {
        write_ana(dst, bit_u4_from_bool(cur_lit | turn_on));
      }
      let turn_off = changed & cur_lit & (~sig) & (~pend_any);
      if (turn_off != 0u) {
        let delay = select(4u, 3u, boundary);
        schedule_ana(dst, cur_tick + delay, PRIO_NORMAL, turn_off);
      }
    }
  }
}

fn fire_node_ana(nid: u32, fire: u32, cur_tick: u32) {
  let w0 = nodes[nid * 8u];
  let kind = w0 & 15u;
  let rear_const = (w0 >> 8u) & 15u;
  let side_const = (w0 >> 12u) & 15u;
  let r_start = nodes[nid * 8u + 2u];
  let r_len = nodes[nid * 8u + 3u];
  let s_start = nodes[nid * 8u + 4u];
  let s_len = nodes[nid * 8u + 5u];

  if (kind == KIND_REPEATER) {
    let locked = bit_u4_nonzero(eval_edges_ana(side_const, s_start, s_len));
    let act_mask = fire & (~locked);
    if (act_mask == 0u) { return; }
    let inp = bit_u4_nonzero(eval_edges_ana(rear_const, r_start, r_len));
    let cur = bit_u4_nonzero(read_ana(nid));
    let turn_off = act_mask & cur & (~inp);
    let turn_on = act_mask & (~cur);
    let changed = turn_off | turn_on;
    if (changed != 0u) {
      let next_v = (cur & (~turn_off)) | turn_on;
      write_ana(nid, bit_u4_from_bool(next_v));
      notify_fanout_ana(nid, changed, false, cur_tick);
    }
    let stretch = turn_on & (~inp);
    if (stretch != 0u) {
      let dm = get_repeater_delays(nid);
      for (var d = 0u; d < 4u; d = d + 1u) {
        let m = stretch & dm[d];
        if (m != 0u) {
          schedule_ana(nid, cur_tick + (d + 1u) * 2u, PRIO_VERY_HIGH, m);
        }
      }
    }
  } else if (kind == KIND_TORCH) {
    let powered = bit_u4_nonzero(eval_edges_ana(rear_const, r_start, r_len));
    let cur_lit = bit_u4_nonzero(read_ana(nid));
    let flip = fire & (~(cur_lit ^ powered));
    if (flip != 0u) {
      write_ana(nid, bit_u4_from_bool(cur_lit ^ flip));
      notify_fanout_ana(nid, flip, false, cur_tick);
    }
  } else if (kind == KIND_COMPARATOR) {
    let sub_mask = get_comparator_sub_mask(nid);
    let rear = eval_cmp_rear_ana(nid, rear_const, r_start, r_len);
    let side = eval_edges_ana(side_const, s_start, s_len);
    let cmp_out = bit_u4_compare(rear, side);
    let sub_out = bit_u4_sub(rear, side);
    let desired = bit_u4_select(sub_mask, sub_out, cmp_out);
    let cur = read_ana(nid);
    let diff = bit_u4_ne(cur, desired) & fire;
    if (diff != 0u) {
      let next_v = bit_u4_select(fire, desired, cur);
      write_ana(nid, next_v);
      notify_fanout_ana(nid, diff, false, cur_tick);
    }
  } else if (kind == KIND_LAMP) {
    let sig = bit_u4_nonzero(eval_edges_ana(rear_const, r_start, r_len));
    let cur_lit = bit_u4_nonzero(read_ana(nid));
    let turn_off = fire & cur_lit & (~sig);
    if (turn_off != 0u) {
      write_ana(nid, bit_u4_from_bool(cur_lit & (~turn_off)));
    }
  }
}

fn check_and_fire_ana(
  nid: u32,
  cur_tick: u32,
  s0_one: bool,
  s1_one: bool,
  s2_one: bool,
  s3_one: bool,
  p0_one: bool,
  p1_one: bool,
) -> u32 {
  let pa_i = ana_pa_idx(nid);
  let pa = state[pa_i];
  if (pa == 0u) {
    return 0u;
  }
  let mb = ana_meta_base(nid);
  let ps0 = state[(mb + 0u) * 32u + g_sub];
  let ps1 = state[(mb + 1u) * 32u + g_sub];
  let ps2 = state[(mb + 2u) * 32u + g_sub];
  let ps3 = state[(mb + 3u) * 32u + g_sub];
  let pp0 = state[(mb + 4u) * 32u + g_sub];
  let pp1 = state[(mb + 5u) * 32u + g_sub];

  let ms0 = select(~ps0, ps0, s0_one);
  let ms1 = select(~ps1, ps1, s1_one);
  let ms2 = select(~ps2, ps2, s2_one);
  let ms3 = select(~ps3, ps3, s3_one);
  let mp0 = select(~pp0, pp0, p0_one);
  let mp1 = select(~pp1, pp1, p1_one);
  let fire = pa & ms0 & ms1 & ms2 & ms3 & mp0 & mp1;
  if (fire != 0u) {
    let new_pa = pa & (~fire);
    state[pa_i] = new_pa;
    if (new_pa == 0u) {
      clear_pend_node(nid);
    }
    fire_node_ana(nid, fire, cur_tick);
  }
  return fire;
}

fn step_ana(cur_tick: u32) -> u32 {
  let cur_slot = cur_tick & 15u;
  let nibble = get_slot_nibble(cur_slot);
  if (nibble == 0u) {
    return 0u;
  }
  clear_slot_prios(cur_slot);
  var active_lanes = 0u;
  let s0_one = (cur_slot & 1u) != 0u;
  let s1_one = (cur_slot & 2u) != 0u;
  let s2_one = (cur_slot & 4u) != 0u;
  let s3_one = (cur_slot & 8u) != 0u;

  for (var prio = 0u; prio < 4u; prio = prio + 1u) {
    if ((nibble & (1u << prio)) == 0u) {
      continue;
    }
    let p0_one = (prio & 1u) != 0u;
    let p1_one = (prio & 2u) != 0u;

    if (g_num_nodes <= 64u) {
      var rem_lo = g_pend_lo;
      while (rem_lo != 0u) {
        let nid = countTrailingZeros(rem_lo);
        rem_lo = rem_lo & (rem_lo - 1u);
        active_lanes = active_lanes | check_and_fire_ana(nid, cur_tick, s0_one, s1_one, s2_one, s3_one, p0_one, p1_one);
      }
      var rem_hi = g_pend_hi;
      while (rem_hi != 0u) {
        let nid = 32u + countTrailingZeros(rem_hi);
        rem_hi = rem_hi & (rem_hi - 1u);
        active_lanes = active_lanes | check_and_fire_ana(nid, cur_tick, s0_one, s1_one, s2_one, s3_one, p0_one, p1_one);
      }
    } else {
      for (var nid = 0u; nid < g_num_nodes; nid = nid + 1u) {
        active_lanes = active_lanes | check_and_fire_ana(nid, cur_tick, s0_one, s1_one, s2_one, s3_one, p0_one, p1_one);
      }
    }
  }
  return active_lanes;
}

fn init_state_ana() {
  g_sp_lo = 0u;
  g_sp_hi = 0u;
  g_pend_lo = 0u;
  g_pend_hi = 0u;
  for (var nid = 0u; nid < g_num_nodes; nid = nid + 1u) {
    let w0 = nodes[nid * 8u];
    let init_out = (w0 >> 4u) & 15u;
    write_ana(nid, bit_u4_splat(init_out));
    state[ana_pa_idx(nid)] = 0u;
  }
}

fn set_input_ana(lever_nid: u32, new_mask: u32, cur_tick: u32) {
  let old = bit_u4_nonzero(read_ana(lever_nid));
  let changed = old ^ new_mask;
  if (changed != 0u) {
    write_ana(lever_nid, bit_u4_from_bool(new_mask));
    notify_fanout_ana(lever_nid, changed, true, cur_tick);
  }
}

fn pending_lanes_ana() -> u32 {
  if (g_sp_lo == 0u && g_sp_hi == 0u) {
    return 0u;
  }
  var mask = 0u;
  if (g_num_nodes <= 64u) {
    var rem_lo = g_pend_lo;
    while (rem_lo != 0u) {
      let nid = countTrailingZeros(rem_lo);
      rem_lo = rem_lo & (rem_lo - 1u);
      mask = mask | state[ana_pa_idx(nid)];
    }
    var rem_hi = g_pend_hi;
    while (rem_hi != 0u) {
      let nid = 32u + countTrailingZeros(rem_hi);
      rem_hi = rem_hi & (rem_hi - 1u);
      mask = mask | state[ana_pa_idx(nid)];
    }
  } else {
    for (var nid = 0u; nid < g_num_nodes; nid = nid + 1u) {
      mask = mask | state[ana_pa_idx(nid)];
    }
  }
  return mask;
}

// =========================== COMPUTE ENTRY POINTS ==========================

@compute @workgroup_size(64)
fn comb_digital_main(@builtin(global_invocation_id) gid: vec3<u32>) {
  let tid = gid.x;
  let nw = params.p0.x;
  if (tid >= nw) { return; }
  let num_ops = params.p0.y;
  let num_inputs = params.p0.z;
  let num_outputs = params.p0.w;
  let total_slots = params.p1.y;
  let tile_slot_base = (tid >> 5u) * total_slots;
  let sub = tid & 31u;

  state[(tile_slot_base + 0u) * 32u + sub] = 0u;
  state[(tile_slot_base + 1u) * 32u + sub] = 0xffffffffu;
  for (var i = 0u; i < num_inputs; i = i + 1u) {
    state[(tile_slot_base + 2u + i) * 32u + sub] = variants[i * nw + tid];
  }

  let base = 2u + num_inputs;
  for (var i = 0u; i < num_ops; i = i + 1u) {
    let op = nodes[i * 3u];
    let a = nodes[i * 3u + 1u];
    let b = nodes[i * 3u + 2u];
    let va = state[(tile_slot_base + a) * 32u + sub];
    var res = 0u;
    if (op == 0u) {
      let vb = state[(tile_slot_base + b) * 32u + sub];
      res = va | vb;
    } else if (op == 1u) {
      let vb = state[(tile_slot_base + b) * 32u + sub];
      res = va & (~vb);
    } else if (op == 2u) {
      res = ~va;
    } else {
      res = va;
    }
    state[(tile_slot_base + base + i) * 32u + sub] = res;
  }

  for (var o = 0u; o < num_outputs; o = o + 1u) {
    let slot = schedule[o];
    outputs[o * nw + tid] = state[(tile_slot_base + slot) * 32u + sub];
  }
}

@compute @workgroup_size(64)
fn comb_analog_main(@builtin(global_invocation_id) gid: vec3<u32>) {
  let tid = gid.x;
  let nw = params.p0.x;
  if (tid >= nw) { return; }
  g_tid = tid;
  g_nw = nw;
  g_num_nodes = params.p0.y;
  g_tile_ana_base = (tid >> 5u) * g_num_nodes * ANA_STRIDE;
  g_sub = tid & 31u;
  let num_inputs = params.p0.z;
  let num_outputs = params.p0.w;
  let return_analog = params.p1.x;

  for (var nid = 0u; nid < g_num_nodes; nid = nid + 1u) {
    let w0 = nodes[nid * 8u];
    if ((w0 & 15u) == KIND_LEVER) {
      let init_out = (w0 >> 4u) & 15u;
      write_ana(nid, bit_u4_splat(init_out));
    }
  }
  for (var i = 0u; i < num_inputs; i = i + 1u) {
    let lever_nid = schedule[i];
    write_ana(lever_nid, bit_u4_from_bool(variants[i * nw + tid]));
  }

  for (var k = 0u; k < g_num_nodes; k = k + 1u) {
    let nid = fanouts[k];
    let w0 = nodes[nid * 8u];
    let kind = w0 & 15u;
    if (kind == KIND_LEVER) { continue; }
    let rear_const = (w0 >> 8u) & 15u;
    let side_const = (w0 >> 12u) & 15u;
    let r_start = nodes[nid * 8u + 2u];
    let r_len = nodes[nid * 8u + 3u];
    let s_start = nodes[nid * 8u + 4u];
    let s_len = nodes[nid * 8u + 5u];

    var v = vec4<u32>(0u, 0u, 0u, 0u);
    if (kind == KIND_REPEATER || kind == KIND_LAMP) {
      let r = eval_edges_ana(rear_const, r_start, r_len);
      v = bit_u4_from_bool(bit_u4_nonzero(r));
    } else if (kind == KIND_TORCH) {
      let r = eval_edges_ana(rear_const, r_start, r_len);
      v = bit_u4_from_bool(~bit_u4_nonzero(r));
    } else if (kind == KIND_COMPARATOR) {
      let rear = eval_cmp_rear_ana(nid, rear_const, r_start, r_len);
      let side = eval_edges_ana(side_const, s_start, s_len);
      let sub = ((w0 >> 17u) & 1u) != 0u;
      if (sub) {
        v = bit_u4_sub(rear, side);
      } else {
        v = bit_u4_compare(rear, side);
      }
    }
    write_ana(nid, v);
  }

  for (var o = 0u; o < num_outputs; o = o + 1u) {
    let out_nid = schedule[num_inputs + o];
    let val = read_ana(out_nid);
    if (return_analog != 0u) {
      let idx = (o * nw + tid) * 4u;
      outputs[idx + 0u] = val.x;
      outputs[idx + 1u] = val.y;
      outputs[idx + 2u] = val.z;
      outputs[idx + 3u] = val.w;
    } else {
      outputs[o * nw + tid] = bit_u4_nonzero(val);
    }
  }
}

@compute @workgroup_size(64)
fn seq_digital_main(@builtin(global_invocation_id) gid: vec3<u32>) {
  let tid = gid.x;
  let nw = params.p0.x;
  if (tid >= nw) { return; }
  g_tid = tid;
  g_nw = nw;
  g_num_nodes = params.p0.y;
  g_tile_dig_base = (tid >> 5u) * g_num_nodes * DIG_STRIDE;
  g_sub = tid & 31u;

  let num_ticks = params.p0.z;
  let num_events = params.p0.w;
  let num_sample = params.p1.x;
  let trace_mode = params.p1.y;
  let sample_off = num_events * 3u;

  init_state_dig();

  var ev = 0u;
  for (var t = 0u; t < num_ticks; t = t + 1u) {
    while (ev < num_events && schedule[ev * 3u] == t) {
      let lever_nid = schedule[ev * 3u + 1u];
      let mask = schedule[ev * 3u + 2u];
      set_input_dig(lever_nid, mask, t);
      ev = ev + 1u;
    }
    if (trace_mode == 0u && ev >= num_events && g_sp_lo == 0u && g_sp_hi == 0u) {
      break;
    }
    let _act = step_dig(t);
    if (trace_mode != 0u) {
      for (var s = 0u; s < num_sample; s = s + 1u) {
        let onid = schedule[sample_off + s];
        outputs[(t * num_sample + s) * nw + tid] = read_dig(onid);
      }
    }
  }

  if (trace_mode == 0u) {
    for (var s = 0u; s < num_sample; s = s + 1u) {
      let onid = schedule[sample_off + s];
      outputs[s * nw + tid] = read_dig(onid);
    }
  }
}

@compute @workgroup_size(64)
fn seq_analog_main(@builtin(global_invocation_id) gid: vec3<u32>) {
  let tid = gid.x;
  let nw = params.p0.x;
  if (tid >= nw) { return; }
  g_tid = tid;
  g_nw = nw;
  g_num_nodes = params.p0.y;
  g_tile_ana_base = (tid >> 5u) * g_num_nodes * ANA_STRIDE;
  g_sub = tid & 31u;

  let num_ticks = params.p0.z;
  let num_events = params.p0.w;
  let num_sample = params.p1.x;
  let trace_mode = params.p1.y;
  let return_analog = params.p1.z;
  let sample_off = num_events * 3u;

  init_state_ana();

  var ev = 0u;
  for (var t = 0u; t < num_ticks; t = t + 1u) {
    while (ev < num_events && schedule[ev * 3u] == t) {
      let lever_nid = schedule[ev * 3u + 1u];
      let mask = schedule[ev * 3u + 2u];
      set_input_ana(lever_nid, mask, t);
      ev = ev + 1u;
    }
    if (trace_mode == 0u && ev >= num_events && g_sp_lo == 0u && g_sp_hi == 0u) {
      break;
    }
    let _act = step_ana(t);
    if (trace_mode != 0u) {
      for (var s = 0u; s < num_sample; s = s + 1u) {
        let onid = schedule[sample_off + s];
        let val = read_ana(onid);
        if (return_analog != 0u) {
          let idx = ((t * num_sample + s) * nw + tid) * 4u;
          outputs[idx + 0u] = val.x;
          outputs[idx + 1u] = val.y;
          outputs[idx + 2u] = val.z;
          outputs[idx + 3u] = val.w;
        } else {
          outputs[(t * num_sample + s) * nw + tid] = bit_u4_nonzero(val);
        }
      }
    }
  }

  if (trace_mode == 0u) {
    for (var s = 0u; s < num_sample; s = s + 1u) {
      let onid = schedule[sample_off + s];
      let val = read_ana(onid);
      if (return_analog != 0u) {
        let idx = (s * nw + tid) * 4u;
        outputs[idx + 0u] = val.x;
        outputs[idx + 1u] = val.y;
        outputs[idx + 2u] = val.z;
        outputs[idx + 3u] = val.w;
      } else {
        outputs[s * nw + tid] = bit_u4_nonzero(val);
      }
    }
  }
}

@compute @workgroup_size(64)
fn seq_ga_score_digital_main(@builtin(global_invocation_id) gid: vec3<u32>) {
  let tid = gid.x;
  let nw = params.p0.x;
  if (tid >= nw) { return; }
  g_tid = tid;
  g_nw = nw;
  g_num_nodes = params.p0.y;
  g_tile_dig_base = (tid >> 5u) * g_num_nodes * DIG_STRIDE;
  g_sub = tid & 31u;

  let num_scenarios = params.p1.w;
  var passed_cnt: array<u32, 32>;
  var settle_sum: array<u32, 32>;
  var last_active: array<u32, 32>;
  for (var l = 0u; l < 32u; l = l + 1u) {
    passed_cnt[l] = 0u;
    settle_sum[l] = 0u;
  }
  var sim_ticks_sum = 0u;
  var cur = 0u;

  for (var s = 0u; s < num_scenarios; s = s + 1u) {
    init_state_dig();
    for (var l = 0u; l < 32u; l = l + 1u) {
      last_active[l] = 0u;
    }

    let n_in = schedule[cur + 0u];
    let settle_budget = schedule[cur + 1u];
    let require_settle = schedule[cur + 2u];
    let n_exp = schedule[cur + 3u];
    cur = cur + 4u;

    var elapsed = 0u;
    for (var i = 0u; i < n_in; i = i + 1u) {
      let ev_tick = schedule[cur + 0u];
      let lever_nid = schedule[cur + 1u];
      let mask = schedule[cur + 2u];
      cur = cur + 3u;

      while (elapsed < ev_tick) {
        let act = step_dig(elapsed);
        elapsed = elapsed + 1u;
        var bits = act;
        while (bits != 0u) {
          let lane = countTrailingZeros(bits);
          last_active[lane] = elapsed;
          bits = bits & (bits - 1u);
        }
      }
      set_input_dig(lever_nid, mask, elapsed);
    }

    let settle_start = elapsed;
    var settle_steps = 0u;
    for (var st = 0u; st < settle_budget; st = st + 1u) {
      if (g_sp_lo == 0u && g_sp_hi == 0u) {
        break;
      }
      let act = step_dig(elapsed);
      elapsed = elapsed + 1u;
      settle_steps = settle_steps + 1u;
      var bits = act;
      while (bits != 0u) {
        let lane = countTrailingZeros(bits);
        last_active[lane] = elapsed;
        bits = bits & (bits - 1u);
      }
    }

    let still_pending = pending_lanes_dig();
    var remaining = 0xffffffffu;
    if (require_settle != 0u) {
      remaining = remaining & (~still_pending);
    }
    for (var e = 0u; e < n_exp; e = e + 1u) {
      let out_nid = schedule[cur + 0u];
      let exp_on = schedule[cur + 1u];
      cur = cur + 2u;
      let actual = read_dig(out_nid);
      let ok = select(~actual, actual, exp_on != 0u);
      remaining = remaining & ok;
    }

    let total_run = settle_start + settle_steps;
    let max_run = settle_start + settle_budget;
    sim_ticks_sum = sim_ticks_sum + total_run;

    for (var l = 0u; l < 32u; l = l + 1u) {
      let bit = 1u << l;
      if ((remaining & bit) != 0u) {
        passed_cnt[l] = passed_cnt[l] + 1u;
      }
      var lticks = total_run;
      if ((still_pending & bit) != 0u) {
        lticks = max_run;
      } else if (last_active[l] > 0u) {
        lticks = last_active[l];
      }
      settle_sum[l] = settle_sum[l] + lticks;
    }
  }

  let out_base = tid * 33u;
  for (var l = 0u; l < 32u; l = l + 1u) {
    outputs[out_base + l] = ((passed_cnt[l] & 0xfffu) << 20u) | (settle_sum[l] & 0xfffffu);
  }
  outputs[out_base + 32u] = sim_ticks_sum;
}

@compute @workgroup_size(64)
fn seq_ga_score_analog_main(@builtin(global_invocation_id) gid: vec3<u32>) {
  let tid = gid.x;
  let nw = params.p0.x;
  if (tid >= nw) { return; }
  g_tid = tid;
  g_nw = nw;
  g_num_nodes = params.p0.y;
  g_tile_ana_base = (tid >> 5u) * g_num_nodes * ANA_STRIDE;
  g_sub = tid & 31u;

  let num_scenarios = params.p1.w;
  var passed_cnt: array<u32, 32>;
  var settle_sum: array<u32, 32>;
  var last_active: array<u32, 32>;
  for (var l = 0u; l < 32u; l = l + 1u) {
    passed_cnt[l] = 0u;
    settle_sum[l] = 0u;
  }
  var sim_ticks_sum = 0u;
  var cur = 0u;

  for (var s = 0u; s < num_scenarios; s = s + 1u) {
    init_state_ana();
    for (var l = 0u; l < 32u; l = l + 1u) {
      last_active[l] = 0u;
    }

    let n_in = schedule[cur + 0u];
    let settle_budget = schedule[cur + 1u];
    let require_settle = schedule[cur + 2u];
    let n_exp = schedule[cur + 3u];
    cur = cur + 4u;

    var elapsed = 0u;
    for (var i = 0u; i < n_in; i = i + 1u) {
      let ev_tick = schedule[cur + 0u];
      let lever_nid = schedule[cur + 1u];
      let mask = schedule[cur + 2u];
      cur = cur + 3u;

      while (elapsed < ev_tick) {
        let act = step_ana(elapsed);
        elapsed = elapsed + 1u;
        var bits = act;
        while (bits != 0u) {
          let lane = countTrailingZeros(bits);
          last_active[lane] = elapsed;
          bits = bits & (bits - 1u);
        }
      }
      set_input_ana(lever_nid, mask, elapsed);
    }

    let settle_start = elapsed;
    var settle_steps = 0u;
    for (var st = 0u; st < settle_budget; st = st + 1u) {
      if (g_sp_lo == 0u && g_sp_hi == 0u) {
        break;
      }
      let act = step_ana(elapsed);
      elapsed = elapsed + 1u;
      settle_steps = settle_steps + 1u;
      var bits = act;
      while (bits != 0u) {
        let lane = countTrailingZeros(bits);
        last_active[lane] = elapsed;
        bits = bits & (bits - 1u);
      }
    }

    let still_pending = pending_lanes_ana();
    var remaining = 0xffffffffu;
    if (require_settle != 0u) {
      remaining = remaining & (~still_pending);
    }
    for (var e = 0u; e < n_exp; e = e + 1u) {
      let out_nid = schedule[cur + 0u];
      let exp_on = schedule[cur + 1u];
      cur = cur + 2u;
      let actual = bit_u4_nonzero(read_ana(out_nid));
      let ok = select(~actual, actual, exp_on != 0u);
      remaining = remaining & ok;
    }

    let total_run = settle_start + settle_steps;
    let max_run = settle_start + settle_budget;
    sim_ticks_sum = sim_ticks_sum + total_run;

    for (var l = 0u; l < 32u; l = l + 1u) {
      let bit = 1u << l;
      if ((remaining & bit) != 0u) {
        passed_cnt[l] = passed_cnt[l] + 1u;
      }
      var lticks = total_run;
      if ((still_pending & bit) != 0u) {
        lticks = max_run;
      } else if (last_active[l] > 0u) {
        lticks = last_active[l];
      }
      settle_sum[l] = settle_sum[l] + lticks;
    }
  }

  let out_base = tid * 33u;
  for (var l = 0u; l < 32u; l = l + 1u) {
    outputs[out_base + l] = ((passed_cnt[l] & 0xfffu) << 20u) | (settle_sum[l] & 0xfffffu);
  }
  outputs[out_base + 32u] = sim_ticks_sum;
}
