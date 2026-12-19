//! The account budget (ADR 0003, #16): `hub-publish` refuses to write
//! anything to R2 that would take the Cloudflare account past a conservative
//! share of the free tier.
//!
//! | What | Free tier | Budget |
//! |---|---|---|
//! | R2 storage | 10 GB-month | under 8 GB, counting what this upload adds |
//! | R2 Class A (PUT, LIST) | 1,000,000 a month | under 500,000 a month, counting this upload's |
//! | R2 Class B (GET, HEAD) | 10,000,000 a month | under 9,000,000 a month, counting this upload's |
//! | KV reads | 100,000 a day | under 80,000 today |
//!
//! The numbers come from Cloudflare's usage analytics through the narrow
//! [`UsageSource`] trait. `hub-publish` holds no Cloudflare API token: the
//! chief of staff runs the GraphQL query in the README (through Executor) and
//! hands the answer over as a file, which [`Usage::from_graphql`] reads, or
//! writes the [`Usage`] file by hand. A reading older than
//! [`Budget::max_age_secs`] is refused.

use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The account's usage, as Cloudflare's analytics report it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Usage {
    /// Unix seconds when the numbers were read.
    pub measured_at: u64,
    /// Bytes stored in R2 across the whole account (payload and metadata).
    pub storage_bytes: u64,
    /// R2 Class A operations this calendar month (UTC), every bucket.
    pub class_a_this_month: u64,
    /// R2 Class B operations this calendar month (UTC), every bucket.
    pub class_b_this_month: u64,
    /// Workers KV reads today (UTC), every namespace.
    pub kv_reads_today: u64,
}

/// Where the usage comes from.
pub trait UsageSource {
    fn usage(&self) -> Result<Usage, String>;
}

/// A usage file: either a [`Usage`] JSON document, or the raw answer to the
/// README's GraphQL query, read with the file's modification time as the
/// time it was measured.
pub struct UsageFile(pub PathBuf);

impl UsageSource for UsageFile {
    fn usage(&self) -> Result<Usage, String> {
        let shown = self.0.display();
        let bytes = std::fs::read(&self.0).map_err(|e| format!("{shown}: {e}"))?;
        let value: Value =
            serde_json::from_slice(&bytes).map_err(|e| format!("{shown} isn't JSON: {e}"))?;
        if value.get("data").is_some() || value.get("errors").is_some() {
            let modified = std::fs::metadata(&self.0)
                .and_then(|m| m.modified())
                .map_err(|e| format!("{shown}: {e}"))?
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(|_| format!("{shown} is dated before 1970"))?
                .as_secs();
            return Usage::from_graphql(&value, modified).map_err(|e| format!("{shown}: {e}"));
        }
        serde_json::from_value(value).map_err(|e| format!("{shown} isn't a usage file: {e}"))
    }
}

/// A fixed reading, for tests.
impl UsageSource for Usage {
    fn usage(&self) -> Result<Usage, String> {
        Ok(*self)
    }
}

/// R2 actions billed as Class B (Cloudflare's R2 pricing page). DeleteObject,
/// DeleteBucket and AbortMultipartUpload are free; every other action, known
/// or not, counts as Class A, which can only over-count.
const CLASS_B: &[&str] = &[
    "HeadBucket",
    "HeadObject",
    "GetObject",
    "UsageSummary",
    "GetBucketEncryption",
    "GetBucketLocation",
    "GetBucketCors",
    "GetBucketLifecycleConfiguration",
];
const FREE: &[&str] = &["DeleteObject", "DeleteBucket", "AbortMultipartUpload"];

impl Usage {
    /// Reads the answer to the README's GraphQL query: aliases `storage`
    /// (`r2StorageAdaptiveGroups`, `max { payloadSize metadataSize }` by
    /// bucket), `operations` (`r2OperationsAdaptiveGroups`, `sum { requests }`
    /// by `actionType`) and `kv` (`kvOperationsAdaptiveGroups`,
    /// `sum { requests }` by `actionType`) on one account. Anything missing
    /// or in `errors` is refused rather than read as zero.
    pub fn from_graphql(value: &Value, measured_at: u64) -> Result<Self, String> {
        if let Some(errors) = value.get("errors").and_then(Value::as_array)
            && !errors.is_empty()
        {
            return Err("the GraphQL answer holds errors".into());
        }
        let accounts = value
            .pointer("/data/viewer/accounts")
            .and_then(Value::as_array)
            .ok_or("no data.viewer.accounts")?;
        let [account] = accounts.as_slice() else {
            return Err("the answer must hold exactly one account".into());
        };
        let groups = |name: &str| {
            account
                .get(name)
                .and_then(Value::as_array)
                .ok_or_else(|| format!("no `{name}` in the answer"))
        };
        let number = |v: Option<&Value>, what: &str| {
            v.and_then(Value::as_u64)
                .ok_or_else(|| format!("a `{what}` that isn't a whole number"))
        };
        let mut storage_bytes = 0u64;
        for g in groups("storage")? {
            storage_bytes += number(g.pointer("/max/payloadSize"), "payloadSize")?
                + number(g.pointer("/max/metadataSize"), "metadataSize")?;
        }
        let (mut class_a, mut class_b) = (0u64, 0u64);
        for g in groups("operations")? {
            let requests = number(g.pointer("/sum/requests"), "requests")?;
            let action = g
                .pointer("/dimensions/actionType")
                .and_then(Value::as_str)
                .ok_or("an operation without an actionType")?;
            if CLASS_B.contains(&action) {
                class_b += requests;
            } else if !FREE.contains(&action) {
                class_a += requests;
            }
        }
        let mut kv_reads = 0u64;
        for g in groups("kv")? {
            let action = g
                .pointer("/dimensions/actionType")
                .and_then(Value::as_str)
                .ok_or("a KV operation without an actionType")?;
            if action == "read" {
                kv_reads += number(g.pointer("/sum/requests"), "requests")?;
            }
        }
        Ok(Self {
            measured_at,
            storage_bytes,
            class_a_this_month: class_a,
            class_b_this_month: class_b,
            kv_reads_today: kv_reads,
        })
    }
}

/// The limits. [`Budget::default`] is ADR 0003's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget {
    pub storage_bytes: u64,
    pub class_a_per_month: u64,
    pub class_b_per_month: u64,
    pub kv_reads_per_day: u64,
    /// The oldest reading accepted, in seconds.
    pub max_age_secs: u64,
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            storage_bytes: 8_000_000_000,
            class_a_per_month: 500_000,
            class_b_per_month: 9_000_000,
            kv_reads_per_day: 80_000,
            max_age_secs: 6 * 3600,
        }
    }
}

/// What an upload or prune is about to add.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Planned {
    pub new_bytes: u64,
    pub class_a: u64,
    pub class_b: u64,
}

/// Why the budget refuses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BudgetError {
    Source(String),
    Stale {
        measured_at: u64,
        now: u64,
    },
    Over {
        what: &'static str,
        used: u64,
        adding: u64,
        limit: u64,
    },
}

impl fmt::Display for BudgetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Source(e) => write!(f, "the account's usage couldn't be read: {e}"),
            Self::Stale { measured_at, now } => write!(
                f,
                "the usage reading is from {measured_at} (Unix seconds), {} minutes before now or \
                 after it; read Cloudflare's usage analytics again",
                now.abs_diff(*measured_at) / 60
            ),
            Self::Over {
                what,
                used,
                adding,
                limit,
            } => write!(
                f,
                "the account budget refuses this: {what} would be {used} + {adding}, and must stay \
                 under {limit} (ADR 0003). Nothing was written; see `hub-publish prune` for storage"
            ),
        }
    }
}

impl std::error::Error for BudgetError {}

impl Budget {
    /// Checks that `planned` keeps the account under every limit, given the
    /// usage `source` reports, at `now` (Unix seconds).
    pub fn check(
        &self,
        source: &dyn UsageSource,
        planned: Planned,
        now: u64,
    ) -> Result<Usage, BudgetError> {
        let usage = source.usage().map_err(BudgetError::Source)?;
        // A little clock skew is allowed; a reading from the future isn't.
        if usage.measured_at > now + 300
            || now.saturating_sub(usage.measured_at) > self.max_age_secs
        {
            return Err(BudgetError::Stale {
                measured_at: usage.measured_at,
                now,
            });
        }
        for (what, used, adding, limit) in [
            (
                "R2 storage in bytes",
                usage.storage_bytes,
                planned.new_bytes,
                self.storage_bytes,
            ),
            (
                "R2 Class A operations this month",
                usage.class_a_this_month,
                planned.class_a,
                self.class_a_per_month,
            ),
            (
                "R2 Class B operations this month",
                usage.class_b_this_month,
                planned.class_b,
                self.class_b_per_month,
            ),
            (
                "KV reads today",
                usage.kv_reads_today,
                0,
                self.kv_reads_per_day,
            ),
        ] {
            if used.saturating_add(adding) >= limit {
                return Err(BudgetError::Over {
                    what,
                    used,
                    adding,
                    limit,
                });
            }
        }
        Ok(usage)
    }
}

/// Reads a usage file at `path`.
pub fn file(path: &Path) -> UsageFile {
    UsageFile(path.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn usage(now: u64) -> Usage {
        Usage {
            measured_at: now,
            storage_bytes: 1_000_000_000,
            class_a_this_month: 1000,
            class_b_this_month: 1000,
            kv_reads_today: 10,
        }
    }

    #[test]
    fn allows_what_fits_and_refuses_what_crosses() {
        let b = Budget::default();
        let now = 1_000_000;
        assert!(b.check(&usage(now), Planned::default(), now).is_ok());
        let e = b
            .check(
                &usage(now),
                Planned {
                    new_bytes: 7_000_000_000,
                    ..Planned::default()
                },
                now,
            )
            .unwrap_err();
        assert!(matches!(e, BudgetError::Over { what, .. } if what.contains("storage")));
        let e = b
            .check(
                &usage(now),
                Planned {
                    class_a: 499_000,
                    ..Planned::default()
                },
                now,
            )
            .unwrap_err();
        assert!(matches!(e, BudgetError::Over { what, .. } if what.contains("Class A")));
        let mut busy = usage(now);
        busy.kv_reads_today = 80_000;
        assert!(matches!(
            b.check(&busy, Planned::default(), now),
            Err(BudgetError::Over {
                what: "KV reads today",
                ..
            })
        ));
        let mut b_heavy = usage(now);
        b_heavy.class_b_this_month = 8_999_999;
        assert!(
            b.check(
                &b_heavy,
                Planned {
                    class_b: 1,
                    ..Planned::default()
                },
                now
            )
            .is_err()
        );
    }

    #[test]
    fn refuses_a_stale_or_future_reading() {
        let b = Budget::default();
        let now = 1_000_000;
        assert!(matches!(
            b.check(&usage(now - 6 * 3600 - 1), Planned::default(), now),
            Err(BudgetError::Stale { .. })
        ));
        assert!(matches!(
            b.check(&usage(now + 301), Planned::default(), now),
            Err(BudgetError::Stale { .. })
        ));
    }

    #[test]
    fn reads_the_graphql_answer() {
        let answer = json!({"data": {"viewer": {"accounts": [{
            "storage": [
                {"max": {"payloadSize": 1000, "metadataSize": 10, "objectCount": 3},
                 "dimensions": {"bucketName": "buildmed-hub-builds"}},
                {"max": {"payloadSize": 5, "metadataSize": 0, "objectCount": 1},
                 "dimensions": {"bucketName": "other"}}
            ],
            "operations": [
                {"sum": {"requests": 7}, "dimensions": {"actionType": "PutObject"}},
                {"sum": {"requests": 2}, "dimensions": {"actionType": "ListObjects"}},
                {"sum": {"requests": 100}, "dimensions": {"actionType": "GetObject"}},
                {"sum": {"requests": 4}, "dimensions": {"actionType": "HeadObject"}},
                {"sum": {"requests": 9}, "dimensions": {"actionType": "DeleteObject"}},
                {"sum": {"requests": 1}, "dimensions": {"actionType": "SomethingNew"}}
            ],
            "kv": [
                {"sum": {"requests": 42}, "dimensions": {"actionType": "read"}},
                {"sum": {"requests": 3}, "dimensions": {"actionType": "write"}}
            ]
        }]}}, "errors": null});
        let u = Usage::from_graphql(&answer, 5).unwrap();
        assert_eq!(
            u,
            Usage {
                measured_at: 5,
                storage_bytes: 1015,
                class_a_this_month: 10,
                class_b_this_month: 104,
                kv_reads_today: 42,
            }
        );
        let mut missing = answer.clone();
        missing["data"]["viewer"]["accounts"][0]
            .as_object_mut()
            .unwrap()
            .remove("kv");
        assert!(Usage::from_graphql(&missing, 5).is_err());
        let errors = json!({"data": null, "errors": [{"message": "no"}]});
        assert!(Usage::from_graphql(&errors, 5).is_err());
    }
}
