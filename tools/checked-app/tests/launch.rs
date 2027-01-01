//! The hub's half of the launch check against a real process: real pipes, a
//! real exit code, and a signature the program checks itself.

use std::path::PathBuf;
use std::pin::Pin;
use std::time::{Duration, Instant};

use checked_app::{TRACK, sign, test_key};
use ed25519_compact::{KeyPair, Seed};
use hub_engine::download::Track;
use hub_engine::id::{Channel, ProductId};
use hub_engine::launch::pass::{
    Answered, LaunchPass, Limits, NoStart, PassIssuer, PassRequest, REFUSED_EXIT, Refusal, answer,
};
use hub_engine::launch::{OsSpawner, Plan, Process, Spawn};
use hub_engine::record::{Arch, Os};

/// Makes the pass for a nonce, or says why not.
struct Issuer(fn(&str) -> Result<String, Refusal>);

impl PassIssuer for Issuer {
    fn signed_in(&self) -> bool {
        true
    }
    fn issue<'a>(
        &'a self,
        request: &'a PassRequest,
        _: tokio::time::Instant,
    ) -> Pin<Box<dyn Future<Output = Result<LaunchPass, Refusal>> + Send + 'a>> {
        let made = (self.0)(request.nonce.as_str());
        Box::pin(async move { made.map(|pass| LaunchPass::parse(pass).unwrap()) })
    }
}

fn good(nonce: &str) -> Result<String, Refusal> {
    Ok(sign(&test_key(), TRACK, nonce))
}

struct Run {
    answered: Answered,
    code: Option<i32>,
    started: bool,
}

async fn run(name: &str, mode: Option<&str>, issue: fn(&str) -> Result<String, Refusal>) -> Run {
    let dir = std::env::temp_dir();
    let file = dir.join(format!("checked-app-{}-{name}", std::process::id()));
    let _ = std::fs::remove_file(&file);
    let mut arguments = vec![file.to_str().unwrap().to_owned()];
    arguments.extend(mode.map(str::to_owned));
    let started = OsSpawner
        .spawn(&Plan {
            program: PathBuf::from(env!("CARGO_BIN_EXE_checked-app")),
            arguments,
            working_directory: dir,
            path: std::env::var_os("PATH"),
            check: true,
        })
        .unwrap();
    let mut process: Box<dyn Process> = started.process;
    // What the portal is asked is tested in the engine; here only the nonce matters.
    let track = Track {
        product: ProductId::parse("checked-app").unwrap(),
        channel: Channel::parse("development").unwrap(),
        os: Os::Windows,
        arch: Arch::X86_64,
    };
    let limits = Limits {
        challenge: Duration::from_secs(10),
        ..Limits::default()
    };
    let answered = answer(
        process.as_mut(),
        started.pipes.unwrap(),
        &track,
        &Issuer(issue),
        &Default::default(),
        &limits,
    )
    .await;
    let code = process.wait().unwrap().code;
    let started = std::fs::remove_file(&file).is_ok();
    Run {
        answered,
        code,
        started,
    }
}

#[tokio::test]
async fn it_starts_with_a_good_pass() {
    let run = run("good", None, good).await;
    assert_eq!(run.answered, Answered::Pass);
    assert_eq!((run.code, run.started), (Some(0), true));
}

#[tokio::test]
async fn it_never_starts_without_one() {
    type Issue = fn(&str) -> Result<String, Refusal>;
    let refused: [(&str, Issue, Answered); 5] = [
        (
            "no-licence",
            |_| Err(Refusal::NoLicence),
            Answered::Refused(Refusal::NoLicence),
        ),
        (
            "other-key",
            |n| Ok(sign(&KeyPair::from_seed(Seed::new([8; 32])), TRACK, n)),
            Answered::Pass,
        ),
        (
            "other-track",
            |n| Ok(sign(&test_key(), "stable/test", n)),
            Answered::Pass,
        ),
        (
            "other-start",
            |_| {
                Ok(sign(
                    &test_key(),
                    TRACK,
                    "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8",
                ))
            },
            Answered::Pass,
        ),
        ("nonsense", |_| Ok("a.b.c".into()), Answered::Pass),
    ];
    for (name, issue, answered) in refused {
        let run = run(name, None, issue).await;
        assert_eq!(run.answered, answered, "{name}");
        assert_eq!(
            (run.code, run.started),
            (Some(REFUSED_EXIT), false),
            "{name}"
        );
    }
    let run = run("newer", Some("newer"), good).await;
    assert_eq!(run.answered, Answered::Refused(Refusal::UpdateHub));
    assert_eq!((run.code, run.started), (Some(REFUSED_EXIT), false));
}

#[tokio::test]
async fn a_program_that_asks_wrongly_is_stopped() {
    for (mode, reasons) in [
        ("banner", &[NoStart::NotAChallenge][..]),
        // Which of the two is seen first is a matter of timing.
        ("crash", &[NoStart::NotAChallenge, NoStart::Exited]),
        ("silent", &[NoStart::Silent]),
    ] {
        let begun = Instant::now();
        let run = run(mode, Some(mode), good).await;
        let Answered::Stopped(reason) = &run.answered else {
            panic!("{mode}: {:?}", run.answered)
        };
        assert!(reasons.contains(reason), "{mode}: {reason:?}");
        assert!(!run.started, "{mode}");
        assert!(
            begun.elapsed() < Duration::from_secs(30),
            "{mode} was left running"
        );
    }
}
