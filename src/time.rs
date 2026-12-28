//! 時刻と日付の読み書き。表示はすべて手元のタイムゾーンで行う。

use jiff::{Timestamp, ZonedDateTime, civil::Date, tz::TimeZone};

/// Jiraの`2026-12-28T13:52:00.000+0900`形式と、RFC 3339を読む
pub fn parse(text: &str) -> Option<Timestamp> {
    if text.len() < 19 || !text.contains('T') {
        return None;
    }
    Timestamp::strptime("%Y-%m-%dT%H:%M:%S%.f%z", text)
        .ok()
        .or_else(|| text.parse().ok())
}

pub fn local(at: Timestamp) -> ZonedDateTime {
    at.to_zoned_datetime(TimeZone::system())
}

pub fn format(at: Timestamp, format: &str) -> String {
    local(at).strftime(format).to_string()
}

pub fn today() -> Date {
    local(Timestamp::now()).date()
}

/// `2026-12-31`の形だけを受け付ける
pub fn parse_date(text: &str) -> Option<Date> {
    if text.len() != 10 {
        return None;
    }
    Date::strptime("%Y-%m-%d", text).ok()
}

pub fn days(from: Date, to: Date) -> i64 {
    from.duration_until(to).as_hours() / 24
}

/// 今日から`at`の日までさかのぼった日数
pub fn days_ago(at: Timestamp) -> i64 {
    days(local(at).date(), today())
}

pub fn age(at: Timestamp) -> String {
    let seconds = Timestamp::now().as_second() - at.as_second();
    if seconds < 60 {
        return "今".into();
    }
    if seconds < 3600 {
        return format!("{}分", seconds / 60);
    }
    match days_ago(at) {
        ..=0 => format!("{}時間", seconds / 3600),
        1 => "昨日".into(),
        n @ ..7 => format!("{n}日"),
        n @ ..35 => format!("{}週", n / 7),
        n @ ..365 => format!("{}月", n / 30),
        n => format!("{}年", n / 365),
    }
}

pub fn clock(at: Timestamp) -> String {
    match days_ago(at) {
        0 => format(at, "今日 %H:%M"),
        1 => format(at, "昨日 %H:%M"),
        _ => format(at, "%Y-%m-%d %H:%M"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_jira_and_rfc3339() {
        let at = Some(Timestamp::from_second(1_798_433_520).unwrap());
        assert_eq!(parse("2026-12-28T13:52:00.000+0900"), at);
        assert_eq!(parse("2026-12-28T04:52:00Z"), at);
        assert_eq!(parse("2026-12-28"), None);
        assert_eq!(parse("ただの文字列です。Tを含みます。"), None);
    }

    #[test]
    fn dates_are_strict() {
        assert!(parse_date("2026-02-28").is_some());
        for bad in ["", "2026-02-30", "2026/02/28", "2026-2-8", "20260228"] {
            assert_eq!(parse_date(bad), None, "{bad}");
        }
    }
}
