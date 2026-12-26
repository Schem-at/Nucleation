//! Text that is not a flat single-model netlist has to be refused, not
//! compiled into something else. Every accepted text has to mean what an
//! independent reading of its covers says.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use nucleation_hdl::blif::{parse_blif, parse_blif_hierarchical, tt_of, Blif};
use nucleation_hdl::contract::group_ports;
use nucleation_hdl::logic::qm;
use nucleation_hdl::{compile_blif, plan_blif, BoardSynthesizer, HardwareLibrary, SynthPolicy};
use nucleation_hdl::{HdlError, PlanOptions, PortLayout};

/// Run `f` on a stack as small as a default worker thread's.
fn on_small_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .stack_size(1 << 20)
        .spawn(f)
        .unwrap()
        .join()
        .unwrap()
}

/// Give every port named in the text a pin of its own: inputs in the bottom
/// row, outputs in the top.
fn panel(text: &str) -> PortLayout {
    let mut pins = PortLayout::new();
    for line in text.replace("\\\n", " ").lines() {
        let mut words = line.split_whitespace();
        let row = match words.next() {
            Some(".inputs") => 0,
            Some(".outputs") => 1,
            _ => continue,
        };
        for w in words {
            let x = pins.len() as i32;
            pins.entry(w.to_owned()).or_insert((x, row));
        }
    }
    pins
}

fn rejects(text: &str, needle: &str) {
    for (path, result) in [
        ("pla", compile_blif(text, "bad").map(drop)),
        (
            "layout",
            plan_blif(text, "bad", &panel(text), &PlanOptions::default()).map(drop),
        ),
    ] {
        match result {
            Ok(()) => panic!("{path} accepted {text:?}"),
            Err(e) => assert!(
                e.to_string().contains(needle),
                "{path}: {e} does not mention {needle:?}"
            ),
        }
    }
}

#[test]
fn a_net_has_one_driver() {
    let head = ".model m\n.inputs a b\n.outputs y\n";
    rejects(
        &format!("{head}.names a y\n1 1\n.names b y\n1 1\n.end\n"),
        "y",
    );
    rejects(
        &format!("{head}.names b a\n1 1\n.names a y\n1 1\n.end\n"),
        "a",
    );
    rejects(
        ".model m\n.inputs a c q\n.outputs q\n.latch a q re c 0\n.end\n",
        "q",
    );
}

#[test]
fn port_names_are_unique() {
    let body = ".names a y\n1 1\n.end\n";
    rejects(
        &format!(".model m\n.inputs a b a\n.outputs y\n{body}"),
        "input a",
    );
    rejects(
        &format!(".model m\n.inputs a\n.outputs y y\n{body}"),
        "output y",
    );
}

#[test]
fn only_one_model_is_flat() {
    rejects(
        ".model top\n.inputs a\n.outputs y\n.names a y\n1 1\n.end\n\
         .model other\n.inputs b\n.outputs z\n.names b z\n0 1\n.end\n",
        "model",
    );
}

#[test]
fn a_dont_care_network_is_not_part_of_the_design() {
    // `.exdc` lists input patterns that never occur. It drives nothing.
    let main = ".model m\n.inputs a b\n.outputs y\n.names a b y\n11 1\n";
    let care = parse_blif(&format!("{main}.exdc\n.names a b y\n00 1\n.end\n")).unwrap();
    assert_eq!(care.nodes.len(), 1);
    assert_eq!(care.nodes[0].1.rows, [("11".into(), "1".into())]);
}

#[test]
fn stray_cover_rows_are_errors() {
    let head = ".model m\n.inputs a b\n.outputs y\n";
    // A row before any `.names`, and one after another directive closed it.
    rejects(&format!("{head}11 1\n.names a b y\n11 1\n.end\n"), "11 1");
    rejects(
        &format!("{head}.names a b y\n11 1\n.default_input_arrival 0 0\n01 1\n.end\n"),
        "01 1",
    );
    // A row split by a space would silently lose its output column.
    rejects(&format!("{head}.names a b y\n1 1 1\n.end\n"), "1 1 1");
}

#[test]
fn deep_netlists_do_not_overflow_the_stack() {
    on_small_stack(|| {
        // Written output first, so a depth-first visit goes all the way down.
        let n = 60_000;
        let mut text = format!(".model deep\n.inputs w0\n.outputs w{n}\n");
        for i in (0..n).rev() {
            text += &format!(".names w{i} w{}\n0 1\n", i + 1);
        }
        text += ".end\n";
        let c = compile_blif(&text, "deep").unwrap();
        assert_eq!(c.eval_outputs(&[0])[0].1, 0);
        assert_eq!(c.eval_outputs(&[1])[0].1, 1);
    });
}

#[test]
fn a_deep_loop_is_reported_on_a_small_stack() {
    on_small_stack(|| {
        let n = 60_000;
        let mut text = ".model ring\n.inputs a\n.outputs w0\n".to_owned();
        for i in 0..n {
            text += &format!(".names w{} w{i}\n1 1\n", (i + 1) % n);
        }
        rejects(&text, "loop");
    });
}

#[test]
fn widest_covers_compile_promptly() {
    let ins: Vec<String> = (0..16).map(|i| format!("i{i}")).collect();
    let head = format!(
        ".model wide\n.inputs {}\n.outputs y\n.names {} y\n",
        ins.join(" "),
        ins.join(" ")
    );
    // The complement of AND16 has all 3^16 - 2^16 - 1 cubes as implicants.
    let and = compile_blif(&format!("{head}{} 1\n.end\n", "1".repeat(16)), "and16").unwrap();
    assert_eq!(and.eval_outputs(&[1; 16])[0].1, 1);
    assert_eq!(and.eval_outputs(&[0; 16])[0].1, 0);
    // Repeating a row must not repeat the work.
    let rows = format!("{} 1\n", "-".repeat(15) + "1").repeat(20_000);
    let blif = parse_blif(&format!("{head}{rows}.end\n")).unwrap();
    let (tt, _) = tt_of(16, &blif.nodes[0].1.rows).unwrap();
    assert!((0..1 << 16).all(|m| tt[m] == (m >> 15 == 1)));
}

/// Read one JSON value, rejecting raw control characters and repeated keys.
fn json(s: &[u8], mut i: usize) -> Result<usize, String> {
    fn string(s: &[u8], i: usize) -> Result<usize, String> {
        if s.get(i) != Some(&b'"') {
            return Err(format!("expected a string at {i}"));
        }
        let mut j = i + 1;
        loop {
            match s.get(j) {
                Some(b'"') => return Ok(j + 1),
                Some(b'\\') => j += 2,
                Some(c) if *c >= 0x20 => j += 1,
                other => return Err(format!("bad string byte {other:?} at {j}")),
            }
        }
    }
    let list = |s: &[u8], mut i: usize, close: u8, keyed: bool| -> Result<usize, String> {
        let mut keys = BTreeSet::new();
        if s.get(i + 1) == Some(&close) {
            return Ok(i + 2);
        }
        loop {
            i += 1;
            if keyed {
                let end = string(s, i)?;
                if !keys.insert(s[i..end].to_vec()) {
                    return Err(format!(
                        "repeated key {}",
                        String::from_utf8_lossy(&s[i..end])
                    ));
                }
                if s.get(end) != Some(&b':') {
                    return Err(format!("expected a colon at {end}"));
                }
                i = end + 1;
            }
            i = json(s, i)?;
            match s.get(i) {
                Some(b',') => {}
                Some(c) if *c == close => return Ok(i + 1),
                other => return Err(format!("unexpected {other:?} at {i}")),
            }
        }
    };
    match s.get(i) {
        Some(b'{') => list(s, i, b'}', true),
        Some(b'[') => list(s, i, b']', false),
        Some(b'"') => string(s, i),
        Some(_) => {
            let start = i;
            while s
                .get(i)
                .is_some_and(|c| c.is_ascii_alphanumeric() || b"+-.".contains(c))
            {
                i += 1;
            }
            let word = std::str::from_utf8(&s[start..i]).unwrap();
            if matches!(word, "true" | "false" | "null") || word.parse::<f64>().is_ok() {
                Ok(i)
            } else {
                Err(format!("bad literal {word:?} at {start}"))
            }
        }
        None => Err("unexpected end".into()),
    }
}

fn assert_json(text: &str) {
    let end = json(text.as_bytes(), 0).unwrap_or_else(|e| panic!("{e} in {text}"));
    assert_eq!(end, text.len(), "trailing text in {text}");
}

#[test]
fn reports_escape_every_name() {
    let text = ".model m\n.inputs a\"\\\u{1} b\n.outputs y\u{7f}\u{2}\n\
                .names a\"\\\u{1} b y\u{7f}\u{2}\n11 1\n.end\n";
    let c = compile_blif(text, "two\nlines\tand \"quotes\"").unwrap();
    assert_json(&c.report_json());
    assert_json(&c.cell_contract_json());
}

#[test]
fn contract_keys_are_unique() {
    for text in [
        // The clock shares its name with the base of a data bus.
        ".model m\n.inputs a a0 a1\n.outputs q\n.names a0 a1 d\n11 1\n\
         .latch d q re a 0\n.end\n",
        // A lone digit suffix stays scalar and is also a bracket base.
        ".model m\n.inputs a1 a1[0]\n.outputs y\n.names a1 a1[0] y\n11 1\n.end\n",
        // One bus name on both sides.
        ".model m\n.inputs v0 v1\n.outputs v[0] v[1]\n\
         .names v0 v[1]\n1 1\n.names v1 v[0]\n0 1\n.end\n",
        // A constant bit turns `a` back into scalars, one of them `a1`.
        ".model m\n.inputs i\n.outputs a0 a1 a1[0]\n.names a0\n1\n\
         .names i a1\n1 1\n.names i a1[0]\n0 1\n.end\n",
    ] {
        let c = compile_blif(text, "m").unwrap();
        assert_json(&c.report_json());
        assert_json(&c.cell_contract_json());
    }
}

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 8) % n as u64) as usize
    }

    fn pick<'a, T>(&mut self, v: &'a [T]) -> &'a T {
        &v[self.below(v.len())]
    }
}

#[test]
fn grouped_ports_partition_the_names() {
    let pool = [
        "a", "a0", "a1", "a2", "a[0]", "a[1]", "a1[0]", "a1[1]", "a01", "b", "b0", "b[0]",
        "b[0][0]", "b[0][1]", "7", "[0]", "a1[0]0",
    ];
    for seed in 0..5_000 {
        let mut rng = Rng::new(seed);
        let mut names: Vec<String> = Vec::new();
        for _ in 0..1 + rng.below(8) {
            let n = rng.pick(&pool).to_string();
            if !names.contains(&n) {
                names.push(n);
            }
        }
        let groups = group_ports(&names);
        let ports: BTreeSet<&str> = groups.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(ports.len(), groups.len(), "{names:?} -> {groups:?}");
        let mut bits: Vec<&String> = groups.iter().flat_map(|g| &g.bits).collect();
        let mut want: Vec<&String> = names.iter().collect();
        bits.sort();
        want.sort();
        assert_eq!(bits, want);
        assert!(groups.iter().all(|g| g.boolean == (g.bits.len() == 1)));
    }
}

#[test]
fn covers_are_exact_and_use_only_primes() {
    for seed in 0..600 {
        let mut rng = Rng::new(seed);
        let k = 1 + rng.below(6);
        let density = 1 + rng.below(9);
        let on: Vec<usize> = (0..1usize << k)
            .filter(|_| rng.below(10) < density)
            .collect();
        let hits = |term: &[(usize, u8)], m: usize| {
            term.iter().all(|&(b, p)| (m >> b) & 1 == usize::from(p))
        };
        let cover = qm(&on, k);
        for m in 0..1usize << k {
            assert_eq!(
                cover.iter().any(|t| hits(t, m)),
                on.contains(&m),
                "seed {seed}"
            );
        }
        for term in &cover {
            for skip in 0..term.len() {
                let mut wider = term.clone();
                wider.remove(skip);
                assert!(
                    (0..1 << k).any(|m| hits(&wider, m) && !on.contains(&m)),
                    "seed {seed}: {term:?} is not prime"
                );
            }
        }
    }
}

/// Evaluate covers straight from the text, sharing nothing with the compiler.
fn reference(blif: &Blif, bits: &[u8]) -> HashMap<String, u8> {
    let mut val: HashMap<String, u8> = blif.inputs.iter().cloned().zip(bits.to_vec()).collect();
    while blif.nodes.iter().any(|(n, _)| !val.contains_key(n)) {
        for (name, node) in &blif.nodes {
            if !node.inputs.iter().all(|i| val.contains_key(i)) {
                continue;
            }
            let hit = node.rows.iter().any(|(pat, _)| {
                pat.bytes()
                    .zip(&node.inputs)
                    .all(|(c, i)| c == b'-' || c - b'0' == val[i])
            });
            let on = node.rows.first().is_some_and(|r| r.1 == "1");
            let v = if node.rows.is_empty() {
                false
            } else {
                hit == on
            };
            val.insert(name.clone(), u8::from(v));
        }
    }
    val
}

/// A random acyclic netlist with shuffled file order, repeated inputs,
/// constants, don't-cares and both cover polarities.
fn random_blif(rng: &mut Rng) -> String {
    let n_in = 1 + rng.below(4);
    let mut nets: Vec<String> = (0..n_in).map(|i| format!("i[{i}]")).collect();
    let mut blocks = Vec::new();
    for g in 0..1 + rng.below(7) {
        let k = rng.below(5);
        let ins: Vec<String> = (0..k).map(|_| rng.pick(&nets).clone()).collect();
        let pol = rng.below(2);
        let mut b = format!(".names {} g{g}\n", ins.join(" "));
        for _ in 0..rng.below(4) {
            let pat: String = (0..k).map(|_| *rng.pick(&['0', '1', '-'])).collect();
            b += &format!("{pat} {pol}\n");
        }
        blocks.push(b);
        nets.push(format!("g{g}"));
    }
    for i in (1..blocks.len()).rev() {
        blocks.swap(i, rng.below(i + 1));
    }
    let mut outs: Vec<String> = nets.iter().filter(|_| rng.below(3) == 0).cloned().collect();
    if outs.is_empty() {
        outs.push(nets.last().unwrap().clone());
    }
    format!(
        "# generated\n.model r\n.inputs {}\n.outputs {}\n{}.end\n",
        nets[..n_in].join(" \\\n"),
        outs.join(" "),
        blocks.concat()
    )
}

#[test]
fn random_netlists_keep_their_meaning() {
    let mut compiled = 0;
    for seed in 0..400 {
        let text = random_blif(&mut Rng::new(seed));
        let blif = parse_blif(&text).unwrap();
        let c = compile_blif(&text, "r").unwrap_or_else(|e| panic!("seed {seed}: {e}\n{text}"));
        for case in 0..1usize << blif.inputs.len() {
            let bits: Vec<u8> = (0..blif.inputs.len())
                .map(|i| ((case >> i) & 1) as u8)
                .collect();
            let want = reference(&blif, &bits);
            for (po, got) in c.eval_outputs(&bits) {
                assert_eq!(got, want[&po], "seed {seed} case {case} {po}\n{text}");
            }
        }
        assert_json(&c.report_json());
        assert_json(&c.cell_contract_json());
        compiled += 1;
    }
    assert_eq!(compiled, 400);
}

#[test]
fn mutated_text_never_panics() {
    let library = HardwareLibrary::default();
    let synth = BoardSynthesizer::new(&library, SynthPolicy::allow_default_fallback());
    let words = [
        ".model", ".inputs", ".outputs", ".names", ".latch", ".end", ".exdc", ".subckt", "re", "a",
        "q", "g0", "i[0]", "0", "1", "-", "01", "1-", "\\\n", "\n", "#", "=", "a=b", "é", "\u{0}",
        "3",
    ];
    let seq = "\n.model s\n.inputs a clk\n.outputs q\n.names a q d\n10 1\n01 1\n\
               .latch d q re clk 0\n.end\n";
    let mut outcomes: BTreeMap<&str, usize> = BTreeMap::new();
    for seed in 0..1_500 {
        let mut rng = Rng::new(seed);
        let mut text = if rng.below(3) == 0 {
            seq.to_owned()
        } else {
            random_blif(&mut rng)
        };
        for _ in 0..1 + rng.below(2) {
            let mut tokens: Vec<&str> = text.split_inclusive([' ', '\n']).collect();
            let i = rng.below(tokens.len());
            let word = format!("{} ", rng.pick(&words));
            match rng.below(5) {
                0 => drop(tokens.remove(i)),
                1 => tokens.insert(i, &word),
                2 => tokens[i] = &word,
                3 => tokens.swap(i, rng.below(text.split_inclusive([' ', '\n']).count())),
                _ => tokens.insert(i, tokens[rng.below(tokens.len())]),
            }
            text = tokens.concat();
            if text.is_empty() {
                text.push(' ');
            }
        }
        let _ = parse_blif_hierarchical(&text);
        let _ = synth.audit_blif(&text);
        let key = match compile_blif(&text, "m") {
            Ok(c) => {
                assert_json(&c.report_json());
                assert_json(&c.cell_contract_json());
                "ok"
            }
            Err(HdlError::Parse(_)) => "parse",
            Err(HdlError::Unsupported(_)) => "unsupported",
            Err(HdlError::Layout(_)) => "layout",
        };
        *outcomes.entry(key).or_default() += 1;
        // Placement is slower, so give it a share of the same texts.
        if seed % 10 == 0 {
            let _ = plan_blif(&text, "m", &panel(&text), &PlanOptions::default());
        }
    }
    assert!(
        outcomes["ok"] > 100 && outcomes["parse"] > 100,
        "{outcomes:?}"
    );
}
