// SPDX-License-Identifier: AGPL-3.0-only
//! Human-readable formatting of distances, durations, bearings and times.

use serde::{Deserialize, Serialize};
use std::time::Duration;

/// Unit system used for distances and speeds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Units {
    #[default]
    Metric,
    Imperial,
}

impl Units {
    pub fn label(self) -> &'static str {
        match self {
            Units::Metric => "metric",
            Units::Imperial => "imperial",
        }
    }
}

const METERS_PER_MILE: f64 = 1_609.344;
const METERS_PER_FOOT: f64 = 0.3048;

/// Formats a distance in meters, e.g. `850 m`, `1.2 km`, `530 ft`, `3.4 mi`.
pub fn distance(meters: f64, units: Units) -> String {
    if !meters.is_finite() {
        return "unknown".to_owned();
    }
    let meters = meters.max(0.0);
    match units {
        Units::Metric => {
            if meters < 1.0 {
                format!("{:.1} m", meters)
            } else if meters < 1_000.0 {
                format!("{} m", round_to_step(meters))
            } else if meters < 10_000.0 {
                format!("{:.1} km", meters / 1_000.0)
            } else {
                format!("{:.0} km", meters / 1_000.0)
            }
        }
        Units::Imperial => {
            let miles = meters / METERS_PER_MILE;
            if miles < 0.1 {
                format!("{:.0} ft", meters / METERS_PER_FOOT)
            } else if miles < 10.0 {
                format!("{:.1} mi", miles)
            } else {
                format!("{:.0} mi", miles)
            }
        }
    }
}

/// Rounds short distances to a sensible precision (1, 5 or 10 m steps).
fn round_to_step(meters: f64) -> u64 {
    let step = if meters < 20.0 {
        1.0
    } else if meters < 200.0 {
        5.0
    } else {
        10.0
    };
    ((meters / step).round() * step) as u64
}

/// Formats a speed given in meters per second.
pub fn speed(mps: f64, units: Units) -> String {
    match units {
        Units::Metric => format!("{:.1} km/h", mps * 3.6),
        Units::Imperial => format!("{:.1} mph", mps * 3_600.0 / METERS_PER_MILE),
    }
}

/// Formats a duration in seconds, e.g. `45 s`, `12 min`, `1 h 05 min`, `2 d 3 h`.
pub fn duration(seconds: f64) -> String {
    if !seconds.is_finite() || seconds < 0.0 {
        return "unknown".to_owned();
    }
    let total = seconds.round() as u64;
    if total < 60 {
        return format!("{total} s");
    }
    let minutes = total.saturating_add(30) / 60;
    if minutes < 60 {
        return format!("{minutes} min");
    }
    let (hours, minutes) = (minutes / 60, minutes % 60);
    if hours < 24 {
        return format!("{hours} h {minutes:02} min");
    }
    format!("{} d {} h", hours / 24, hours % 24)
}

/// Sixteen-wind compass name for a bearing in degrees.
pub fn compass_point(bearing: f64) -> &'static str {
    const POINTS: [&str; 16] =
        ["N", "NNE", "NE", "ENE", "E", "ESE", "SE", "SSE", "S", "SSW", "SW", "WSW", "W", "WNW", "NW", "NNW"];
    let index = ((bearing.rem_euclid(360.0) / 22.5).round() as usize) % 16;
    POINTS[index]
}

/// `135° SE`
pub fn bearing(bearing: f64) -> String {
    format!("{:.0}° {}", bearing.rem_euclid(360.0), compass_point(bearing))
}

/// Formats how long ago something happened: `just now`, `12 s ago`, `5 min ago`.
pub fn age(elapsed: Duration) -> String {
    let secs = elapsed.as_secs();
    match secs {
        0..=1 => "just now".to_owned(),
        2..=59 => format!("{secs} s ago"),
        60..=3_599 => format!("{} min ago", secs / 60),
        3_600..=86_399 => format!("{} h ago", secs / 3_600),
        _ => format!("{} d ago", secs / 86_400),
    }
}

/// Formats a timestamp in the local time zone as `2026-12-13 14:03:21 CET`.
pub fn local_datetime(ts: jiff::Timestamp) -> String {
    let zoned = ts.to_zoned_datetime(jiff::tz::TimeZone::system());
    zoned.strftime("%Y-%m-%d %H:%M:%S %Z").to_string()
}

/// Formats a timestamp in the local time zone as `14:03`.
pub fn local_time_hm(ts: jiff::Timestamp) -> String {
    let zoned = ts.to_zoned_datetime(jiff::tz::TimeZone::system());
    zoned.strftime("%H:%M").to_string()
}

/// Truncates `text` to at most `max` display columns, appending `…` when cut.
pub fn truncate(text: &str, max: usize) -> String {
    use unicode_width::UnicodeWidthChar;
    let total: usize = text.chars().map(|c| c.width().unwrap_or(0)).sum();
    if total <= max {
        return text.to_owned();
    }
    if max == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut width = 0;
    for c in text.chars() {
        let w = c.width().unwrap_or(0);
        if width + w > max - 1 {
            break;
        }
        width += w;
        out.push(c);
    }
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metric_distances() {
        assert_eq!(distance(0.4, Units::Metric), "0.4 m");
        assert_eq!(distance(13.4, Units::Metric), "13 m");
        assert_eq!(distance(123.0, Units::Metric), "125 m");
        assert_eq!(distance(849.0, Units::Metric), "850 m");
        assert_eq!(distance(1_234.0, Units::Metric), "1.2 km");
        assert_eq!(distance(25_600.0, Units::Metric), "26 km");
        assert_eq!(distance(f64::NAN, Units::Metric), "unknown");
    }

    #[test]
    fn imperial_distances() {
        assert_eq!(distance(100.0, Units::Imperial), "328 ft");
        assert_eq!(distance(1_609.344, Units::Imperial), "1.0 mi");
        assert_eq!(distance(32_186.88, Units::Imperial), "20 mi");
    }

    #[test]
    fn durations() {
        assert_eq!(duration(42.0), "42 s");
        assert_eq!(duration(89.0), "1 min");
        assert_eq!(duration(90.0), "2 min");
        assert_eq!(duration(3_900.0), "1 h 05 min");
        assert_eq!(duration(97_200.0), "1 d 3 h");
        assert_eq!(duration(-1.0), "unknown");
    }

    #[test]
    fn compass() {
        assert_eq!(compass_point(0.0), "N");
        assert_eq!(compass_point(359.0), "N");
        assert_eq!(compass_point(45.0), "NE");
        assert_eq!(compass_point(200.0), "SSW");
        assert_eq!(compass_point(-90.0), "W");
        assert_eq!(bearing(135.2), "135° SE");
    }

    #[test]
    fn speeds_and_ages() {
        assert_eq!(speed(10.0, Units::Metric), "36.0 km/h");
        assert_eq!(speed(10.0, Units::Imperial), "22.4 mph");
        assert_eq!(age(Duration::from_secs(0)), "just now");
        assert_eq!(age(Duration::from_secs(42)), "42 s ago");
        assert_eq!(age(Duration::from_secs(7_200)), "2 h ago");
    }

    #[test]
    fn truncation_respects_width() {
        assert_eq!(truncate("Bordeaux", 20), "Bordeaux");
        assert_eq!(truncate("Bordeaux Saint-Jean", 10), "Bordeaux …");
        assert_eq!(truncate("東京駅前", 5), "東京…");
        assert_eq!(truncate("abc", 0), "");
    }
}
