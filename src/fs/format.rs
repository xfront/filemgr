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

/// Unix 毫秒 → `2026-11-27 15:15`（与 Win11 列表列一致，始终带年份）。
pub fn format_mtime(ms: i64) -> String {
    if ms <= 0 {
        return String::new();
    }
    let (y, mo, d, h, mi, _sec) = local_fields(ms);
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}")
}

/// 属性对话框用的完整时间。
pub fn format_mtime_full(ms: i64) -> String {
    if ms <= 0 {
        return String::new();
    }
    let (y, mo, d, h, mi, sec) = local_fields(ms);
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{sec:02}")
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
