//! 图标级 SVG 文本解析：提取 `<svg viewBox>` 与全部 `<path>`，
//! 合并路径段（跳过 `fill="none"` 的元素）。不做完整 XML 解析——
//! 只做面向图标文件的鲁棒属性提取。

use super::{parse_path_data, FillRule, Icon, Paint, PaintMode, Segment};

/// SVG 文本解析错误。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SvgError {
    /// 找不到 `<svg` 根元素
    NoSvgRoot,
    /// 根元素缺少 viewBox
    NoViewBox,
    /// viewBox 内容非法（必须恰好 4 个数）
    BadViewBox,
    /// 没有可渲染的 `<path>`
    NoPath,
}

impl core::fmt::Display for SvgError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            SvgError::NoSvgRoot => write!(f, "找不到 <svg> 根元素"),
            SvgError::NoViewBox => write!(f, "缺少 viewBox"),
            SvgError::BadViewBox => write!(f, "viewBox 必须是 4 个数"),
            SvgError::NoPath => write!(f, "没有可渲染的 <path>"),
        }
    }
}

/// 解析图标级 SVG 文本。
pub fn parse_svg(text: &str) -> Result<Icon, SvgError> {
    let attrs = next_tag(text, "<svg").ok_or(SvgError::NoSvgRoot)?.0;

    // svg 级 fill / fill-rule 作为兜底，path 级属性逐个覆盖
    let mut base = Paint::CURRENT_COLOR;
    if let Some(f) = get_attr(attrs, "fill") {
        base.mode = parse_paint_mode(f);
    }
    if let Some(r) = get_attr(attrs, "fill-rule") {
        if let Some(rule) = parse_fill_rule(r) {
            base.rule = rule;
        }
    }

    let view_box = parse_view_box(get_attr(attrs, "viewBox").ok_or(SvgError::NoViewBox)?)?;

    let mut segments: Vec<Segment> = Vec::new();
    let mut rest = text;
    let mut icon_paint = base; // 无 path 级样式时兜底；取首个可渲染 path 的样式
    let mut first_path = true;
    while let Some((path_attrs, after)) = next_tag(rest, "<path") {
        rest = after;

        let mut paint = base;
        if let Some(f) = get_attr(path_attrs, "fill") {
            paint.mode = parse_paint_mode(f);
        }
        if let Some(r) = get_attr(path_attrs, "fill-rule") {
            if let Some(rule) = parse_fill_rule(r) {
                paint.rule = rule;
            }
        }
        if paint.mode == PaintMode::None {
            continue; // fill="none" 的 path 不参与渲染
        }
        if first_path {
            icon_paint = paint;
            first_path = false;
        }
        if let Some(d) = get_attr(path_attrs, "d") {
            if let Ok(mut parsed) = parse_path_data(d) {
                segments.append(&mut parsed);
            }
        }
    }

    if segments.is_empty() {
        return Err(SvgError::NoPath);
    }
    Ok(Icon {
        view_box,
        paint: icon_paint,
        segments,
    })
}

/// 在文本中查找下一个 `<tag` 标签，返回 (属性串, 闭合 `>` 之后的剩余文本)。
/// 属性串覆盖自 `<tag` 后到闭合 `>` 之前；引号内的 `>` 不视为闭合。
fn next_tag<'a>(text: &'a str, tag: &str) -> Option<(&'a str, &'a str)> {
    let bytes = text.as_bytes();
    let mut from = 0;
    while let Some(rel) = text[from..].find(tag) {
        let start = from + rel;
        let after = start + tag.len();
        // 边界检查：标签名后必须是空白、'>' 或 '/'（排除 `<pathx` 这类误匹配）
        match bytes.get(after) {
            Some(b' ') | Some(b'\t') | Some(b'\n') | Some(b'\r') | Some(b'>') | Some(b'/') => {}
            _ => {
                from = after;
                continue;
            }
        }
        // 扫描到闭合 '>'，跳过引号内容
        let mut i = after;
        let mut quote = 0u8;
        while i < bytes.len() {
            let b = bytes[i];
            if quote != 0 {
                if b == quote {
                    quote = 0;
                }
            } else if b == b'"' || b == b'\'' {
                quote = b;
            } else if b == b'>' {
                return Some((&text[after..i], &text[i + 1..]));
            }
            i += 1;
        }
        return None; // 标签未闭合
    }
    None
}

/// 从属性串中读取指定属性值（双引号 / 单引号 / 裸值均可）。
fn get_attr<'a>(attrs: &'a str, name: &str) -> Option<&'a str> {
    let bytes = attrs.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        // 读属性名（直到 '=' 或空白）
        let name_start = i;
        while i < bytes.len() && bytes[i] != b'=' && !bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let attr_name = &attrs[name_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        if bytes[i] != b'=' {
            continue; // 无值属性，继续下一个
        }
        i += 1; // '='
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        match bytes.get(i) {
            Some(&q) if q == b'"' || q == b'\'' => {
                i += 1;
                let v_start = i;
                while i < bytes.len() && bytes[i] != q {
                    i += 1;
                }
                if attr_name == name {
                    return Some(&attrs[v_start..i]);
                }
                i += 1; // 结束引号
            }
            Some(_) => {
                // 裸值：读到空白
                let v_start = i;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                if attr_name == name {
                    return Some(&attrs[v_start..i]);
                }
            }
            None => break,
        }
    }
    None
}

/// viewBox：逗号 / 空白分隔的 4 个数。
fn parse_view_box(s: &str) -> Result<(f32, f32, f32, f32), SvgError> {
    let mut nums = [0.0f32; 4];
    let mut idx = 0;
    for token in s.split(|c: char| c == ',' || c.is_ascii_whitespace()) {
        let token = token.trim();
        if token.is_empty() {
            continue;
        }
        if idx >= 4 {
            return Err(SvgError::BadViewBox);
        }
        nums[idx] = token.parse::<f32>().map_err(|_| SvgError::BadViewBox)?;
        idx += 1;
    }
    if idx != 4 {
        return Err(SvgError::BadViewBox);
    }
    Ok((nums[0], nums[1], nums[2], nums[3]))
}

/// `fill` 属性 → 填充模式。无法识别的颜色宽松回退为 currentColor。
fn parse_paint_mode(s: &str) -> PaintMode {
    match s.trim() {
        "none" => PaintMode::None,
        "" | "currentColor" | "currentcolor" => PaintMode::CurrentColor,
        other => parse_hex_color(other)
            .map(PaintMode::Solid)
            .unwrap_or(PaintMode::CurrentColor),
    }
}

/// `#rgb` / `#rgba` / `#rrggbb` / `#rrggbbaa`。
///
/// # 必须先逐字符校验
///
/// 旧实现用 `hex.len()`（**字节**数）决定 3/6/8 位，再用 `&hex[i..i+n]` 切片。
/// 对 `fill="#aé"` 这类非 ASCII 输入，`é` 占 2 字节：字节数可能刚好等于 3/6/8，
/// 而切片下标落在 UTF-8 字符中间 ⇒ **`str` 切片越界 panic**。入口是公开的
/// `parse_svg(text)`，因此必须先验证每个字符都是 ASCII 十六进制数字，再按
/// 字符收集 nibble —— 非法输入一律返回 `None`，永不 panic。
fn parse_hex_color(s: &str) -> Option<[f32; 4]> {
    let hex = s.strip_prefix('#')?;
    if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let digit =
        |i: usize| -> u8 { hex.chars().nth(i).and_then(|c| c.to_digit(16)).unwrap_or(0) as u8 };
    let pair = |i: usize| -> u8 { digit(i) * 16 + digit(i + 1) };
    // 3 位：每位扩成两位（digit * 17 == "dd" 的解析值），保持原有数值语义。
    let (r, g, b, a) = match hex.chars().count() {
        3 => (digit(0) * 17, digit(1) * 17, digit(2) * 17, 255),
        6 => (pair(0), pair(2), pair(4), 255),
        8 => (pair(0), pair(2), pair(4), pair(6)),
        _ => return None,
    };
    Some([
        r as f32 / 255.0,
        g as f32 / 255.0,
        b as f32 / 255.0,
        a as f32 / 255.0,
    ])
}

#[cfg(test)]
mod hex_color_tests {
    use super::parse_hex_color;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn valid_short_long_and_alpha_forms() {
        let c = parse_hex_color("#f0a").unwrap();
        assert!(close(c[0], 255.0 / 255.0));
        assert!(close(c[1], 0.0));
        assert!(close(c[2], 170.0 / 255.0));
        assert!(close(c[3], 1.0));

        let c = parse_hex_color("#ff8800").unwrap();
        assert!(close(c[0], 1.0) && close(c[1], 136.0 / 255.0) && close(c[2], 0.0));
        assert!(close(c[3], 1.0));

        let c = parse_hex_color("#ff880080").unwrap();
        assert!(close(c[0], 1.0) && close(c[1], 136.0 / 255.0) && close(c[2], 0.0));
        assert!(close(c[3], 128.0 / 255.0));
    }

    #[test]
    fn non_ascii_hex_does_not_panic_and_returns_none() {
        // "#aé"：é 占 2 字节，旧实现按字节切片会在字符中间 panic。
        assert_eq!(parse_hex_color("#aé"), None);
        // 字节数刚好落在合法的 6 / 8 上，但含非 ASCII 字符。
        assert_eq!(parse_hex_color("#aéé"), None);
        assert_eq!(parse_hex_color("#aééé"), None);
        // 合法 ASCII 长度但含非法字符。
        assert_eq!(parse_hex_color("#gggggg"), None);
    }

    #[test]
    fn wrong_lengths_and_missing_hash_return_none() {
        assert_eq!(parse_hex_color(""), None);
        assert_eq!(parse_hex_color("#"), None);
        assert_eq!(parse_hex_color("#12"), None);
        assert_eq!(parse_hex_color("#12345"), None);
        assert_eq!(parse_hex_color("ff8800"), None);
    }

    #[test]
    fn public_parse_svg_survives_non_ascii_fill() {
        let text = r##"<svg viewBox="0 0 24 24"><path d="M0 0L1 1" fill="#aé"/></svg>"##;
        let icon = super::parse_svg(text).unwrap();
        assert!(
            matches!(icon.paint.mode, super::PaintMode::CurrentColor),
            "invalid non-ASCII fill must fall back to currentColor"
        );
    }
}

fn parse_fill_rule(s: &str) -> Option<FillRule> {
    match s.trim() {
        "nonzero" => Some(FillRule::NonZero),
        "evenodd" => Some(FillRule::EvenOdd),
        _ => None,
    }
}

#[cfg(test)]
#[path = "../../tests/unit/icon/svg_tests.rs"]
mod tests;
