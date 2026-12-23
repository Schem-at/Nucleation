//! Standalone `nucleation-mcp` binary.

fn main() {
    if let Err(e) = nucleation_mcp::cli_main(std::env::args().skip(1)) {
        eprintln!("nucleation-mcp error: {e}");
        std::process::exit(2);
    }
}
