//! What a report may hold.
//!
//! The hub sends nothing it doesn't know: each report is read into these types
//! and written anew from them. Every text is one of a few fixed words or fits
//! a pattern too narrow for a sentence, a path or an address, and every field
//! that isn't here makes the report malformed. So these types are the whole
//! list of what can leave the PC.

use serde::{Deserialize, Deserializer, Serialize};
use time::{Date, Month};

use super::{MAX_REPORT, Uuid};
use crate::strict;

/// The form this hub knows. A change of any kind gets the next number.
const SCHEMA: u64 = 1;
/// The largest whole number that every JSON reader keeps exactly.
const MAX_NUMBER: u64 = (1 << 53) - 1;

/// What is to become of a file.
#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    Send(Box<Report>),
    /// In a newer form, which a later hub may know.
    Keep,
    /// Written under another ticket, malformed or too long.
    Delete,
}

/// Looks at the file named after `id`, for the one who holds `ticket`.
pub fn judge(bytes: &[u8], id: &Uuid, ticket: &Uuid) -> Verdict {
    // Any form has these two, in this place.
    #[derive(Deserialize)]
    struct Any {
        schema: Number,
        ticket: Uuid,
    }
    if bytes.len() > MAX_REPORT {
        return Verdict::Delete;
    }
    // The fields that `Any` skips aren't looked at, so first all of it.
    let any = std::str::from_utf8(bytes)
        .ok()
        .and_then(|_| strict::from_slice::<Any>(bytes).ok());
    match any {
        Some(any) if any.ticket != *ticket => Verdict::Delete,
        Some(any) if any.schema.0 > SCHEMA => Verdict::Keep,
        Some(any) if any.schema.0 == SCHEMA => match Report::read(bytes) {
            Some(report) if report.id() == id => Verdict::Send(Box::new(report)),
            _ => Verdict::Delete,
        },
        _ => Verdict::Delete,
    }
}

/// One report, by kind.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Report {
    Computer(Computer),
    Speed(Speed),
    Crash(Crash),
    Play(Play),
}

impl Report {
    fn read(bytes: &[u8]) -> Option<Self> {
        #[derive(Deserialize)]
        struct Any {
            kind: Kind,
        }
        let any: Any = strict::from_slice(bytes).ok()?;
        match any.kind {
            Kind::Computer => strict::from_slice(bytes).ok().map(Self::Computer),
            Kind::Speed => strict::from_slice(bytes).ok().map(Self::Speed),
            Kind::Crash => strict::from_slice(bytes)
                .ok()
                .filter(Crash::is_whole)
                .map(Self::Crash),
            Kind::Play => strict::from_slice(bytes).ok().map(Self::Play),
        }
    }

    pub fn id(&self) -> &Uuid {
        match self {
            Self::Computer(r) => &r.id,
            Self::Speed(r) => &r.id,
            Self::Crash(r) => &r.id,
            Self::Play(r) => &r.id,
        }
    }

    pub fn is_crash(&self) -> bool {
        matches!(self, Self::Crash(_))
    }
}

/// A report of one kind: the fields that all have, and its own.
macro_rules! report {
    ($(#[$doc:meta])* $name:ident { $($(#[$attr:meta])* $field:ident: $type:ty,)* }) => {
        $(#[$doc])*
        #[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
        #[serde(deny_unknown_fields)]
        pub struct $name {
            schema: u64,
            /// For this PC only.
            #[serde(skip_serializing)]
            #[allow(dead_code)]
            ticket: Uuid,
            id: Uuid,
            kind: Kind,
            product: Product,
            version: Version,
            commit: Commit,
            /// Random at each start of MedSim. Ties its reports together.
            run: Uuid,
            started_at: Time,
            made_at: Time,
            os: Os,
            arch: Arch,
            $($(#[$attr])* $field: $type,)*
        }
    };
}

report! {
    /// The PC, at the start of a run. MedSim leaves out what it can't tell.
    Computer {
        #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
        card: Option<Card>,
        #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
        processor: Option<Processor>,
        #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
        memory_mib: Option<Number>,
        #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
        system_version: Option<Dotted>,
        #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
        screen: Option<Screen>,
    }
}

report! {
    /// How smoothly a run went, at its end.
    Speed {
        uptime_ms: Number,
        pictures: Number,
        median_ms: Number,
        p95_ms: Number,
        p99_ms: Number,
        worst_us: Number,
        over_33: Number,
        over_50: Number,
        loads: List<Load, 32>,
    }
}

report! {
    /// A run that went wrong, with MedSim's last steps before.
    Crash {
        uptime_ms: Number,
        last: List<Line, 100>,
        what: What,
        /// Of a panic.
        #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
        place: Option<Place>,
        /// Of a freeze.
        #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
        frozen_ms: Option<Number>,
        /// Of a run that MedSim stopped itself.
        #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
        trouble: Option<Trouble>,
    }
}

report! {
    /// One surgery, for players who also said yes to MedSim's own question.
    Play {
        recording: Yes,
        operation: Word,
        length_ms: Number,
        ended: Word,
        milestones: List<Milestone, 64>,
        end: List<Count, 64>,
        settings: List<Setting, 32>,
    }
}

impl Crash {
    /// Whether it has the field that goes with `what`, and no other's.
    fn is_whole(&self) -> bool {
        let has = (
            self.place.is_some(),
            self.frozen_ms.is_some(),
            self.trouble.is_some(),
        );
        has == match self.what {
            What::Panic => (true, false, false),
            What::Freeze => (false, true, false),
            What::Stopped => (false, false, true),
            What::Unfinished => (false, false, false),
        }
    }
}

/// An optional field that is there has a value: `null` isn't one.
fn given<'de, T: Deserialize<'de>, D: Deserializer<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

macro_rules! object {
    ($name:ident { $($(#[$attr:meta])* $field:ident: $type:ty,)* }) => {
        #[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
        #[serde(deny_unknown_fields)]
        struct $name {
            $($(#[$attr])* $field: $type,)*
        }
    };
}

object!(Card {
    name: Device,
    vendor: Number,
    device: Number,
    r#type: CardType,
    interface: Interface,
    #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
    driver: Option<Dotted>,
    #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
    memory_mib: Option<Number>,
});
object!(Processor {
    name: Device,
    #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
    cores: Option<Number>,
});
object!(Screen {
    width: Number,
    height: Number,
    scale_percent: Number,
    #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
    refresh_millihertz: Option<Number>,
});
object!(Load {
    name: Word,
    ms: Number,
});
object!(Line {
    ms: Number,
    event: Word,
    n: List<Signed, 4>,
});
object!(Milestone {
    ms: Number,
    name: Word,
});
object!(Count {
    name: Word,
    n: Number,
});
object!(Setting {
    name: Word,
    value: Value,
});

macro_rules! words {
    ($name:ident { $($variant:ident = $word:literal,)* }) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
        enum $name {
            $(#[serde(rename = $word)] $variant,)*
        }
    };
}

words!(Kind {
    Computer = "computer",
    Speed = "speed",
    Crash = "crash",
    Play = "play",
});
words!(Product {
    MedSim = "medsim",
});
words!(Os {
    Windows = "windows",
    Macos = "macos",
});
words!(Arch {
    X86_64 = "x86_64",
    Aarch64 = "aarch64",
});
words!(CardType {
    Discrete = "discrete",
    Integrated = "integrated",
    Virtual = "virtual",
    Cpu = "cpu",
    Other = "other",
});
words!(Interface {
    Vulkan = "vulkan",
    Dx12 = "dx12",
    Metal = "metal",
    Gl = "gl",
});
words!(What {
    Panic = "panic",
    Freeze = "freeze",
    Stopped = "stopped",
    Unfinished = "unfinished",
});
words!(Trouble {
    CardLost = "card_lost",
    CardMemory = "card_memory",
    NoCard = "no_card",
    Files = "files",
});

/// At most `MAX` values.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(try_from = "Vec<T>")]
struct List<T, const MAX: usize>(Vec<T>);

impl<T, const MAX: usize> TryFrom<Vec<T>> for List<T, MAX> {
    type Error = &'static str;

    fn try_from(list: Vec<T>) -> Result<Self, Self::Error> {
        (list.len() <= MAX).then_some(Self(list)).ok_or("too many")
    }
}

/// Only `true`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(try_from = "bool")]
struct Yes(bool);

impl TryFrom<bool> for Yes {
    type Error = &'static str;

    fn try_from(yes: bool) -> Result<Self, Self::Error> {
        yes.then_some(Self(yes)).ok_or("not recorded with a yes")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(try_from = "u64")]
struct Number(u64);

impl TryFrom<u64> for Number {
    type Error = &'static str;

    fn try_from(n: u64) -> Result<Self, Self::Error> {
        (n <= MAX_NUMBER).then_some(Self(n)).ok_or("too large")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(try_from = "i64")]
struct Signed(i64);

impl TryFrom<i64> for Signed {
    type Error = &'static str;

    fn try_from(n: i64) -> Result<Self, Self::Error> {
        (n.unsigned_abs() <= MAX_NUMBER)
            .then_some(Self(n))
            .ok_or("too large")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(untagged)]
enum Value {
    Word(Word),
    Number(Number),
}

/// A text that fits `$fits`.
macro_rules! text {
    ($(#[$doc:meta])* $name:ident, $fits:expr) => {
        $(#[$doc])*
        #[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
        #[serde(try_from = "String")]
        struct $name(String);

        impl TryFrom<String> for $name {
            type Error = &'static str;

            fn try_from(text: String) -> Result<Self, Self::Error> {
                let fits: fn(&str) -> bool = $fits;
                if fits(&text) {
                    Ok(Self(text))
                } else {
                    Err(concat!("not of the form of a ", stringify!($name)))
                }
            }
        }
    };
}

text!(
    /// A name from a list in MedSim's program. The hub knows the pattern only,
    /// so that a new name needs no new hub.
    Word,
    |text| all(text, 48, |b| is_lower(b) || matches!(b, b'_' | b'.'))
);
text!(
    /// Such as `0.1.0`.
    Version,
    is_version
);
text!(
    /// Of MedSim's source.
    Commit,
    is_commit
);
text!(
    /// `YYYY-MM-DDTHH:MM:SSZ`.
    Time,
    is_time
);
text!(
    /// One to five numbers with dots between them.
    Dotted,
    is_dotted
);
text!(
    /// The name that a graphics card or a processor gives itself. No path, web
    /// or email address fits.
    Device,
    is_device
);
text!(
    /// Where in MedSim's source, or in a library's, a panic was raised.
    Place,
    is_place
);

fn is_lower(b: u8) -> bool {
    b.is_ascii_lowercase() || b.is_ascii_digit()
}

/// 1 to `max` bytes that are all `fine`.
fn all(text: &str, max: usize, fine: fn(u8) -> bool) -> bool {
    (1..=max).contains(&text.len()) && text.bytes().all(fine)
}

fn digits(text: &str, max: usize) -> bool {
    all(text, max, |b| b.is_ascii_digit())
}

fn is_version(text: &str) -> bool {
    text.split('.').count() == 3 && text.split('.').all(|n| digits(n, 5))
}

fn is_commit(text: &str) -> bool {
    text.len() == 40 && all(text, 40, |b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_dotted(text: &str) -> bool {
    let mut groups = text.split('.');
    text.len() <= 32 && groups.clone().count() <= 5 && groups.all(|n| digits(n, 10))
}

fn is_time(text: &str) -> bool {
    let form = |(i, b): (usize, u8)| match i {
        4 | 7 => b == b'-',
        10 => b == b'T',
        13 | 16 => b == b':',
        19 => b == b'Z',
        _ => b.is_ascii_digit(),
    };
    if text.len() != 20 || !text.bytes().enumerate().all(form) {
        return false;
    }
    let part = |at: usize, len: usize| text[at..at + len].parse::<u16>().unwrap_or(u16::MAX);
    let (year, month, day) = (part(0, 4), part(5, 2) as u8, part(8, 2) as u8);
    (1970..=2999).contains(&year)
        && Month::try_from(month)
            .is_ok_and(|month| Date::from_calendar_date(i32::from(year), month, day).is_ok())
        && part(11, 2) < 24
        && part(14, 2) < 60
        && part(17, 2) < 60
}

fn is_device(text: &str) -> bool {
    let fine = |b: u8| {
        b.is_ascii_alphanumeric() || matches!(b, b'(' | b')' | b'+' | b'.' | b',' | b'_' | b'-')
    };
    // "… @ 3.50GHz" is how some processors give their speed.
    let (name, speed) = match text.split_once(" @ ") {
        Some((name, speed)) => (name, Some(speed)),
        None => (text, None),
    };
    let is_speed = |speed: &str| {
        speed
            .strip_suffix("GHz")
            .and_then(|speed| speed.split_once('.'))
            .is_some_and(|(whole, part)| digits(whole, 2) && digits(part, 2))
    };
    text.len() <= 80
        && name.split(' ').all(|group| all(group, 80, fine))
        && name.bytes().any(|b| b.is_ascii_alphabetic())
        && speed.is_none_or(is_speed)
}

fn is_place(text: &str) -> bool {
    if text == "other" {
        return true;
    }
    if text.len() > 160 {
        return false;
    }
    let name = |text: &str| all(text, 160, |b| is_lower(b) || matches!(b, b'_' | b'-'));
    // `<folders>/<file>.rs`, with any number of folders.
    let file = |path: &str| {
        path.strip_suffix(".rs")
            .is_some_and(|path| path.split('/').all(name))
    };
    let mut parts = text.split(':');
    let path = parts.next().unwrap_or_default();
    let numbers: Vec<&str> = parts.collect();
    if !numbers.iter().all(|n| digits(n, 6)) {
        return false;
    }
    if let Some(path) = path.strip_prefix("crates/") {
        return numbers.len() == 2 && file(path);
    }
    let library = |folder: &str| {
        folder
            .rsplit_once('-')
            .is_some_and(|(krate, version)| name(krate) && is_version(version))
    };
    numbers.len() == 1
        && path
            .split_once("/src/")
            .is_some_and(|(folder, path)| library(folder) && file(path))
}

#[cfg(test)]
mod tests;
