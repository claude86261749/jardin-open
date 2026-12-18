//! The little of a URL the tab handling needs: which site a tab is on, and its `?authuser=`.

/// `host[:port]` (with any `user@`), as Python's `urlparse(url).netloc`.
pub fn netloc(url: &str) -> &str {
    let Some((_, rest)) = url.split_once("://") else {
        return "";
    };
    rest.split(['/', '?', '#']).next().unwrap_or("")
}

/// The host alone, lowercased (as `urlparse(url).hostname`).
pub fn hostname(url: &str) -> String {
    let loc = netloc(url);
    let host = loc.rsplit_once('@').map_or(loc, |(_, h)| h);
    let host = match host.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(""),
        None => host.split(':').next().unwrap_or(""),
    };
    host.to_lowercase()
}

/// The non-empty values of `key` in the query (as `parse_qs(urlparse(url).query)[key]`).
pub fn query_values(url: &str, key: &str) -> Vec<String> {
    let Some((_, q)) = url.split_once('?') else {
        return Vec::new();
    };
    let q = q.split('#').next().unwrap_or("");
    q.split('&')
        .filter_map(|pair| {
            let (k, v) = pair.split_once('=')?;
            (decode(k) == key && !v.is_empty()).then(|| decode(v))
        })
        .collect()
}

/// `%xx` and `+` decoded (as in a form).
fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len()
                && b[i + 1].is_ascii_hexdigit()
                && b[i + 2].is_ascii_hexdigit() =>
            {
                out.push(hex(b[i + 1]) * 16 + hex(b[i + 2]));
                i += 2;
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        _ => c - b'A' + 10,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts() {
        let u = "https://colab.research.google.com/?authuser=2#x";
        assert_eq!(netloc(u), "colab.research.google.com");
        assert_eq!(query_values(u, "authuser"), ["2"]);
        assert_eq!(
            netloc("http://127.0.0.1:9100/?authuser=1"),
            "127.0.0.1:9100"
        );
        assert_eq!(
            hostname("https://Accounts.Google.com:443/v3/signin?continue=x"),
            "accounts.google.com"
        );
        assert_eq!(hostname("http://u@[::1]:80/"), "::1");
        assert_eq!(netloc("about:blank"), "");
        assert!(query_values("https://x/?authuser=&a=1", "authuser").is_empty());
        assert_eq!(
            query_values("https://x/?authuser=1&authuser=2", "authuser"),
            ["1", "2"]
        );
        assert_eq!(query_values("https://x/?a%75thuser=%31", "authuser"), ["1"]);
        assert_eq!(
            query_values("https://x/?authuser=%é%4", "authuser"),
            ["%é%4"]
        );
    }
}
