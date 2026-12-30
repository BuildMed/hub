//! `checked-app <file> [banner | silent | newer | crash]` asks for a pass on
//! standard output and writes `<file>` once it has a good one. The second
//! argument makes it ask wrongly.

use std::io::{BufRead, Read, Write};
use std::process::ExitCode;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use checked_app::{REFUSED, accepts};

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let file = args.next().expect("a file to write");
    let mut out = std::io::stdout();
    let mut version = 1;
    match args.next().as_deref() {
        None => {}
        Some("banner") => out.write_all(b"loading\n").expect("a pipe"),
        Some("silent") => std::thread::sleep(Duration::from_secs(60)),
        Some("newer") => version = 2,
        Some("crash") => return ExitCode::from(3),
        Some(other) => panic!("unknown mode {other}"),
    }
    let mut nonce = [0u8; 32];
    getrandom::fill(&mut nonce).expect("random bytes");
    let nonce = URL_SAFE_NO_PAD.encode(nonce);
    if writeln!(out, "buildmed-launch {version} {nonce}")
        .and_then(|()| out.flush())
        .is_err()
    {
        return ExitCode::from(REFUSED);
    }
    let mut line = String::new();
    let input = std::io::stdin().lock().take(1030).read_line(&mut line);
    if input.is_err() || !line.strip_suffix('\n').is_some_and(|l| accepts(l, &nonce)) {
        return ExitCode::from(REFUSED);
    }
    // More than a pipe holds: it blocks unless the hub reads on.
    for _ in 0..64 {
        let _ = out.write_all(&[b'.'; 16 * 1024]);
    }
    std::fs::write(file, "started").expect("a writable file");
    ExitCode::SUCCESS
}
