//! Entry point do servidor MCP JSON-RPC 2.0 por stdio.
use std::io::{self, BufReader};
fn main() {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let reader = BufReader::new(stdin.lock());
    let writer = stdout.lock();
    if let Err(error) = engine_mcp::serve_stdio(reader, writer) {
        eprintln!("engine-mcp: falha no transporte stdio: {error}");
        std::process::exit(1);
    }
}
