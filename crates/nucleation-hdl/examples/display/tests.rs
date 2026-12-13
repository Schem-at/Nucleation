use super::*;
use nucleation_hdl::blif::{fold, parse_blif};

#[test]
fn shift_only_on_out_at_each_panel_height() {
    let rom = isa::WALK;
    let cpu = isa::blif(WIDTH, Some(&rom), false);
    for rows in 1..=8 {
        let panel = panel(rows);
        let parsed = parse_blif(&raster(&cpu, WIDTH, rows)).unwrap();
        let (nodes, mut values) = fold(&parsed).unwrap();
        assert_eq!(parsed.latches.len(), 11 + WIDTH * rows);
        assert_eq!(panel["pixel[7]"], (0, rows as i32 - 1));
        assert_eq!(panel[&format!("pixel[{}]", WIDTH * (rows - 1))], (7, 0));
        for (pc, &instruction) in rom.iter().enumerate() {
            for i in 0..3 {
                values.insert(format!("pc[{i}]"), ((pc >> i) & 1) as u8);
            }
            for i in 0..WIDTH {
                values.insert(format!("acc[{i}]"), (0x5a >> i) & 1);
            }
            for i in 0..rows * WIDTH {
                values.insert(format!("pixel[{i}]"), 1 - (i / WIDTH % 2) as u8);
            }
            for (name, (args, table, _)) in &nodes {
                let index = args
                    .iter()
                    .enumerate()
                    .fold(0, |n, (i, input)| n | (usize::from(values[input]) << i));
                values.insert(name.clone(), u8::from(table[index]));
            }
            let emit = isa::Op::decode(instruction) == isa::Op::Out;
            for (i, pixel) in parsed.latches[11..].iter().enumerate() {
                let expected = if !emit {
                    values[&pixel.output]
                } else if i < WIDTH {
                    values[&format!("acc[{i}]")]
                } else {
                    values[&format!("pixel[{}]", i - WIDTH)]
                };
                assert_eq!(
                    values[&pixel.input], expected,
                    "PC {pc}, rows {rows}, bit {i}"
                );
            }
        }
    }
}

#[cfg(feature = "mc-tick")]
#[test]
fn two_programs_drive_one_physical_panel() {
    let text = raster(&isa::blif(WIDTH, None, false), WIDTH, 8);
    let c = nucleation_hdl::compile_blif_with_layout(&text, "cpu8", &layout(8, true)).unwrap();
    assert_eq!(c.levers.len(), 64);
    assert_eq!(c.outputs.len(), 77);
    let fill = assembler::assemble(include_str!("../cpu8/programs/fill.asm")).unwrap();
    // Each simulation starts from the exact same unprogrammed block placement.
    assert_eq!(
        verify(&c, &isa::WALK, 8, 600).unwrap(),
        [128, 64, 32, 16, 8, 4, 2, 1]
    );
    assert_eq!(
        verify(&c, &fill, 8, 600).unwrap(),
        [255, 127, 63, 31, 15, 7, 3, 1]
    );
}

#[cfg(feature = "mc-tick")]
#[test]
fn constant_status_lamps_and_missing_lamps() {
    let idle = assembler::assemble("HALT").unwrap();
    let text = raster(&isa::blif(WIDTH, Some(&idle), false), WIDTH, 1);
    let mut c = nucleation_hdl::compile_blif_with_layout(&text, "cpu8", &panel(1)).unwrap();
    assert_eq!(verify(&c, &idle, 1, 600).unwrap(), [0]);
    let (y, z) = lamps(&c, 1).unwrap()[13];
    c.build.cells.remove(&(0, y, z));
    assert!(verify(&c, &idle, 1, 600)
        .unwrap_err()
        .contains("panel lamps"));
}
