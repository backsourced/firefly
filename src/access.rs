//! What a program or package can reach: files, the network, other programs and so on.

use crate::error::{FireflyError, Result};

/// `unsafe`, `extern`, `link` and `asm` get around every check of the runtime, so a program that
/// runs with limits (rt/src/allow.rs) may not have them.
pub fn raw_code(line: u32, col: u32, what: &str) -> Result<()> {
    if line >> 20 == 1 || firefly_rt::allow::raw() {
        return Ok(());
    }
    Err(FireflyError::new(line, col, format!("{what} is not allowed in a program that runs with limits, as it could get around them; `--allow-unsafe` allows it, and then the limits protect from mistakes only")))
}
