//! The hub's half of the launch check.
//!
//! [`answer`] reads one line from a product just started, asks a
//! [`PassIssuer`] for a pass, and writes one line back: the pass, or the
//! reason there is none. A product that doesn't ask as it should is stopped,
//! and [`Limits`] bounds every wait. The hub can't tell a good pass from a bad
//! one; it carries it from the reply to the pipe and nowhere else, so
//! [`LaunchPass`] can't be formatted and nothing here logs.

use std::fmt;
use std::future::Future;
use std::io::{self, PipeReader, PipeWriter, Read, Write};
use std::pin::Pin;
use std::time::Duration;

use tokio::sync::oneshot;
use tokio::time::Instant;

use super::Process;
use crate::download::{Cancel, Track};
use crate::id::ProductId;

/// The products that have the launch check, on every channel.
pub const CHECKED_PRODUCTS: [&str; 1] = ["medsim"];
/// The exit code of a product that wasn't given a good pass. It uses it for
/// nothing else.
pub const REFUSED_EXIT: i32 = 77;

/// What a challenge starts with, before the version.
const CHALLENGE: &str = "buildmed-launch ";
/// The version of the messages this hub speaks.
const VERSION: &str = "1";
/// The most the hub reads while it looks for the challenge line.
const MAX_CHALLENGE: usize = 128;
/// 32 bytes as base64url without padding.
const NONCE_LEN: usize = 43;
/// The longest pass.
const MAX_PASS: usize = 1024;
/// The longest reason in an answer.
const MAX_REASON: usize = 32;
/// How often a silent product is checked for having exited.
const POLL: Duration = Duration::from_millis(200);

fn is_base64url(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_'
}

// ---- The challenge ----

/// The random value one started product made for this start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Nonce(String);

impl Nonce {
    pub(super) fn parse(text: &str) -> Option<Self> {
        // The last of the 43 characters holds four bits of the value and two
        // that must be zero, so only every fourth letter of the alphabet fits.
        let canonical = text
            .as_bytes()
            .last()
            .is_some_and(|b| b"AEIMQUYcgkosw048".contains(b));
        (text.len() == NONCE_LEN && text.bytes().all(is_base64url) && canonical)
            .then(|| Self(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Challenge {
    Nonce(Nonce),
    /// A challenge in a version of the messages this hub doesn't speak.
    OtherVersion,
}

/// Reads the product's first line: what came before the first LF, or `None`
/// if the pipe closed or [`MAX_CHALLENGE`] bytes passed without one.
fn read_challenge(from: &mut impl Read) -> Option<Challenge> {
    let mut buffer = [0u8; MAX_CHALLENGE];
    let mut filled = 0;
    while filled < buffer.len() {
        let read = match from.read(&mut buffer[filled..]) {
            Ok(0) => return None,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        };
        let line_end = buffer[filled..filled + read]
            .iter()
            .position(|&b| b == b'\n');
        if let Some(end) = line_end {
            return parse_challenge(&buffer[..filled + end]);
        }
        filled += read;
    }
    None
}

fn parse_challenge(line: &[u8]) -> Option<Challenge> {
    let rest = std::str::from_utf8(line).ok()?.strip_prefix(CHALLENGE)?;
    let (version, rest) = rest.split_once(' ')?;
    if version == VERSION {
        return Nonce::parse(rest).map(Challenge::Nonce);
    }
    let number = version.bytes().all(|b| b.is_ascii_digit())
        && (version == "0" || !version.starts_with('0'))
        && !version.is_empty();
    number.then_some(Challenge::OtherVersion)
}

// ---- The answer ----

/// Whether `text` has a pass's outline: three non-empty base64url segments of
/// at most [`MAX_PASS`] bytes in all.
pub(crate) fn is_pass_shaped(text: &str) -> bool {
    let segments: Vec<&str> = text.split('.').collect();
    text.len() <= MAX_PASS
        && segments.len() == 3
        && segments
            .iter()
            .all(|s| !s.is_empty() && s.bytes().all(is_base64url))
}

/// A signed pass for one start. No `Debug`, no `Display`: it is a credential
/// until the product has used it.
pub struct LaunchPass(String);

impl LaunchPass {
    /// Only the product can check a pass. This keeps anything but the outline
    /// of one, a line break included, out of the pipe.
    pub fn parse(text: String) -> Option<Self> {
        is_pass_shaped(&text).then_some(Self(text))
    }

    #[cfg(test)]
    pub(super) fn expose_for_test(&self) -> &str {
        &self.0
    }
}

/// Why a start got no pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// The account has no current licence for the product.
    NoLicence,
    /// It has one, but not for Development versions.
    DevelopmentNotIncluded,
    /// Too many starts in a short time.
    RateLimited,
    /// Nobody is signed in, or the session has ended.
    SignInRequired,
    /// The portal can't be reached.
    Offline,
    /// The secure connection failed over certificate dates: this PC's clock
    /// is most likely wrong.
    ClockWrong,
    /// The player pressed Cancel.
    Cancelled,
    /// The product speaks a newer version of the messages.
    UpdateHub,
    /// The portal can't answer now, or gave an answer that makes no sense.
    Unavailable,
    /// Another error the portal named.
    Other(String),
}

impl Refusal {
    /// The portal's `error` value, if it is one the messages can carry.
    pub(super) fn from_portal(error: &str) -> Option<Self> {
        Some(match error {
            "no_licence" => Self::NoLicence,
            "development_not_included" => Self::DevelopmentNotIncluded,
            "rate_limited" => Self::RateLimited,
            "sign_in_required" => Self::SignInRequired,
            "unavailable" => Self::Unavailable,
            other
                if (1..=MAX_REASON).contains(&other.len())
                    && other.bytes().all(|b| b.is_ascii_lowercase() || b == b'_') =>
            {
                Self::Other(other.to_owned())
            }
            _ => return None,
        })
    }

    /// The reason as the answer line carries it.
    pub fn reason(&self) -> &str {
        match self {
            Self::NoLicence => "no_licence",
            Self::DevelopmentNotIncluded => "development_not_included",
            Self::RateLimited => "rate_limited",
            Self::SignInRequired => "sign_in_required",
            Self::Offline | Self::ClockWrong => "offline",
            Self::Cancelled => "cancelled",
            Self::UpdateHub => "update_hub",
            Self::Unavailable => "unavailable",
            Self::Other(reason) => reason,
        }
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the start was refused: {}", self.reason())
    }
}

/// What a pass is asked for: the product and track in the build's signed
/// record, and the started product's nonce.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PassRequest {
    pub product: ProductId,
    /// The channel and platform, such as `stable/windows-x86_64`.
    pub track: String,
    pub nonce: Nonce,
}

/// Where passes come from: the portal, for the signed-in account.
pub trait PassIssuer: Send + Sync {
    /// Whether anybody is signed in, from this PC alone. Without, nothing is
    /// started that would only be refused.
    fn signed_in(&self) -> bool;

    /// Asks for one pass, before `deadline`.
    fn issue<'a>(
        &'a self,
        request: &'a PassRequest,
        deadline: Instant,
    ) -> Pin<Box<dyn Future<Output = Result<LaunchPass, Refusal>> + Send + 'a>>;
}

// ---- The exchange ----

/// The hub's ends of the pipes a checked product was started with.
#[derive(Debug)]
pub struct Pipes {
    /// The product's standard output.
    pub output: PipeReader,
    /// The product's standard input.
    pub input: PipeWriter,
}

/// How long each part of the exchange may take.
#[derive(Debug, Clone)]
pub struct Limits {
    /// From the start to the challenge. A first start is slow while
    /// antivirus software reads the program.
    pub challenge: Duration,
    /// From the challenge to the answer. The messages allow 60 seconds.
    pub answer: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            challenge: Duration::from_secs(60),
            answer: Duration::from_secs(50),
        }
    }
}

/// How the exchange ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answered {
    /// The product has a pass. It is still the product that checks it: one
    /// that exits with [`REFUSED_EXIT`] now didn't accept it.
    Pass,
    /// The product was told there is no pass, and exits by itself.
    Refused(Refusal),
    /// The product didn't ask as it should, and has been stopped.
    Stopped(NoStart),
}

/// Why a product was stopped without an answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoStart {
    /// The player pressed Cancel before there was anything to answer.
    Cancelled,
    /// No challenge in time.
    Silent,
    /// Its first line wasn't a challenge, or the pipe closed without one.
    NotAChallenge,
    /// It exited before it could be answered.
    Exited,
    /// The exchange itself failed.
    Failed(String),
}

impl fmt::Display for NoStart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => write!(f, "the start was cancelled"),
            Self::Silent => write!(f, "the program didn't ask for a launch pass in time"),
            Self::NotAChallenge => {
                write!(f, "the program didn't ask for a launch pass as it should")
            }
            Self::Exited => write!(f, "the program exited while it was starting"),
            Self::Failed(e) => write!(f, "the launch check failed: {e}"),
        }
    }
}

/// Completes once the product has exited. A failed check of that counts as
/// still running: the time limits end the wait.
async fn exited(process: &mut dyn Process) {
    loop {
        tokio::time::sleep(POLL).await;
        if matches!(process.is_running(), Ok(false)) {
            return;
        }
    }
}

/// Carries one challenge out and its answer back. `track` is the one in the
/// build's signed record.
pub async fn answer(
    process: &mut dyn Process,
    pipes: Pipes,
    track: &Track,
    issuer: &dyn PassIssuer,
    cancel: &Cancel,
    limits: &Limits,
) -> Answered {
    match exchange(process, pipes, track, issuer, cancel, limits).await {
        Ok(answered) => answered,
        Err(reason) => {
            // Never left running without an answer. One that can't be
            // stopped still can't start: its pipes are closed.
            let _ = process.stop();
            Answered::Stopped(reason)
        }
    }
}

async fn exchange(
    process: &mut dyn Process,
    pipes: Pipes,
    track: &Track,
    issuer: &dyn PassIssuer,
    cancel: &Cancel,
    limits: &Limits,
) -> Result<Answered, NoStart> {
    let Pipes { mut output, input } = pipes;
    let (send, first_line) = oneshot::channel();
    // These pipes have no read timeout, so a thread reads. It goes on to
    // throw away whatever the product prints later: a full pipe would block
    // it. It ends when the product and everything it started have closed
    // their end.
    std::thread::Builder::new()
        .name("buildmed-product-output".into())
        .spawn(move || {
            let challenge = read_challenge(&mut output);
            let _ = send.send((challenge, Instant::now()));
            let _ = io::copy(&mut output, &mut io::sink());
        })
        .map_err(|e| NoStart::Failed(e.to_string()))?;

    let (challenge, asked) = tokio::select! {
        biased;
        () = cancel.cancelled() => return Err(NoStart::Cancelled),
        line = first_line => line.map_err(|_| NoStart::NotAChallenge)?,
        () = tokio::time::sleep(limits.challenge) => return Err(NoStart::Silent),
        () = exited(process) => return Err(NoStart::Exited),
    };
    let result = match challenge {
        None => return Err(NoStart::NotAChallenge),
        Some(Challenge::OtherVersion) => Err(Refusal::UpdateHub),
        Some(Challenge::Nonce(nonce)) => {
            let request = PassRequest {
                product: track.product.clone(),
                track: track.name(),
                nonce,
            };
            let deadline = asked + limits.answer;
            tokio::select! {
                biased;
                () = cancel.cancelled() => Err(Refusal::Cancelled),
                pass = tokio::time::timeout_at(deadline, issuer.issue(&request, deadline)) => {
                    pass.unwrap_or(Err(Refusal::Offline))
                }
            }
        }
    };
    match result {
        Ok(pass) => {
            // The product left while the portal was asked, if this fails.
            send_line(input, "pass", &pass.0).map_err(|_| NoStart::Exited)?;
            Ok(Answered::Pass)
        }
        Err(refusal) => {
            // A product that is already gone was refused all the same.
            let _ = send_line(input, "refused", refusal.reason());
            Ok(Answered::Refused(refusal))
        }
    }
}

/// Writes the one answer and closes the pipe. It is far smaller than the
/// pipe's buffer and the only thing ever written, so it can't block.
fn send_line(mut input: PipeWriter, kind: &str, value: &str) -> io::Result<()> {
    input.write_all(format!("{kind} {value}\n").as_bytes())?;
    input.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONCE: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";

    fn first_line(bytes: &[u8]) -> Option<Challenge> {
        read_challenge(&mut &bytes[..])
    }

    #[test]
    fn a_challenge_is_read_to_its_first_line_break() {
        let nonce = || Some(Challenge::Nonce(Nonce(NONCE.into())));
        let line = format!("buildmed-launch 1 {NONCE}\n");
        assert_eq!(line.len(), 62);
        assert_eq!(first_line(line.as_bytes()), nonce());
        // Whatever follows is ignored.
        assert_eq!(first_line(format!("{line}more\n").as_bytes()), nonce());
        // However the bytes arrive.
        struct Slow<'a>(&'a [u8]);
        impl Read for Slow<'_> {
            fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
                let Some((first, rest)) = self.0.split_first() else {
                    return Ok(0);
                };
                out[0] = *first;
                self.0 = rest;
                Ok(1)
            }
        }
        assert_eq!(read_challenge(&mut Slow(line.as_bytes())), nonce());
    }

    #[test]
    fn anything_else_isnt_a_challenge() {
        let last_bits = format!("{}9", &NONCE[..42]);
        for bad in [
            String::new(),
            "\n".into(),
            NONCE.into(),
            // No line break, or not within the limit.
            format!("buildmed-launch 1 {NONCE}"),
            format!("buildmed-launch 1 {NONCE}{}\n", " ".repeat(128)),
            format!("buildmed-launch 1 {NONCE}\r\n"),
            format!("buildmed-launch 1 {NONCE} \n"),
            format!("buildmed-launch 1  {NONCE}\n"),
            format!(" buildmed-launch 1 {NONCE}\n"),
            format!("Buildmed-launch 1 {NONCE}\n"),
            format!("starting\nbuildmed-launch 1 {NONCE}\n"),
            "buildmed-launch 1 \n".into(),
            "buildmed-launch 1\n".into(),
            format!("buildmed-launch 1 {}\n", &NONCE[..42]),
            format!("buildmed-launch 1 {NONCE}A\n"),
            format!("buildmed-launch 1 {}=\n", &NONCE[..42]),
            format!("buildmed-launch 1 {}+\n", &NONCE[..42]),
            // Unused bits that aren't zero.
            format!("buildmed-launch 1 {last_bits}\n"),
            // Not a number, or this version's number written another way.
            format!("buildmed-launch x {NONCE}\n"),
            format!("buildmed-launch 01 {NONCE}\n"),
            format!("buildmed-launch +2 {NONCE}\n"),
            format!("buildmed-launch  {NONCE}\n"),
            "buildmed-launch 2\n".into(),
        ] {
            assert_eq!(first_line(bad.as_bytes()), None, "{bad:?}");
        }
        assert_eq!(first_line(b"buildmed-launch 1 \xff\n"), None);
        for other in [
            "buildmed-launch 2 x\n",
            "buildmed-launch 0 \n",
            "buildmed-launch 10 a b\n",
        ] {
            assert_eq!(
                first_line(other.as_bytes()),
                Some(Challenge::OtherVersion),
                "{other:?}"
            );
        }
    }

    #[test]
    fn only_a_pass_shaped_text_is_taken() {
        let parse = |t: &str| LaunchPass::parse(t.to_owned()).is_some();
        assert!(parse("a.b-_.C9"));
        assert!(parse(&format!("a.b.{}", "c".repeat(MAX_PASS - 4))));
        for bad in [
            "",
            "a.b",
            "a.b.c.d",
            ".b.c",
            "a..c",
            "a.b.",
            "a.b.c\n",
            "a.b.c\nrefused x",
            "a.b.c d",
            "a.b.c=",
            "a.b.é",
        ] {
            assert!(!parse(bad), "{bad:?}");
        }
        assert!(!parse(&format!("a.b.{}", "c".repeat(MAX_PASS - 3))));
    }

    #[test]
    fn a_reason_fits_the_answer_line() {
        for (error, refusal) in [
            ("no_licence", Refusal::NoLicence),
            ("development_not_included", Refusal::DevelopmentNotIncluded),
            ("rate_limited", Refusal::RateLimited),
            ("sign_in_required", Refusal::SignInRequired),
            ("unavailable", Refusal::Unavailable),
            ("invalid_request", Refusal::Other("invalid_request".into())),
        ] {
            assert_eq!(Refusal::from_portal(error), Some(refusal.clone()));
            assert_eq!(refusal.reason(), error);
        }
        for bad in ["", "No", "a b", "a\n", "a1", &"a".repeat(33)] {
            assert_eq!(Refusal::from_portal(bad), None, "{bad:?}");
        }
        for refusal in [
            Refusal::Offline,
            Refusal::ClockWrong,
            Refusal::Cancelled,
            Refusal::UpdateHub,
        ] {
            let reason = refusal.reason();
            assert!(reason.len() <= MAX_REASON);
            assert!(reason.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'));
        }
    }

    // ---- The exchange, with a scripted product ----

    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use crate::launch::ExitCode;
    use crate::record::{Arch, Os};

    /// A product that is only its two pipe ends, played by the test.
    struct Product {
        output: Option<PipeWriter>,
        input: PipeReader,
        process: Fake,
    }

    #[derive(Clone, Default)]
    struct Fake {
        exited: Arc<AtomicBool>,
        stopped: Arc<AtomicBool>,
    }

    impl Process for Fake {
        fn wait(&mut self) -> io::Result<ExitCode> {
            unreachable!("the exchange never waits for the exit")
        }
        fn is_running(&mut self) -> io::Result<bool> {
            Ok(!self.exited.load(Ordering::SeqCst))
        }
        fn stop(&mut self) -> io::Result<()> {
            self.stopped.store(true, Ordering::SeqCst);
            Ok(())
        }
    }

    fn product() -> (Product, Pipes) {
        let (their_input, input) = io::pipe().unwrap();
        let (output, their_output) = io::pipe().unwrap();
        let product = Product {
            output: Some(their_output),
            input: their_input,
            process: Fake::default(),
        };
        (product, Pipes { output, input })
    }

    impl Product {
        fn say(&mut self, text: &str) {
            let output = self.output.as_mut().unwrap();
            output.write_all(text.as_bytes()).unwrap();
        }

        /// Everything the hub answered. It returns only once the hub has
        /// closed its end.
        fn heard(mut self) -> String {
            let mut text = String::new();
            self.input.read_to_string(&mut text).unwrap();
            text
        }
    }

    /// Answers what it is told to, and keeps what it was asked.
    struct Issuer {
        answer: fn() -> Result<LaunchPass, Refusal>,
        never: bool,
        asked: Mutex<Vec<PassRequest>>,
        reached: tokio::sync::Notify,
    }

    impl Issuer {
        fn new(answer: fn() -> Result<LaunchPass, Refusal>) -> Self {
            Self {
                answer,
                never: false,
                asked: Mutex::default(),
                reached: tokio::sync::Notify::new(),
            }
        }
    }

    impl PassIssuer for Issuer {
        fn signed_in(&self) -> bool {
            true
        }
        fn issue<'a>(
            &'a self,
            request: &'a PassRequest,
            _: Instant,
        ) -> Pin<Box<dyn Future<Output = Result<LaunchPass, Refusal>> + Send + 'a>> {
            self.asked.lock().unwrap().push(request.clone());
            self.reached.notify_one();
            Box::pin(async {
                if self.never {
                    std::future::pending::<()>().await;
                }
                (self.answer)()
            })
        }
    }

    fn good() -> Result<LaunchPass, Refusal> {
        Ok(LaunchPass::parse("aa.bb.cc".into()).unwrap())
    }

    fn track() -> Track {
        Track {
            product: ProductId::parse("medsim").unwrap(),
            channel: crate::id::Channel::parse("development").unwrap(),
            os: Os::Windows,
            arch: Arch::X86_64,
        }
    }

    fn short() -> Limits {
        Limits {
            challenge: Duration::from_millis(400),
            answer: Duration::from_millis(400),
        }
    }

    async fn run(product: &Product, pipes: Pipes, issuer: &Issuer, cancel: &Cancel) -> Answered {
        let mut process = product.process.clone();
        answer(&mut process, pipes, &track(), issuer, cancel, &short()).await
    }

    fn challenge() -> String {
        format!("buildmed-launch 1 {NONCE}\n")
    }

    #[tokio::test]
    async fn a_pass_for_the_nonce_goes_back_and_the_pipe_closes() {
        let (mut product, pipes) = product();
        product.say(&challenge());
        let issuer = Issuer::new(good);
        let answered = run(&product, pipes, &issuer, &Cancel::default()).await;
        assert_eq!(answered, Answered::Pass);
        assert!(!product.process.stopped.load(Ordering::SeqCst));
        assert_eq!(
            *issuer.asked.lock().unwrap(),
            [PassRequest {
                product: ProductId::parse("medsim").unwrap(),
                track: "development/windows-x86_64".into(),
                nonce: Nonce(NONCE.into()),
            }]
        );
        // What it prints from now on is read, however much, so it never blocks.
        let mut output = product.output.take().unwrap();
        let printed = tokio::task::spawn_blocking(move || {
            for _ in 0..64 {
                output.write_all(&[b'x'; 64 * 1024]).unwrap();
            }
        });
        tokio::time::timeout(Duration::from_secs(20), printed)
            .await
            .expect("the output is drained")
            .unwrap();
        assert_eq!(product.heard(), "pass aa.bb.cc\n");
    }

    #[tokio::test]
    async fn every_refusal_reaches_the_product() {
        for (answer, line) in [
            (
                (|| Err(Refusal::NoLicence)) as fn() -> _,
                "refused no_licence\n",
            ),
            (|| Err(Refusal::ClockWrong), "refused offline\n"),
        ] {
            let (mut product, pipes) = product();
            product.say(&challenge());
            let answered = run(&product, pipes, &Issuer::new(answer), &Cancel::default()).await;
            assert_eq!(answered, Answered::Refused(answer().err().unwrap()));
            assert!(!product.process.stopped.load(Ordering::SeqCst));
            assert_eq!(product.heard(), line);
        }
        // A newer product: the portal isn't asked.
        let (mut product, pipes) = product();
        product.say("buildmed-launch 2 something else\n");
        let issuer = Issuer::new(good);
        let answered = run(&product, pipes, &issuer, &Cancel::default()).await;
        assert_eq!(answered, Answered::Refused(Refusal::UpdateHub));
        assert!(issuer.asked.lock().unwrap().is_empty());
        assert_eq!(product.heard(), "refused update_hub\n");
    }

    #[tokio::test]
    async fn a_portal_that_never_answers_still_ends_in_an_answer() {
        let (mut product, pipes) = product();
        product.say(&challenge());
        let mut issuer = Issuer::new(good);
        issuer.never = true;
        let answered = run(&product, pipes, &issuer, &Cancel::default()).await;
        assert_eq!(answered, Answered::Refused(Refusal::Offline));
        assert_eq!(product.heard(), "refused offline\n");
    }

    #[tokio::test]
    async fn cancel_answers_a_challenge_and_stops_a_product_without_one() {
        let (mut product, pipes) = product();
        product.say(&challenge());
        let mut issuer = Issuer::new(good);
        issuer.never = true;
        let cancel = Cancel::default();
        let (answered, ()) = tokio::join!(run(&product, pipes, &issuer, &cancel), async {
            issuer.reached.notified().await;
            cancel.cancel();
        });
        assert_eq!(answered, Answered::Refused(Refusal::Cancelled));
        assert_eq!(product.heard(), "refused cancelled\n");

        let (product, pipes) = self::product();
        let answered = run(&product, pipes, &issuer, &cancel).await;
        assert_eq!(answered, Answered::Stopped(NoStart::Cancelled));
        assert!(product.process.stopped.load(Ordering::SeqCst));
        assert_eq!(product.heard(), "");
    }

    #[tokio::test]
    async fn a_product_that_doesnt_ask_is_stopped_unanswered() {
        static CASES: AtomicUsize = AtomicUsize::new(0);
        let case = |act: fn(&mut Product), expected: NoStart| async move {
            let (mut product, pipes) = product();
            act(&mut product);
            let issuer = Issuer::new(good);
            let answered = run(&product, pipes, &issuer, &Cancel::default()).await;
            assert_eq!(answered, Answered::Stopped(expected));
            assert!(product.process.stopped.load(Ordering::SeqCst));
            assert!(issuer.asked.lock().unwrap().is_empty());
            assert_eq!(product.heard(), "");
            CASES.fetch_add(1, Ordering::SeqCst);
        };
        case(|_| (), NoStart::Silent).await;
        case(
            |p| p.say(&format!("loading\n{}", challenge())),
            NoStart::NotAChallenge,
        )
        .await;
        case(|p| drop(p.output.take()), NoStart::NotAChallenge).await;
        // Its handle says it's gone, though something keeps the pipe open.
        case(
            |p| p.process.exited.store(true, Ordering::SeqCst),
            NoStart::Exited,
        )
        .await;
        assert_eq!(CASES.load(Ordering::SeqCst), 4);
    }

    #[tokio::test]
    async fn a_product_that_left_before_its_pass_didnt_start() {
        let (mut product, pipes) = product();
        product.say(&challenge());
        let process = product.process.clone();
        // Its end of the input is gone, so the pass has nobody to go to.
        drop(product);
        let issuer = Issuer::new(good);
        let mut same = process.clone();
        let cancel = Cancel::default();
        let answered = answer(&mut same, pipes, &track(), &issuer, &cancel, &short()).await;
        assert_eq!(answered, Answered::Stopped(NoStart::Exited));
    }
}
