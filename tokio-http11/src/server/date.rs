//! HTTP-date の整形
//!
//! サーバーが `Date` ヘッダーを出力するための IMF-fixdate 整形を提供する。

/// RFC 9110 準拠の IMF-fixdate 形式で日付を生成する
///
/// `timestamp` は Unix epoch (1970-01-01 00:00:00 UTC) からの秒数。
/// 例: `Sun, 06 Nov 1994 08:49:37 GMT`
pub fn format_http_date(timestamp: u64) -> String {
    // 日曜日始まりの曜日配列
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];

    // Unix epoch (1970-01-01) は木曜日 (= 4)
    let days_since_epoch = timestamp / 86400;
    let day_of_week = ((days_since_epoch + 4) % 7) as usize;

    let mut remaining_days = days_since_epoch;
    let mut year = 1970u64;
    loop {
        let days_in_year = if is_leap_year(year) { 366 } else { 365 };
        if remaining_days < days_in_year {
            break;
        }
        remaining_days -= days_in_year;
        year += 1;
    }

    let mut month = 1usize;
    loop {
        let days_in_month = days_in_month(year, month);
        if remaining_days < days_in_month {
            break;
        }
        remaining_days -= days_in_month;
        month += 1;
    }
    let day = remaining_days + 1;

    let time_of_day = timestamp % 86400;
    let hour = time_of_day / 3600;
    let minute = (time_of_day % 3600) / 60;
    let second = time_of_day % 60;

    format!(
        "{}, {:02} {} {} {:02}:{:02}:{:02} GMT",
        DAYS[day_of_week],
        day,
        MONTHS[month - 1],
        year,
        hour,
        minute,
        second
    )
}

fn is_leap_year(year: u64) -> bool {
    year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400))
}

fn days_in_month(year: u64, month: usize) -> u64 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_format_http_date_epoch() {
        assert_eq!(format_http_date(0), "Thu, 01 Jan 1970 00:00:00 GMT");
    }

    #[test]
    fn test_format_http_date_rfc_example() {
        assert_eq!(format_http_date(784111777), "Sun, 06 Nov 1994 08:49:37 GMT");
    }

    #[test]
    fn test_format_http_date_leap_day() {
        assert_eq!(format_http_date(951782400), "Tue, 29 Feb 2000 00:00:00 GMT");
    }
}
