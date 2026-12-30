//! 大小 / 时间的展示格式（对齐资源管理器的文案习惯）。

/// `1,024` → `1 KB`；目录大小未计算时返回空串（资源管理器也是留空）。
pub fn human_size(bytes: u64, is_dir: bool) -> String {
    if is_dir {
        return String::new();
    }
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut v = bytes as f64;
    let mut u = 0usize;
    while v >= 1024.0 && u + 1 < UNITS.len() {
        v /= 1024.0;
        u += 1;
    }
    let text = if v >= 100.0 {
        format!("{:.0}", v)
    } else if v >= 10.0 {
        format!("{:.1}", v)
    } else {
        format!("{:.2}", v)
    };
    let text = text.trim_end_matches(".0").to_string();
    let whole = if bytes >= 1024 * 1024 {
        // 大于 1 MB 时按千分位分组，与资源管理器一致。
        group_thousands(&text)
    } else {
        text
    };
    format!("{whole} {}", UNITS[u])
}

fn group_thousands(s: &str) -> String {
    let (num, frac) = match s.split_once('.') {
        Some((a, b)) => (a.to_string(), Some(b.to_string())),
        None => (s.to_string(), None),
    };
    let bytes = num.as_bytes();
    let mut out = String::with_capacity(bytes.len() + 4);
    let lead = bytes.len() % 3;
    for (i, b) in bytes.iter().enumerate() {
        if i > 0 && i >= lead && (i - lead) % 3 == 0 {
            out.push(',');
        }
        out.push(*b as char);
    }
    if let Some(f) = frac {
        out.push('.');
        out.push_str(&f);
    }
    out
}

/// 当前界面语言是否用英文的时间/日期习惯。
fn english_in(lang: &str) -> bool {
    lang.to_ascii_lowercase().starts_with("en")
}

/// 12 小时制的小时与上午/下午标记。
fn hour12(h: u32) -> (u32, &'static str) {
    match h {
        0 => (12, "AM"),
        1..=11 => (h, "AM"),
        12 => (12, "PM"),
        _ => (h - 12, "PM"),
    }
}

/// Unix 毫秒 → 列表列时间。中文 `2026-11-27 15:15`，英文 `11/27/2026 3:15 PM`。
pub fn format_mtime(ms: i64) -> String {
    format_mtime_with_lang(ms, &crate::i18n::current_lang())
}

fn format_mtime_with_lang(ms: i64, lang: &str) -> String {
    if ms <= 0 {
        return String::new();
    }
    let (y, mo, d, h, mi, _sec) = local_fields(ms);
    if english_in(lang) {
        let (h, ap) = hour12(h);
        format!("{mo:02}/{d:02}/{y:04} {h:02}:{mi:02} {ap}")
    } else {
        format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}")
    }
}

/// 冲突对话框用的完整时间：中文 `2026年07月09日 星期四 16时30分05秒`，
/// 英文 `Jul 09, 2026 (Thursday) 4:30:05 PM`。
pub fn format_mtime_locale(ms: i64) -> String {
    format_mtime_locale_with_lang(ms, &crate::i18n::current_lang())
}

fn format_mtime_locale_with_lang(ms: i64, lang: &str) -> String {
    if ms <= 0 {
        return String::new();
    }
    let (y, mo, d, h, mi, s) = local_fields(ms);
    let days = days_from_civil(y, mo, d);
    if english_in(lang) {
        let month = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ][(mo - 1) as usize];
        let week = [
            "Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday",
        ][(days + 4).rem_euclid(7) as usize];
        let (h, ap) = hour12(h);
        format!("{month} {d:02}, {y:04} ({week}) {h:02}:{mi:02}:{s:02} {ap}")
    } else {
        let week = ["一", "二", "三", "四", "五", "六", "日"]
            [(days + 3).rem_euclid(7) as usize];
        format!("{y:04}年{mo:02}月{d:02}日 星期{week} {h:02}时{mi:02}分{s:02}秒")
    }
}

/// 公历日期 → 距离 1970-01-01 的天数（1970-01-01 是星期四）。
fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = y - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = m as i32 + if m > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + d as i32 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    (era * 146097 + doe - 719468) as i64
}

/// 属性对话框与预览用的完整时间：中文 `2026-11-27 15:15:09`，
/// 英文 `11/27/2026 3:15:09 PM`。
pub fn format_mtime_full(ms: i64) -> String {
    format_mtime_full_with_lang(ms, &crate::i18n::current_lang())
}

fn format_mtime_full_with_lang(ms: i64, lang: &str) -> String {
    if ms <= 0 {
        return String::new();
    }
    let (y, mo, d, h, mi, sec) = local_fields(ms);
    if english_in(lang) {
        let (h, ap) = hour12(h);
        format!("{mo:02}/{d:02}/{y:04} {h:02}:{mi:02}:{sec:02} {ap}")
    } else {
        format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{sec:02}")
    }
}

/// 当前挂钟毫秒（传输进度估算速度用）。
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 秒数转成简短的剩余时间文案：`1 分 20 秒` / `45 秒`。
pub fn duration_text(secs: u64) -> String {
    if secs < 60 {
        return format!("{secs} 秒");
    }
    let (m, s) = (secs / 60, secs % 60);
    if m < 60 {
        if s == 0 {
            format!("{m} 分")
        } else {
            format!("{m} 分 {s} 秒")
        }
    } else {
        format!("{} 时 {} 分", m / 60, m % 60)
    }
}

/// 年 / 月 / 日 / 时 / 分 / 秒（本地时区）。
fn local_fields(ms: i64) -> (i32, u32, u32, u32, u32, u32) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
        use windows_sys::Win32::System::Time::{
            FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime,
        };
        // FILETIME 起点是 1601-01-01，与 Unix 起点相差 11644473600 秒。
        let hundred_ns = ms as i64 * 10_000 + 116_444_736_000_000_000;
        let ft = FILETIME {
            dwLowDateTime: (hundred_ns & 0xFFFF_FFFF) as u32,
            dwHighDateTime: ((hundred_ns >> 32) & 0xFFFF_FFFF) as u32,
        };
        let mut st = unsafe { std::mem::zeroed::<SYSTEMTIME>() };
        if unsafe { FileTimeToSystemTime(&ft, &mut st) } != 0 {
            let mut local = unsafe { std::mem::zeroed::<SYSTEMTIME>() };
            if unsafe { SystemTimeToTzSpecificLocalTime(std::ptr::null(), &st, &mut local) } != 0 {
                st = local;
            }
            return (
                st.wYear as i32,
                st.wMonth as u32,
                st.wDay as u32,
                st.wHour as u32,
                st.wMinute as u32,
                st.wSecond as u32,
            );
        }
    }
    #[cfg(unix)]
    {
        let secs = ms.div_euclid(1000) as libc::time_t;
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        if !unsafe { libc::localtime_r(&secs, &mut tm) }.is_null() {
            return (
                tm.tm_year + 1900,
                (tm.tm_mon + 1) as u32,
                tm.tm_mday as u32,
                tm.tm_hour as u32,
                tm.tm_min as u32,
                tm.tm_sec as u32,
            );
        }
    }
    // Windows 转换失败或本地时间不可得时的 UTC 兜底。
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    (
        y,
        m,
        d,
        (rem / 3600) as u32,
        ((rem % 3600) / 60) as u32,
        (rem % 60) as u32,
    )
}

/// Howard Hinnant 的 civil_from_days（无依赖的 UTC 日历换算）。
fn civil_from_days(days: i64) -> (i32, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y as i32, m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_format_follows_language() {
        let ms = 1_752_069_005_000i64;
        let zh = format_mtime_with_lang(ms, "zh_CN");
        let en = format_mtime_with_lang(ms, "en_US");
        assert_ne!(zh, en, "不同语言应有不同短格式");
        assert!(zh.contains('-'), "中文短格式用横杠: {zh}");
        assert!(en.contains('/') && (en.contains("AM") || en.contains("PM")), "英文短格式用美式日期+12小时制: {en}");

        let zh_full = format_mtime_full_with_lang(ms, "zh_CN");
        let en_full = format_mtime_full_with_lang(ms, "en_US");
        assert!(zh_full.contains(':') && !zh_full.contains("AM"), "中文完整格式: {zh_full}");
        assert!(en_full.contains('/') && (en_full.contains("AM") || en_full.contains("PM")), "英文完整格式: {en_full}");

        let zh_locale = format_mtime_locale_with_lang(ms, "zh_CN");
        let en_locale = format_mtime_locale_with_lang(ms, "en_US");
        assert!(zh_locale.contains('年') && zh_locale.contains("星期"), "中文本地格式: {zh_locale}");
        assert!(en_locale.contains('(') && (en_locale.contains("AM") || en_locale.contains("PM")), "英文本地格式: {en_locale}");
    }
}
