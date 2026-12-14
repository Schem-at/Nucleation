//! Exercise the display-side byte decoder and row buffer in redstone.
//! Drive a separate placed controller with the accepted CPU bus writes,
//! then take its actual lamp outputs to the physical memory tile.
use super::{row_bus, Logic, SCREEN};
use nucleation_hdl::{components::Component, verify::simulate, PortLayout};

fn controller(size: usize) -> Component {
    let mut l = Logic::new();
    let addr = l.c.input("addr", 8).unwrap();
    let data = l.c.input("data", 8).unwrap().try_into().unwrap();
    let mut ports = Vec::new();
    let bytes = size / 8;
    for i in 0..16 {
        let en = l.eq(&addr, SCREEN as usize + i);
        // Each last byte goes straight from the input to the write bus.
        // The standalone display has no readback port.
        let q = if i % bytes == bytes - 1 {
            data
        } else {
            let q = l.state(&format!("byte{i}"));
            let next = l.mux(en, q, data);
            l.c.next(&q, &next).unwrap();
            q
        };
        ports.push((en, q));
    }
    let (en, address, word) = row_bus(&mut l, &ports, data, size);
    l.c.output("strobe", &[en]).unwrap();
    l.c.output("row", &address).unwrap();
    l.c.output("line", &word).unwrap();
    l.c
}

/// Each clock edge represents one accepted write. Sample the controller
/// immediately before that edge, exactly when the frame RAM captures data.
pub fn replay_writes(writes: &[(u8, u8)], size: usize) -> Result<Vec<(u8, u64)>, String> {
    let mut layout = PortLayout::from([("clk".into(), (0, 0)), ("strobe".into(), (0, 1))]);
    for i in 0..8 {
        layout.insert(format!("addr[{i}]"), (1, i));
        layout.insert(format!("data[{i}]"), (2, i));
    }
    let bits = size.ilog2() as usize;
    for i in 0..bits {
        layout.insert(format!("row[{i}]"), (0, i as i32 + 2));
    }
    for i in 0..size as i32 {
        layout.insert(format!("line[{i}]"), (3 + i / 8, i % 8));
    }
    let c = controller(size);
    let chip = c.compile(&layout).map_err(|e| e.to_string())?;
    let (x, y, z) = chip.clock.as_ref().unwrap().lever;
    let mut sim = simulate(&chip.build, 10000)?;
    sim.sim.discard_recording();
    let lamps: Vec<_> = chip
        .outputs
        .iter()
        .map(|(name, _)| {
            let (_, y, z) = chip.probes[&chip.comp.vid(name, 1)];
            (y, z)
        })
        .collect();
    let mut transfers = Vec::new();
    let start = sim.sim.tick_count();
    for &(addr, data) in writes {
        let inputs = u16::from_le_bytes([addr, data]);
        for (i, &(_, (x, y, z))) in chip.levers.iter().enumerate() {
            if sim.powered(x, y, z).unwrap() != (inputs >> i & 1 != 0) {
                sim.use_block(x, y, z);
            }
        }
        if !sim.settle(3000) {
            return Err("controller inputs did not settle".into());
        }
        let read = |start: usize, len: usize| -> u64 {
            lamps[start..start + len]
                .iter()
                .rev()
                .fold(0, |value, &(y, z)| {
                    let lit = match sim.block(0, y, z) {
                        "minecraft:redstone_lamp[lit=true]" => 1,
                        "minecraft:redstone_lamp[lit=false]" => 0,
                        state => panic!("missing controller lamp at 0 {y} {z}: {state}"),
                    };
                    value * 2 + lit
                })
        };
        let enable = read(0, 1) != 0;
        assert_eq!(
            enable,
            addr >= SCREEN && (addr as usize + 1).is_multiple_of(size / 8)
        );
        if enable {
            transfers.push((read(1, bits) as u8, read(1 + bits, size)));
        }
        for _ in 0..2 {
            sim.use_block(x, y, z);
            if !sim.settle(3000) {
                return Err("controller clock did not settle".into());
            }
        }
    }
    println!(
        "Controller replay converted {} byte writes to {} transfers on {} blocks in {} game ticks",
        writes.len(),
        transfers.len(),
        chip.stats.blocks,
        sim.sim.tick_count() - start
    );
    Ok(transfers)
}

#[test]
fn routed_controller_keeps_partial_rows_and_samples_the_final_byte() -> Result<(), String> {
    // Stage both halves out of order. A non-display store must not
    // strobe the last row, even when its low address bits match.
    let writes = [
        (0xf8, 0x01),
        (0xf0, 0x80),
        (0xef, 0xff),
        (0xf7, 0x01),
        (0xff, 0x42),
        (0xf7, 0x80),
    ];
    assert_eq!(
        replay_writes(&writes, 64)?,
        [
            (0, 0x8000_0000_0000_0001),
            (1, 0x4200_0000_0000_0080),
            (2, 0x0100_0000_0000_0001),
        ]
    );
    assert_eq!(
        replay_writes(&writes, 32)?,
        [(1, 0x8000_0000), (3, 0x4200_0000), (5, 0x0100_0000)]
    );
    Ok(())
}
