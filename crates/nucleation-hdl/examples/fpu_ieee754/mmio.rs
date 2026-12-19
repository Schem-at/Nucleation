//! Word-aligned MMIO window following the two display ports at 0x100/104.
//! COMMAND and RESULT share the same address in opposite directions.
pub const A: u32 = 0x110;
pub const B: u32 = 0x114;
pub const COMMAND: u32 = 0x118;
pub const RESULT: u32 = COMMAND;
pub const STATUS: u32 = 0x11c;

pub fn write_slot(addr: u32, data: u32) -> Result<u8, String> {
    match addr {
        A | B => Ok(((addr - A) >> 2) as u8),
        COMMAND if data < 8 => Ok(2),
        COMMAND => Err(format!("invalid FPU opcode {data:#x}")),
        _ => Err(format!("invalid FPU write at {addr:#x}")),
    }
}

pub fn read_select(addr: u32) -> Result<bool, String> {
    match addr {
        RESULT => Ok(false),
        STATUS => Ok(true),
        _ => Err(format!("invalid FPU read at {addr:#x}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn register_map_rejects_unaligned_and_reserved_access() {
        assert_eq!(write_slot(A, u32::MAX), Ok(0));
        assert_eq!(write_slot(B, 0), Ok(1));
        assert_eq!(write_slot(COMMAND, 7), Ok(2));
        assert!(write_slot(COMMAND, 8).is_err());
        assert!(write_slot(STATUS, 0).is_err());
        assert!(write_slot(B + 1, 0).is_err());
        assert_eq!(read_select(RESULT), Ok(false));
        assert_eq!(read_select(STATUS), Ok(true));
        assert!(read_select(COMMAND + 1).is_err());
    }
}
