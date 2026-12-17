//! Two passes over at most eight instructions. Branch labels denote ROM
//! addresses, so forward and backward references have identical encoding.
use crate::isa::{Op, Rom};
use std::collections::BTreeMap;

fn identifier(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn number(s: &str) -> Option<i32> {
    let digits = s.strip_prefix('-').unwrap_or(s);
    let (radix, digits) = if let Some(hex) = digits.strip_prefix("0x") {
        (16, hex)
    } else if let Some(binary) = digits.strip_prefix("0b") {
        (2, binary)
    } else {
        (10, digits)
    };
    if digits.starts_with(['+', '-']) {
        return None;
    }
    let value = i32::from_str_radix(digits, radix).ok()?;
    Some(if s.starts_with('-') { -value } else { value })
}

fn encode(line: &str, labels: &BTreeMap<&str, (usize, usize)>) -> Result<u8, String> {
    let mut tokens = line.split_whitespace();
    let name = tokens.next().unwrap();
    let op = match name.to_ascii_uppercase().as_str() {
        "LDI" => Op::Ldi,
        "ADD" => Op::Add,
        "XOR" => Op::Xor,
        "SHL" => Op::Shl,
        "JNZ" => Op::Jnz,
        "JMP" => Op::Jmp,
        "OUT" => Op::Out,
        "HALT" => Op::Halt,
        _ => return Err(format!("unknown instruction '{name}'")),
    };
    let operand = tokens.next();
    if matches!(op, Op::Shl | Op::Out | Op::Halt) {
        if operand.is_some() {
            return Err(format!("{name} takes no operand"));
        }
        return Ok(op.word(0));
    }
    let arg = operand.ok_or_else(|| format!("{name} requires an operand"))?;
    if let Some(extra) = tokens.next() {
        return Err(format!("unexpected extra operand '{extra}'"));
    }
    let (min, max) = match op {
        Op::Add => (-16, 15),
        Op::Jmp | Op::Jnz => {
            if identifier(arg) {
                let (address, _) = labels
                    .get(arg)
                    .ok_or_else(|| format!("undefined label '{arg}'"))?;
                return Ok(op.word(*address as i8));
            }
            (0, 7)
        }
        _ => (0, 31),
    };
    let n = number(arg).ok_or_else(|| format!("expected a number, got '{arg}'"))?;
    if !(min..=max).contains(&n) {
        return Err(format!("{name} operand {n} is outside {min}..={max}"));
    }
    Ok(op.word(n as i8))
}

pub fn assemble(source: &str) -> Result<Rom, String> {
    let mut labels = BTreeMap::new();
    let mut code = Vec::new();
    let mut rom = [Op::Halt.word(0); 8];
    for (i, raw) in source.lines().enumerate() {
        let n = i + 1;
        let mut line = raw.split('#').next().unwrap().trim();
        if line.is_empty() {
            continue;
        }
        if code.len() == rom.len() {
            return Err(format!("line {n}: program exceeds the eight-word ROM"));
        }
        if let Some((label, rest)) = line.split_once(':') {
            let label = label.trim();
            if !identifier(label) {
                return Err(format!("line {n}: invalid label '{label}'"));
            }
            if let Some((_, first)) = labels.insert(label, (code.len(), n)) {
                return Err(format!(
                    "line {n}: duplicate label '{label}' first defined on line {first}"
                ));
            }
            line = rest.trim();
        }
        if !line.is_empty() {
            code.push((n, line));
        }
    }
    if code.is_empty() {
        return Err("no instructions".into());
    }
    for (slot, (n, line)) in rom.iter_mut().zip(code) {
        *slot = encode(line, &labels).map_err(|e| format!("line {n}: {e}"))?;
    }
    Ok(rom)
}
