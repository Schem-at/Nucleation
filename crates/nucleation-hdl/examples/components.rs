//! A user-defined delay line with configurable word width and stage count.
//! Run with `cargo run -p nucleation-hdl --example components --features mc-tick`.
use nucleation_hdl::{components::Component, HdlError, PortLayout};

fn stage(width: usize) -> Result<Component, HdlError> {
    let mut c = Component::new("stage")?;
    let clk = c.input("clk", 1)?[0];
    let enable = c.input("enable", 1)?[0];
    let data = c.input("data", width)?;
    let q = c.state("storage", clk, &vec![false; width])?;
    let mut d = Vec::new();
    for i in 0..width {
        d.push(c.lut(
            &format!("mux{i}"),
            [enable, data[i], q[i]],
            |[en, new, old]| {
                if en {
                    new
                } else {
                    old
                }
            },
        )?);
    }
    c.next(&q, &d)?;
    c.output("out", &q)?;
    Ok(c)
}

fn delay_line(width: usize, depth: usize) -> Result<Component, HdlError> {
    let stage = stage(width)?;
    let mut c = Component::new("delay_line")?;
    let clk = c.input("clk", 1)?;
    let en = c.input("enable", 1)?;
    let mut word = c.input("input", width)?;
    for i in 0..depth {
        let instance = c.instance(
            &format!("stage{i}"),
            &stage,
            [("clk", &clk), ("enable", &en), ("data", &word)],
        )?;
        word = instance.output("out")?.to_vec();
    }
    c.output("output", &word)?;
    Ok(c)
}

fn main() -> Result<(), HdlError> {
    let design = delay_line(2, 3)?;
    let pins = PortLayout::from([
        ("clk".into(), (0, 0)),
        ("enable".into(), (0, 1)),
        ("input[0]".into(), (1, 0)),
        ("input[1]".into(), (1, 1)),
        ("output[0]".into(), (2, 0)),
        ("output[1]".into(), (2, 1)),
    ]);
    let compiled = design.compile(&pins)?;
    println!(
        "{} registers, {} blocks",
        compiled.latches.len(),
        compiled.stats.blocks
    );
    #[cfg(feature = "mc-tick")]
    {
        // Cases use the data input order. Bit 0 enables a shift.
        let cases = [1, 3, 5, 7, 0, 6, 1, 3, 5, 7];
        let report = nucleation_hdl::verify::verify_clocked(&compiled, &cases, 40, 500).unwrap();
        assert!(report.pass(), "{report:?}");
        println!("{} clock cycles verified", report.steps_ok);
    }
    Ok(())
}
