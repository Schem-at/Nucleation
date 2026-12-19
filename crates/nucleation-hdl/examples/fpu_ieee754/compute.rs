//! Compute-first floorplan for the binary32 microengine.
//! A mirrored register row closes the result loop between the two long units.
//! Control and ROM do not occupy track slots here.
use crate::{board, microcode::build_fpu_rom};
use nucleation_hdl::{
    hardware::Point,
    routing::{even_odd_bus_cross, BoardRouter, BusPitch},
    AutoBoardPlanner, HdlError, PlanObjective, Tile,
};
type Result<T> = std::result::Result<T, HdlError>;
fn compute_macro(n: &str) -> bool {
    matches!(
        n,
        "rf" | "rhs_mux"
            | "cca"
            | "cca_post"
            | "mul"
            | "shifter"
            | "bitwise"
            | "clz"
            | "inp"
            | "y_reg"
    )
}

pub fn plan(layer: &str, path: Option<&str>, panel: Option<&str>, smoke: bool) -> Result<()> {
    let net = board::fpu_netlist(&build_fpu_rom(), PlanObjective::Compact)?;
    let (compute, control, links) = net.split_layers(|m| compute_macro(&m.name))?;
    println!(
        "compute {} macros, {} nets; control {} macros, {} nets; {} cut nets",
        compute.macros().len(),
        compute.buses().len(),
        control.macros().len(),
        control.buses().len(),
        links.len()
    );
    if layer != "--compute" {
        if panel.is_some() || smoke {
            return Err(HdlError::Layout("panel and smoke require --compute".into()));
        }
        let board = if layer == "--control" {
            control
        } else {
            compute
        }
        .solve()?;
        println!("{}", board.report.summary());
        if let Some(file) = path {
            board::export_schem(&board, file).map_err(HdlError::Layout)?;
        }
        return Ok(());
    }
    let r = folded(&compute)?;
    let issues = r.check_crosstalk();
    let t = r.into_tile();
    let (l, h) = t.build.bounds();
    let dims = (h.0 - l.0 + 1, h.1 - l.1 + 1, h.2 - l.2 + 1);
    println!(
        "compute {:?}..{:?}, dims {dims:?}, area {}, blocks {}, DRC {}",
        l,
        h,
        dims.0 * dims.2,
        t.build.cells.len(),
        issues.len()
    );
    for i in issues.iter().take(6) {
        println!("{}", i.message);
    }
    if !issues.is_empty() {
        return Err(HdlError::Layout("compute DRC".into()));
    }
    if let Some(file) = path {
        board::export_tile(&t, file).map_err(HdlError::Layout)?;
    }
    if let Some(file) = panel {
        let mut pins = std::collections::BTreeMap::new();
        for (name, points) in t.inputs.iter().chain(&t.outputs) {
            if name.starts_with("rf.")
                || name.starts_with("inp.")
                || MODES.iter().any(|(k, _)| *k == name)
            {
                pins.insert(
                    name,
                    points
                        .iter()
                        .map(|&(x, y, z)| [x - l.0, y - l.1, z - l.2])
                        .collect::<Vec<_>>(),
                );
            }
        }
        let modes = MODES
            .iter()
            .map(|(k, m)| format!("[{k:?},{m:?}]"))
            .collect::<Vec<_>>()
            .join(",");
        let program = include_str!("compute.js")
            .replace("__PINS__", &format!("{pins:?}"))
            .replace("__MODES__", &format!("[{modes}]"));
        std::fs::write(file, program).map_err(|e| HdlError::Layout(e.to_string()))?;
    }
    if smoke {
        #[cfg(feature = "mc-tick")]
        verify(&t)?;
        #[cfg(not(feature = "mc-tick"))]
        panic!("--smoke needs mc-tick");
    }
    Ok(())
}

// Join two pre-existing dust contacts with isolated endpoints.
fn link(r: &mut BoardRouter, label: &str, a: Point, b: Point) -> Result<()> {
    let end = (b.0 + (a.0 - b.0).signum(), b.1, b.2 + (a.2 - b.2).signum());
    r.path(label, &[a, end], true, true)?;
    Ok(())
}
fn folded(compute: &AutoBoardPlanner) -> Result<BoardRouter> {
    let mut r = BoardRouter::new();
    let parts = compute
        .macros()
        .iter()
        .map(|m| {
            let rev = matches!(m.name.as_str(), "rf" | "rhs_mux");
            (
                m.name.as_str(),
                m.clone().mirror_x(rev).mirror_z(rev).physical_tile(),
            )
        })
        .collect::<std::collections::BTreeMap<_, _>>();
    // The RF wraps back toward the dual operand spine. The wide units
    // define the minimum return column. Leave room for isolating diodes.
    let a = -13;
    let b = a - 13;
    let mul = &parts["mul"];
    let wb = mul
        .build
        .bounds()
        .1
         .0
        .max(parts["shifter"].build.bounds().1 .0)
        + 3;
    let result_x = wb - 3 - parts["y_reg"].build.bounds().1 .0;
    let rf_x = result_x - 3 - parts["rf"].build.bounds().1 .0;
    r.place("mul", mul, (0, 0, 0))?;
    let slot = AutoBoardPlanner::fit_east_return(mul, &parts["inp"], "y", wb, -21)
        .ok_or_else(|| HdlError::Layout("no MMIO slot against multiplier".into()))?;
    r.place("inp", &parts["inp"], slot)?;
    r.place("rf", &parts["rf"], (rf_x, 0, -21))?;
    let mux_z = r.tile.outputs["rf.q1"][0].2 - parts["rhs_mux"].inputs["a"][0].2;
    r.place("rhs_mux", &parts["rhs_mux"], (18, 0, mux_z))?;
    r.place("y_reg", &parts["y_reg"], (result_x, 0, -33))?;
    r.place("cca", &parts["cca"], (13, 0, -45))?;
    let out = r.tile.outputs["cca.y"][0];
    let post = parts["cca_post"].inputs["y_in"][0];
    r.place(
        "cca_post",
        &parts["cca_post"],
        (out.0 + 5 - post.0, 0, out.2 - post.2),
    )?;
    // Preserve the first tap beyond the second bridge. Pull the following
    // single-input rows in until their actual occupied profiles touch.
    r.place("bitwise", &parts["bitwise"], (6, 0, -69))?;
    for name in ["clz", "shifter"] {
        let origin = AutoBoardPlanner::fit_north(&r.tile, &parts[name], 0, -71);
        r.place(name, &parts[name], origin)?;
    }
    let escape = r.tile.inputs["shifter.shamt"][0].2 - 3;
    println!(
        "MMIO origin {slot:?}, CLZ z={}, shift z={}, collector x={wb}",
        r.tile.inputs["clz.a"][0].2, r.tile.inputs["shifter.a"][0].2
    );
    // Westbound B launch crosses A once. Two eastbound B taps cross A
    // going north. The last B tap wraps around the end of the A spine.
    for (idx, (z, sx, sz)) in [(-15, -1, 1), (-37, 1, -1), (-60, 1, -1)]
        .into_iter()
        .enumerate()
    {
        let mut cross = BoardRouter::new();
        even_odd_bus_cross(&mut cross, "a", "b", 0, 0, 0, 32, BusPitch::Packed2)?;
        r.place(
            &format!("bridge{idx}"),
            &BoardRouter::mirror(cross.into_tile(), sx, sz),
            (a, 0, z),
        )?;
    }
    for i in 0..33 {
        let name = &format!("post{i}");
        r.path(
            name,
            &[
                r.tile.outputs["cca.y"][i],
                r.tile.inputs["cca_post.y_in"][i],
            ],
            true,
            true,
        )?;
    }
    for i in 0..32 {
        let y = 2 * i as i32;
        let p = |x, z| (x, y, z);
        let input = |name: &str| r.tile.inputs[name][i];
        let output = |name: &str| r.tile.outputs[name][i];
        let (reg, mux, acc, bit, ma, mb, shift, clz, yr) = (
            input("rf.data"),
            input("rhs_mux.a"),
            input("cca.a"),
            input("bitwise.a"),
            input("mul.a"),
            input("mul.b"),
            input("shifter.a"),
            input("clz.a"),
            input("y_reg.d"),
        );
        let (q0, q1, rhs) = (output("rf.q0"), output("rf.q1"), output("rhs_mux.y"));
        let (accb, bitb) = (input("cca.b"), input("bitwise.b"));
        let al = &format!("operandA{i}");
        let bl = &format!("operandB{i}");
        let wl = &format!("return{i}");
        r.path(&format!("rs2{i}"), &[q1, mux], true, true)?;
        r.path_with_taps(
            al,
            &[q0, p(a, -29)],
            true,
            false,
            14,
            &[p(q0.0 - 4, q0.2)],
            None,
        )?;
        r.path(al, &[p(q0.0 - 4, q0.2), p(q0.0 - 4, yr.2), yr], true, true)?;
        link(&mut r, al, p(a, -29), p(a, -20))?;
        link(&mut r, al, p(a, -29), p(a, -32))?;
        r.path(al, &[p(a, -8), p(a, ma.2), ma], true, true)?;
        r.path_with_taps(
            al,
            &[p(a, -44), p(a, -54)],
            true,
            true,
            14,
            &[p(a, -46)],
            None,
        )?;
        r.path(al, &[p(a, -46), p(-5, -46), p(-5, acc.2), acc], true, true)?;
        r.path_with_taps(
            al,
            &[p(a, -67), p(a, shift.2), shift],
            true,
            true,
            14,
            &[p(a, -69), p(a, clz.2)],
            None,
        )?;
        r.path(al, &[p(a, -69), bit], true, true)?;
        r.path(al, &[p(a, clz.2), clz], true, true)?;
        link(&mut r, bl, rhs, p(a + 10, -15))?;
        r.path(bl, &[p(a - 11, -15), p(b, -15)], true, false)?;
        r.path(bl, &[p(b, -15), p(b, 0), mb], true, true)?;
        let end = if i < 5 { escape } else { -60 };
        let mut taps = vec![p(b, -37)];
        if i < 5 {
            taps.push(p(b, -60));
        }
        r.path_with_taps(bl, &[p(b, -15), p(b, end)], true, false, 14, &taps, None)?;
        for (z, dst) in [(-37, accb), (-60, bitb)] {
            link(&mut r, bl, p(b, z), p(a - 10, z))?;
            r.path(bl, &[p(a + 11, z), p(0, z), p(0, dst.2), dst], true, true)?;
        }
        if i < 5 {
            let dest = r.tile.inputs["shifter.shamt"][i];
            r.path(
                bl,
                &[p(b, end), p(dest.0 - 15, end), (dest.0, -4, end), dest],
                true,
                true,
            )?;
        }
        // Insert each producer into the shared lane through its own diode.
        let mut taps = Vec::new();
        for name in [
            "shifter.y",
            "bitwise.y",
            "cca_post.wb",
            "mul.y",
            "inp.y",
            "clz.clz",
        ] {
            let Some(&src) = r.tile.outputs[name].get(i) else {
                continue;
            };
            r.path(wl, &[src, p(wb - 1, src.2)], true, true)?;
            taps.push(src.2);
        }
        taps.sort_unstable();
        let first = taps[0];
        r.on_solid(p(wb, first), nucleation_hdl::pla::DUST)?;
        r.tile.build.labels.insert(p(wb, first), wl.clone());
        let last = *taps.last().unwrap();
        r.on_solid(p(wb, last), nucleation_hdl::pla::DUST)?;
        r.tile.build.labels.insert(p(wb, last), wl.clone());
        for (start, dir) in [(first, 1), (last, -1)] {
            let keep = taps
                .iter()
                .copied()
                .filter(|&z| z != start && (reg.2 - z) * dir > 0)
                .map(|z| p(wb, z))
                .collect::<Vec<_>>();
            r.path_with_taps(
                wl,
                &[p(wb, start), p(wb, reg.2 - dir)],
                true,
                true,
                14,
                &keep,
                None,
            )?;
        }
        r.on_solid(p(wb, reg.2), nucleation_hdl::pla::DUST)?;
        r.tile.build.labels.insert(p(wb, reg.2), wl.clone());
        r.path(wl, &[p(wb, reg.2), reg], true, true)?;
    }
    Ok(r)
}

#[cfg(feature = "mc-tick")]
fn verify(t: &Tile) -> Result<()> {
    use crate::run::{drive_bus, sample_bus};
    use nucleation_hdl::verify::{simulate, Sim};
    let s = &mut simulate(&t.build, 500).map_err(HdlError::Layout)?;
    s.sim.discard_recording();
    let set = |s: &mut Sim, name: &str, v: u32| drive_bus(s, t, name, v.into());
    let read = |s: &Sim, k: &str| {
        sample_bus(s, t.inputs.get(k).or_else(|| t.outputs.get(k)).unwrap()) as u32
    };
    let commit = |s: &mut Sim, target| {
        set(s, "rf.write_addr", target);
        set(s, "rf.enable", 1);
        s.run_gt(60);
        set(s, "rf.clk", 1);
        s.run_gt(60);
        set(s, "rf.clk", 0);
        set(s, "rf.enable", 0);
        s.run_gt(100);
    };
    let check = |s: &Sim, name: &str, v: u32| {
        let got = read(s, name);
        if got != v {
            panic!("{name} got {got:08x}, want {v:08x}")
        }
    };
    for (a, b) in [
        (0xc57a_1234u32, 0x32b5_678du32),
        (u32::MAX, 1),
        (0, 31),
        (0x8000_0001, 16),
        (0x5555_5555, 0xaaaa_aaaa),
    ] {
        for (slot, word) in [(0, a), (1, b)] {
            set(s, "inp.args.write_addr", slot);
            set(s, "inp.args.data", word);
            set(s, "inp.args.enable", 1);
            s.run_gt(16);
            set(s, "inp.args.clk", 1);
            s.run_gt(40);
            set(s, "inp.args.clk", 0);
            set(s, "inp.args.enable", 0);
            set(s, "inp.sel", slot);
            set(s, "inp.en", 1);
            s.run_gt(300);
            check(s, "inp.y", word);
            check(s, "rf.data", word);
            commit(s, slot + 1);
            set(s, "inp.en", 0);
        }
        set(s, "rf.read_addr0", 1);
        set(s, "rf.read_addr1", 2);
        s.run_gt(500);
        for k in [
            "rf.q0",
            "cca.a",
            "bitwise.a",
            "mul.a",
            "clz.a",
            "shifter.a",
            "y_reg.d",
        ] {
            check(s, k, a);
        }
        for k in [
            "rf.q1",
            "rhs_mux.a",
            "rhs_mux.y",
            "cca.b",
            "bitwise.b",
            "mul.b",
        ] {
            check(s, k, b);
        }
        check(s, "shifter.shamt", b & 31);
        for (op, expected) in [
            ("add", a.wrapping_add(b)),
            ("sub", a.wrapping_sub(b)),
            ("xor", a ^ b),
            ("sltu", u32::from(a < b)),
            ("and", a & b),
            ("or", a | b),
            ("mul", a.wrapping_mul(b)),
            ("sll", a.wrapping_shl(b)),
            ("srl", a.wrapping_shr(b)),
            ("sra", (a as i32).wrapping_shr(b) as u32),
            ("clz", a.leading_zeros()),
        ] {
            for &(key, modes) in MODES {
                set(s, key, u32::from(modes.contains(&op)));
            }
            s.run_gt(500);
            let v = read(s, "rf.data");
            assert_eq!(
                v, expected,
                "{a:08x} {op} {b:08x} got {v:08x} want {expected:08x}"
            );
            commit(s, 3);
            set(s, "rf.read_addr0", 3);
            set(s, "rf.read_addr1", 3);
            s.run_gt(80);
            check(s, "rf.q0", expected);
            check(s, "rf.q1", expected);
            set(s, "rf.read_addr0", 1);
            set(s, "rf.read_addr1", 2);
        }
        for &(k, _) in MODES {
            set(s, k, 0);
        }
        println!("11 operations passed for {a:08x} and {b:08x}");
    }
    Ok(())
}
const MODES: &[(&str, &[&str])] = &[
    ("cca.sub", &["sub", "sltu"]),
    ("cca.logic", &["xor"]),
    ("cca_post.en_cca_wb", &["add", "sub", "xor"]),
    ("cca_post.en_sltu", &["sltu"]),
    ("bitwise.and_en", &["and"]),
    ("bitwise.or_en", &["or"]),
    ("mul.en", &["mul"]),
    ("shifter.enable", &["sll", "srl", "sra"]),
    ("shifter.right", &["srl", "sra"]),
    ("shifter.arith", &["sra"]),
    ("clz.en", &["clz"]),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folded_compute_retains_the_datapath_and_cut_nets() {
        let planner = board::fpu_netlist(&build_fpu_rom(), PlanObjective::Compact).unwrap();
        let count = planner.buses().len();
        let (datapath, control, cut) = planner.split_layers(|m| compute_macro(&m.name)).unwrap();
        assert_eq!(
            count,
            datapath.buses().len() + control.buses().len() + cut.len()
        );
        assert_eq!(cut.len(), 30);
        assert!(cut
            .iter()
            .all(|b| compute_macro(&b.from_inst) != compute_macro(&b.to_inst)));
        let r = folded(&datapath).unwrap();
        assert!(r.check_crosstalk().is_empty());
        let t = &r.tile;
        // Every internally driven input must have had its lever replaced.
        for bus in datapath.buses() {
            let src = &t.outputs[&format!("{}.{}", bus.from_inst, bus.from_port)];
            let width = bus.slice_width.unwrap_or(src.len() - bus.src_offset);
            let dst = &t.inputs[&format!("{}.{}", bus.to_inst, bus.to_port)];
            for pin in &dst[bus.dst_offset..bus.dst_offset + width] {
                assert!(
                    t.build.cells[pin].starts_with("minecraft:repeater["),
                    "{}",
                    bus.name
                );
            }
        }
        let (lo, hi) = t.build.bounds();
        let area = (hi.0 - lo.0 + 1) * (hi.2 - lo.2 + 1);
        assert!(area * 2 <= 302 * 331);
        assert!(t.build.cells.len() < 300_000);
    }
}
