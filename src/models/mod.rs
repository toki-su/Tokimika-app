pub mod content;
pub mod payment;
pub mod plan;
pub mod subscription;
pub mod stats;
pub mod user;

/// Formats kopecks as roubles with two decimals, e.g. `49000` → `"490.00"`.
pub fn format_kopecks(amount: i64) -> String {
    let sign = if amount < 0 { "-" } else { "" };
    let abs = amount.unsigned_abs();
    format!("{sign}{}.{:02}", abs / 100, abs % 100)
}

/// Human-friendly roubles: `49000` → `"490 ₽"`, `390050` → `"3 900,50 ₽"` (thin spaces between thousands).
pub fn format_rub(amount: i64) -> String {
    let rub = amount.unsigned_abs() / 100;
    let kop = amount.unsigned_abs() % 100;
    let digits = rub.to_string();
    let mut grouped = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            grouped.push('\u{202f}');
        }
        grouped.push(ch);
    }
    let sign = if amount < 0 { "−" } else { "" };
    if kop == 0 { format!("{sign}{grouped} ₽") } else { format!("{sign}{grouped},{kop:02} ₽") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn money_formatting_uses_integer_kopecks() {
        assert_eq!(format_kopecks(49000), "490.00");
        assert_eq!(format_kopecks(5), "0.05");
        assert_eq!(format_kopecks(-12345), "-123.45");
        assert_eq!(format_rub(49000), "490 ₽");
        assert_eq!(format_rub(390000), "3\u{202f}900 ₽");
        assert_eq!(format_rub(790050), "7\u{202f}900,50 ₽");
    }
}
