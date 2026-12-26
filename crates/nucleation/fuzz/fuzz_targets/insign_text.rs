#![no_main]

use libfuzzer_sys::fuzz_target;

// NUL bytes separate one sign from the next.
fuzz_target!(|data: &[u8]| {
    if let Ok(text) = std::str::from_utf8(data) {
        let signs: Vec<_> = text
            .split('\0')
            .enumerate()
            .map(|(x, sign)| ([x as i32, 64, -7], sign.to_string()))
            .collect();
        let _ = nucleation::insign::compile_signs(&signs);
    }
});
