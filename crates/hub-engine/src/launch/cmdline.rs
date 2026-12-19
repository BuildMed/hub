//! The Windows command line for `CreateProcessW` (#13).
//!
//! A Windows program gets one string and splits it itself. Programs whose
//! `argv` comes from MSVC's C runtime or Rust's standard library split it
//! with the rules `CommandLineToArgvW` documents, so each argument is quoted
//! to come back exactly as the descriptor gives it to them:
//!
//! - an argument with no space, tab, newline, vertical tab or `"` (and not
//!   empty) is passed as it is;
//! - otherwise it is wrapped in `"`; inside, a run of backslashes before a
//!   `"` (or before the closing quote) is doubled, and each `"` becomes
//!   `\"`; other backslashes stay as they are.
//!
//! **Unreal parses its own command line** (`FCommandLine`, `FParse`) from
//! the whole string: quotes group, but `\"` is not an escape. An argument
//! for an Unreal product that holds a `"` or ends in `\` therefore won't
//! reach it intact; MedSim's descriptor should use neither (#13).
//!
//! The program name (`argv[0]`) follows simpler rules: quotes only group,
//! backslashes are literal. It is always quoted, and a name holding `"`
//! (which Windows file names can't) is refused.

use std::fmt;

/// The longest command line `CreateProcessW` accepts, in UTF-16 units,
/// without the terminating NUL.
pub const MAX_COMMAND_LINE: usize = 32_766;

/// Why a command line couldn't be made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandLineError {
    /// The program's path holds a `"` or a NUL.
    BadProgram,
    /// An argument holds a NUL.
    BadArgument(usize),
    /// Longer than [`MAX_COMMAND_LINE`].
    TooLong,
}

impl fmt::Display for CommandLineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadProgram => write!(f, "the program's path can't be quoted"),
            Self::BadArgument(i) => write!(f, "argument {i} holds a NUL"),
            Self::TooLong => write!(f, "the command line is longer than Windows allows"),
        }
    }
}

/// The command line that starts `program` with exactly `arguments`.
pub fn command_line(program: &str, arguments: &[String]) -> Result<String, CommandLineError> {
    if program.contains(['"', '\0']) {
        return Err(CommandLineError::BadProgram);
    }
    let mut line = String::with_capacity(program.len() + 2);
    line.push('"');
    line.push_str(program);
    line.push('"');
    for (i, argument) in arguments.iter().enumerate() {
        if argument.contains('\0') {
            return Err(CommandLineError::BadArgument(i));
        }
        line.push(' ');
        quote_into(argument, &mut line);
    }
    if line.encode_utf16().count() > MAX_COMMAND_LINE {
        return Err(CommandLineError::TooLong);
    }
    Ok(line)
}

fn quote_into(argument: &str, line: &mut String) {
    let plain = !argument.is_empty() && !argument.contains([' ', '\t', '\n', '\u{0b}', '"']);
    if plain {
        line.push_str(argument);
        return;
    }
    line.push('"');
    let mut backslashes = 0usize;
    for c in argument.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                // Each backslash before a quote is doubled, and the quote escaped.
                line.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                line.push('"');
                backslashes = 0;
            }
            _ => {
                line.extend(std::iter::repeat_n('\\', backslashes));
                line.push(c);
                backslashes = 0;
            }
        }
    }
    // Backslashes before the closing quote are doubled.
    line.extend(std::iter::repeat_n('\\', backslashes * 2));
    line.push('"');
}

/// Splits a command line's arguments (after `argv[0]`) by the rules of
/// `CommandLineToArgvW` since 2008. Only for tests: it checks that every
/// quoting comes back as it went in.
#[cfg(test)]
pub(crate) fn split_arguments(line: &str) -> Vec<String> {
    // Skip argv[0]: quotes group, backslashes are literal.
    let mut chars = line.chars().peekable();
    let mut quoted = false;
    while let Some(&c) = chars.peek() {
        if c == '"' {
            quoted = !quoted;
        } else if !quoted && (c == ' ' || c == '\t') {
            break;
        }
        chars.next();
    }
    let rest: Vec<char> = chars.collect();
    let mut args = Vec::new();
    let mut i = 0;
    loop {
        while i < rest.len() && (rest[i] == ' ' || rest[i] == '\t') {
            i += 1;
        }
        if i >= rest.len() {
            return args;
        }
        let mut arg = String::new();
        let mut quoted = false;
        while i < rest.len() {
            let c = rest[i];
            if c == '\\' {
                let start = i;
                while i < rest.len() && rest[i] == '\\' {
                    i += 1;
                }
                let n = i - start;
                if i < rest.len() && rest[i] == '"' {
                    arg.extend(std::iter::repeat_n('\\', n / 2));
                    if n % 2 == 1 {
                        arg.push('"');
                        i += 1;
                    }
                } else {
                    arg.extend(std::iter::repeat_n('\\', n));
                }
                continue;
            }
            if c == '"' {
                if quoted && rest.get(i + 1) == Some(&'"') {
                    // `""` inside quotes is a literal quote.
                    arg.push('"');
                    i += 2;
                    continue;
                }
                quoted = !quoted;
                i += 1;
                continue;
            }
            if !quoted && (c == ' ' || c == '\t') {
                break;
            }
            arg.push(c);
            i += 1;
        }
        args.push(arg);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(args: &[&str]) {
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let line = command_line(r"C:\Program Files\BuildMed\app.exe", &args).unwrap();
        assert!(
            line.starts_with(r#""C:\Program Files\BuildMed\app.exe""#),
            "{line}"
        );
        assert_eq!(split_arguments(&line), args, "{line}");
    }

    #[test]
    fn plain_arguments_pass_unchanged() {
        let line = command_line(r"C:\a.exe", &["-game".into(), "x=1".into()]).unwrap();
        assert_eq!(line, r#""C:\a.exe" -game x=1"#);
    }

    #[test]
    fn every_awkward_argument_comes_back_exactly() {
        roundtrip(&["with space", "tab\there", "new\nline"]);
        roundtrip(&[r#"say "hi""#, r#"""#, r#"\""#, r#"a\\"b"#]);
        roundtrip(&[
            r"trailing\",
            r"trailing\\",
            r"C:\path with space\",
            r"\\server\share",
        ]);
        roundtrip(&[r"back\slash", r"a\\b", "", "é ü 中文"]);
        roundtrip(&[r#"-ini:Engine:[Core.Log]:LogTemp="Verbose""#]);
    }

    #[test]
    fn quoting_matches_the_documented_examples() {
        let q = |a: &str| {
            let mut s = String::new();
            quote_into(a, &mut s);
            s
        };
        assert_eq!(q(r#"a"b"#), r#""a\"b""#);
        assert_eq!(q(r#"a\"b"#), r#""a\\\"b""#);
        assert_eq!(q(r"a b\"), r#""a b\\""#);
        assert_eq!(q(r"a\b"), r"a\b");
        assert_eq!(q(""), r#""""#);
    }

    #[test]
    fn refuses_what_cannot_be_quoted() {
        assert_eq!(
            command_line("C:\\a\"b.exe", &[]),
            Err(CommandLineError::BadProgram)
        );
        assert_eq!(
            command_line("C:\\a.exe", &["ok".into(), "a\0b".into()]),
            Err(CommandLineError::BadArgument(1))
        );
        let long = vec!["x".repeat(1024); 40];
        assert_eq!(
            command_line("C:\\a.exe", &long),
            Err(CommandLineError::TooLong)
        );
    }
}
