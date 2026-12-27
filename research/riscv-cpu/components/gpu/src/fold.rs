pub fn mirrored(s: String, a: &str, b: &str) -> String {
    if s.starts_with("minecraft:redstone_wire") {
        return s;
    }
    if s.contains(a) {
        s.replace(a, b)
    } else if s.contains(b) {
        s.replace(b, a)
    } else {
        s
    }
}
