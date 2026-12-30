//! Sizes and times as players read them.

/// Bytes in binary units with Windows' labels (KB, MB, GB, TB, PB), as
/// Explorer shows them: three significant figures, never "NaN" or a raw
/// count. Past 1,000 PB the whole number gets separators.
pub fn bytes(n: u64) -> String {
    const UNITS: [&str; 6] = ["bytes", "KB", "MB", "GB", "TB", "PB"];
    if n < 1024 {
        return if n == 1 {
            "1 byte".into()
        } else {
            format!("{n} bytes")
        };
    }
    let mut value = n as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    let text = if value >= 1000.0 {
        grouped(value.round() as u64)
    } else if value >= 100.0 {
        format!("{value:.0}")
    } else if value >= 10.0 {
        format!("{value:.1}")
    } else {
        format!("{value:.2}")
    };
    format!("{text} {}", UNITS[unit])
}

/// Whole percent, never 100 until done, never past it.
pub fn percent(done: u64, total: u64) -> u32 {
    if total == 0 {
        return 0;
    }
    let p = (done.min(total) as f64 / total as f64 * 100.0).floor() as u32;
    if done < total { p.min(99) } else { 100 }
}

/// "at 01:01 (00:01 UTC)" or "tomorrow at 01:01 (00:01 UTC)", in the
/// player's time zone, for a Unix time.
pub fn resume_time(unix: u64) -> String {
    let date = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(unix as f64 * 1000.0));
    let today = js_sys::Date::new_0();
    let local = format!("{:02}:{:02}", date.get_hours(), date.get_minutes());
    let utc = format!(
        "{:02}:{:02} UTC",
        date.get_utc_hours(),
        date.get_utc_minutes()
    );
    let same_day = date.to_date_string() == today.to_date_string();
    if same_day {
        format!("at {local} ({utc})")
    } else {
        format!("tomorrow at {local} ({utc})")
    }
}

/// "30 March 2027", in the hub's English and the player's time zone.
pub fn date(unix: i64) -> String {
    let date = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(unix as f64 * 1000.0));
    let options = js_sys::Object::new();
    for (name, value) in [("day", "numeric"), ("month", "long"), ("year", "numeric")] {
        let _ = js_sys::Reflect::set(&options, &name.into(), &value.into());
    }
    date.to_locale_date_string("en-GB", &options).into()
}

/// A count of things, with separators past 999: 1,284.
pub fn count(n: u64) -> String {
    grouped(n)
}

/// A whole number with comma separators: 16,384.
fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_read_like_explorer_at_the_edges() {
        assert_eq!(bytes(0), "0 bytes");
        assert_eq!(bytes(1), "1 byte");
        assert_eq!(bytes(1023), "1023 bytes");
        assert_eq!(bytes(1024), "1.00 KB");
        assert_eq!(bytes(6_815_744), "6.50 MB");
        assert_eq!(bytes(1_319_413_953_331), "1.20 TB");
        assert_eq!(bytes(18_446_744_073_709_551), "16.4 PB");
        assert_eq!(bytes(u64::MAX), "16,384 PB");
    }

    #[test]
    fn counts_get_separators() {
        assert_eq!(count(0), "0");
        assert_eq!(count(999), "999");
        assert_eq!(count(1_284), "1,284");
    }
}
