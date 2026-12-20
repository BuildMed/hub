//! Setup owns both handles and the rename. No path, configuration, key or
//! release data comes from the command line or the installing user's profile.

use std::io::{self, Read, Write};
use std::process::ExitCode;

use hub_engine::trust::{Embedded, MAX_STATE_LEN};

const EMBEDDED: &[u8] = include_bytes!("../../../keys/embedded.json");

// Keep in sync with BM_ANCHOR_* in windows/nsis/anchor.nsh.
// Only the first two results permit setup to continue. A crash, short
// write or unexpected exit (even zero) must never publish a partial file.
const REPLACE: u8 = 10;
const KEEP_NEWER: u8 = 11;
const INVALID: u8 = 12;

fn run() -> io::Result<u8> {
    let mut args = std::env::args_os().skip(1);
    let mut bytes = Vec::new();
    let old = match (args.next().as_deref(), args.next()) {
        (Some(mode), None) if mode == "--new" => None,
        (Some(mode), None) if mode == "--merge" => {
            io::stdin()
                .take(MAX_STATE_LEN as u64 + 1)
                .read_to_end(&mut bytes)?;
            Some(bytes.as_slice())
        }
        _ => return Ok(1),
    };
    let embedded = Embedded::parse(EMBEDDED).map_err(io::Error::other)?;
    match embedded.raised_anchor(old) {
        Err(_) => Ok(INVALID),
        Ok(None) => Ok(KEEP_NEWER),
        Ok(Some(anchor)) => {
            let mut out = io::stdout().lock();
            out.write_all(&anchor)?;
            out.flush()?;
            Ok(REPLACE)
        }
    }
}

fn main() -> ExitCode {
    ExitCode::from(run().unwrap_or(1))
}
