//! NOTIF-007: keep only <b>, <i>, <u>, <a href>; escape everything else.

const ALLOWED: &[&str] = &["b", "i", "u"];

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Returns a body containing only allowed tags; other tags are dropped, text is kept and escaped.
pub fn sanitize(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find('<') {
        out.push_str(&escape_text(&rest[..start]));
        let Some(end) = rest[start..].find('>') else {
            out.push_str(&escape(&rest[start..]));
            return out;
        };
        let tag = &rest[start + 1..start + end];
        out.push_str(&filter_tag(tag));
        rest = &rest[start + end + 1..];
    }
    out.push_str(&escape_text(rest));
    out
}

/// Text outside tags may already contain entities; keep `&amp;`-style entities, escape bare `<>`.
fn escape_text(s: &str) -> String {
    s.replace('<', "&lt;").replace('>', "&gt;")
}

fn filter_tag(tag: &str) -> String {
    let t = tag.trim();
    let (closing, name_part) = match t.strip_prefix('/') {
        Some(r) => (true, r),
        None => (false, t),
    };
    let name = name_part
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    if ALLOWED.contains(&name.as_str()) {
        return if closing {
            format!("</{name}>")
        } else {
            format!("<{name}>")
        };
    }
    if name == "a" {
        if closing {
            return "</a>".into();
        }
        if let Some(href) = attr(name_part, "href")
            && (href.starts_with("https://") || href.starts_with("http://"))
        {
            return format!("<a href=\"{}\">", escape(&href).replace('"', "&quot;"));
        }
        return "<a>".into();
    }
    String::new()
}

fn attr(tag: &str, key: &str) -> Option<String> {
    let idx = tag.find(&format!("{key}="))?;
    let v = &tag[idx + key.len() + 1..];
    let quote = v.chars().next()?;
    if quote == '"' || quote == '\'' {
        let v = &v[1..];
        Some(v[..v.find(quote)?].to_string())
    } else {
        Some(v.split_whitespace().next()?.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::sanitize;

    #[test]
    fn keeps_allowed() {
        assert_eq!(sanitize("<b>hi</b> <i>x</i>"), "<b>hi</b> <i>x</i>");
    }

    #[test]
    fn drops_img_and_script() {
        assert_eq!(sanitize("a<img src=x>b<script>c</script>"), "abc");
    }

    #[test]
    fn link_href_kept_only_for_http() {
        assert_eq!(
            sanitize("<a href=\"https://example.org\">x</a>"),
            "<a href=\"https://example.org\">x</a>"
        );
        assert_eq!(sanitize("<a href='javascript:alert(1)'>x</a>"), "<a>x</a>");
    }

    #[test]
    fn unterminated_tag_escaped() {
        assert_eq!(sanitize("1 <b 2"), "1 &lt;b 2");
    }
}
