//! Datas sem dependência externa: tudo em UTC, milissegundos desde 1970.

use std::time::{SystemTime, UNIX_EPOCH};

/// Agora, em milissegundos desde 1970 (UTC).
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// Dias desde 1970-01-01 para (ano, mês, dia). Algoritmo de Howard Hinnant.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

/// (ano, mês, dia) para dias desde 1970-01-01.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year.rem_euclid(400);
    let month = i64::from(month);
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `2026-12-20T16:06:10.123Z`
pub fn rfc3339(ms: i64) -> String {
    let (days, rest) = (ms.div_euclid(86_400_000), ms.rem_euclid(86_400_000));
    let (year, month, day) = civil_from_days(days);
    let (h, m, s, milli) = (
        rest / 3_600_000,
        rest / 60_000 % 60,
        rest / 1_000 % 60,
        rest % 1_000,
    );
    format!("{year:04}-{month:02}-{day:02}T{h:02}:{m:02}:{s:02}.{milli:03}Z")
}

/// `2026-12-20 16:06:10 UTC`, para mostrar na tela.
pub fn display(ms: i64) -> String {
    let text = rfc3339(ms);
    format!("{} {} UTC", &text[..10], &text[11..19])
}

/// Lê um instante: duração para trás a partir de `now` (`30m`, `24h`,
/// `7d`, `2w`) ou data UTC (`2026-12-01`, `2026-12-01T10:00`,
/// `2026-12-01T10:00:00Z`).
pub fn parse_instant(text: &str, now: i64) -> Option<i64> {
    let text = text.trim();
    if let Some(unit) = text.chars().last().filter(char::is_ascii_alphabetic)
        && text[..text.len() - 1].chars().all(|c| c.is_ascii_digit())
        && text.len() > 1
    {
        let amount: i64 = text[..text.len() - 1].parse().ok()?;
        let ms = match unit {
            's' => 1_000,
            'm' => 60_000,
            'h' => 3_600_000,
            'd' => 86_400_000,
            'w' => 7 * 86_400_000,
            _ => return None,
        };
        return now.checked_sub(amount.checked_mul(ms)?);
    }
    let text = text.strip_suffix('Z').unwrap_or(text);
    let (date, time) = match text.split_once(['T', ' ']) {
        Some((d, t)) => (d, Some(t)),
        None => (text, None),
    };
    let mut parts = date.split('-');
    let year: i64 = parts.next()?.parse().ok()?;
    let month: u32 = parts.next()?.parse().ok()?;
    let day: u32 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let mut seconds = 0i64;
    if let Some(time) = time {
        let mut fields = time.split(':');
        let h: i64 = fields.next()?.parse().ok()?;
        let m: i64 = fields.next().unwrap_or("0").parse().ok()?;
        let s: i64 = fields.next().unwrap_or("0").parse().ok()?;
        if fields.next().is_some() || h > 23 || m > 59 || s > 59 {
            return None;
        }
        seconds = h * 3_600 + m * 60 + s;
    }
    Some((days_from_civil(year, month, day) * 86_400 + seconds) * 1_000)
}

/// `850 ms`, `2.3 s`, `4 min 05 s`.
pub fn human_duration(ms: i64) -> String {
    if ms < 1_000 {
        format!("{ms} ms")
    } else if ms < 60_000 {
        format!("{:.1} s", ms as f64 / 1_000.0)
    } else {
        format!("{} min {:02} s", ms / 60_000, ms / 1_000 % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_dates() {
        assert_eq!(rfc3339(0), "1970-01-01T00:00:00.000Z");
        // 2026-12-20T16:06:10.123Z
        let ms = 1_797_782_770_123;
        assert_eq!(rfc3339(ms), "2026-12-20T16:06:10.123Z");
        assert_eq!(display(ms), "2026-12-20 16:06:10 UTC");
        assert_eq!(rfc3339(951_782_400_000), "2000-02-29T00:00:00.000Z");
    }

    #[test]
    fn parses_instants() {
        let now = 1_797_782_770_123;
        assert_eq!(parse_instant("24h", now), Some(now - 86_400_000));
        assert_eq!(parse_instant("7d", now), Some(now - 7 * 86_400_000));
        assert_eq!(parse_instant("2026-12-20", now), Some(1_797_724_800_000));
        assert_eq!(
            parse_instant("2026-12-20T16:06:10Z", now),
            Some(1_797_782_770_000)
        );
        assert_eq!(
            parse_instant("2026-12-20 16:06", now),
            Some(1_797_782_760_000)
        );
        for bad in ["ontem", "5x", "2026-13-01", "2026-12-20T25:00", "h"] {
            assert_eq!(parse_instant(bad, now), None, "{bad}");
        }
    }

    #[test]
    fn durations() {
        assert_eq!(human_duration(850), "850 ms");
        assert_eq!(human_duration(2_340), "2.3 s");
        assert_eq!(human_duration(245_000), "4 min 05 s");
    }
}
