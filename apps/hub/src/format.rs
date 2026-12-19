//! Sizes and times as players read them.

/// Bytes in binary units with Windows' labels (KB, MB, GB, TB), as Explorer
/// shows them: three significant figures, never "NaN" or a raw count.
pub fn bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["bytes", "KB", "MB", "GB", "TB"];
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
    let text = if value >= 100.0 {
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
