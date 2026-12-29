//! UTC timestamps shared by backlog and streaming ingestion.

/// Parse the four-digit-year UTC wire format. Both feeds truncate fractional
/// seconds to milliseconds but reject junk even beyond millisecond precision.
pub(crate) fn parse_utc_ms(value: &str) -> Option<i64> {
    let (date, time) = value.strip_suffix('Z')?.split_once('T')?;
    let (year, rest) = date.split_once('-')?;
    let (month, day) = rest.split_once('-')?;
    let year = digits(year, 4)?;
    let month = digits(month, 2)?;
    let day = digits(day, 2)?;
    let days = days_from_civil(year, month, day)?;

    let (hour, rest) = time.split_once(':')?;
    let (minute, seconds) = rest.split_once(':')?;
    let hour = digits(hour, 2)?;
    let minute = digits(minute, 2)?;
    let (second, millis) = match seconds.split_once('.') {
        None => (seconds, 0),
        Some((_, "")) => return None,
        Some((second, fraction)) => {
            let mut millis = 0;
            let mut place = 100;
            for byte in fraction.bytes() {
                millis += digit(byte)? * place;
                place /= 10;
            }
            (second, millis)
        }
    };
    let second = digits(second, 2)?;
    if hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    // Years 0000..=9999 fit comfortably in i64 Unix milliseconds.
    Some((days * 86_400 + hour * 3_600 + minute * 60 + second) * 1_000 + millis)
}

fn digit(byte: u8) -> Option<i64> {
    byte.is_ascii_digit().then(|| i64::from(byte - b'0'))
}

fn digits(field: &str, width: usize) -> Option<i64> {
    if field.len() != width {
        return None;
    }
    field
        .bytes()
        .try_fold(0, |acc, byte| Some(acc * 10 + digit(byte)?))
}

fn days_from_civil(year: i64, month: i64, day: i64) -> Option<i64> {
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if year % 400 == 0 || (year % 4 == 0 && year % 100 != 0) => 29,
        2 => 28,
        _ => return None,
    };
    if !(1..=max_day).contains(&day) {
        return None;
    }

    let adjusted_year = year - i64::from(month <= 2);
    let era = adjusted_year.div_euclid(400);
    let year_of_era = adjusted_year - era * 400;
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    Some(era * 146_097 + day_of_era - 719_468)
}

#[cfg(test)]
mod tests {
    use super::parse_utc_ms;

    #[test]
    fn fractions_are_padded_or_truncated_without_rounding() {
        for (suffix, millis) in [("", 0), (".1", 100), (".04", 40), (".123999999999", 123)] {
            assert_eq!(
                parse_utc_ms(&format!("1970-01-01T00:00:00{suffix}Z")),
                Some(millis)
            );
        }
        assert_eq!(parse_utc_ms("1969-12-31T23:59:59.9999Z"), Some(-1));
    }

    #[test]
    fn layout_and_calendar_constraints_apply_to_both_feeds() {
        assert!(parse_utc_ms("2000-02-29T23:59:59Z").is_some());
        assert!(parse_utc_ms("0000-02-29T00:00:00Z").is_some());
        for stamp in [
            "1900-02-29T12:00:00Z",
            "2024-01-01T00:00:00.Z",
            "2024-01-01T00:00:00.123456789xZ",
            "2024-01-01T24:00:00Z",
            "2024-+1-01T00:00:00Z",
            "2024-01-01T00:00:00+00:00",
            "2024-01-01T00:00:éZ",
        ] {
            assert_eq!(parse_utc_ms(stamp), None, "{stamp}");
        }
    }
}
