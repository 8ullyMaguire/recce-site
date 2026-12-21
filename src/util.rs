use chrono::Utc;
use sha2::{Digest, Sha256};

pub fn today() -> String { Utc::now().format("%Y-%m-%d").to_string() }

pub fn day_offset(days: i64) -> String {
    (Utc::now() - chrono::Duration::days(days)).format("%Y-%m-%d").to_string()
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    format!("{:x}", h.finalize())
}

pub fn slugify(s: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
    }
    out.trim_end_matches('-').to_string()
}

pub fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

pub fn pct(v: f64) -> String { format!("{:.1}%", v * 100.0) }
pub fn fmt2(v: f64) -> String { format!("{v:.2}") }

pub fn urlenc(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') { out.push(b as char); }
        else { out.push_str(&format!("%{b:02X}")); }
    }
    out
}

pub fn span_class(v: f64) -> &'static str {
    if v >= 1.5 { "badge good" } else if v >= 1.0 { "badge" } else { "badge warn" }
}

/// Simple server-rendered SVG sparkline. Values are summarized by tooltip title only (no JS).
pub fn sparkline(values: &[i64], width: i64, height: i64) -> String {
    if values.is_empty() { return "<span class=\"muted small\">no series</span>".into(); }
    let max = *values.iter().max().unwrap_or(&1);
    let max = if max <= 0 { 1 } else { max };
    let n = values.len().max(1);
    let step = if n > 1 { width as f64 / (n - 1) as f64 } else { width as f64 };
    let pts: Vec<String> = values.iter().enumerate().map(|(i, v)| {
        let x = i as f64 * step;
        let y = height as f64 - (*v as f64 / max as f64) * (height as f64 - 4.0) - 2.0;
        format!("{:.1},{:.1}", x, y)
    }).collect();
    let labels: Vec<String> = values.iter().map(|v| v.to_string()).collect();
    format!(
        "<svg class=\"spark\" width=\"{width}\" height=\"{height}\" viewBox=\"0 0 {width} {height}\" role=\"img\" aria-label=\"trend\"><title>{}</title><polyline fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.6\" points=\"{}\"/></svg>",
        esc(&labels.join(",")), pts.join(" ")
    )
}

pub fn bar(value: f64, max: f64, width: usize) -> String {
    let filled = if max > 0.0 { ((value / max) * width as f64).round().clamp(0.0, width as f64) as usize } else { 0 };
    format!("{}{}", "█".repeat(filled), "·".repeat(width.saturating_sub(filled)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_escaping_neutralizes_markup() {
        assert_eq!(esc("<script>alert('x')</script>"), "&lt;script&gt;alert(&#39;x&#39;)&lt;/script&gt;");
        assert_eq!(esc("a & b \"q\""), "a &amp; b &quot;q&quot;");
    }

    #[test]
    fn urlenc_escapes_query_values() {
        assert_eq!(urlenc("ripgrep"), "ripgrep");
        assert_eq!(urlenc("a b/c"), "a%20b%2Fc");
    }

    #[test]
    fn sparkline_renders_svg_with_labels_only() {
        let svg = sparkline(&[1, 3, 2], 100, 20);
        assert!(svg.starts_with("<svg"));
        assert!(svg.contains("<polyline"));
        assert!(svg.contains("<title>1,3,2</title>"));
    }
}
