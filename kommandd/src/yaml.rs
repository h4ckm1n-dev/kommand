//! JSON values as YAML that every reader reads alike. helm and kubectl read YAML 1.1, where `no`,
//! `0777` or `1_000` are not text; serde_yaml writes YAML 1.2, where they are. Here a text is left
//! plain only when no version can take it for something else.

use serde_json::Value;

use crate::secrets;

const WORDS: [&str; 9] = ["y", "n", "yes", "no", "on", "off", "true", "false", "null"];

fn plain(s: &str) -> bool {
    if secrets::is_mark(s) {
        return true;
    }
    // numbers, dates, `~`, `.inf`, `<<`: none starts with a letter
    s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '/')
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "_-./ @%+=:,".contains(c))
        && !s.contains(": ")
        && !s.ends_with([':', ' '])
        && !WORDS.contains(&s.to_ascii_lowercase().as_str())
}

/// Double-quoted, on one line: valid JSON and YAML.
pub fn quoted(s: &str) -> String {
    let mut out = String::new();
    for c in serde_json::to_string(s).unwrap_or_default().chars() {
        // line breaks and unprintable characters for YAML, not for JSON
        match c {
            '\u{7f}'..='\u{9f}' | '\u{2028}' | '\u{2029}' | '\u{feff}' => {
                out.push_str(&format!("\\u{:04x}", c as u32))
            }
            c => out.push(c),
        }
    }
    out
}

fn text(s: &str) -> String {
    if plain(s) {
        s.into()
    } else {
        quoted(s)
    }
}

/// A text of several lines, readable as a block when nothing in it can be lost that way.
fn block(s: &str) -> Option<(&'static str, &str)> {
    let (head, body) = match s.strip_suffix('\n') {
        Some(b) => ("|", b),
        None => ("|-", s),
    };
    let ok = body.contains('\n')
        && !body.starts_with([' ', '\n', '\t'])
        && !body.ends_with('\n')
        && body.lines().all(|l| l.is_empty() || !l.trim().is_empty())
        && quoted(body).matches("\\u").count() == 0
        && !body.contains(['\r', '\u{8}', '\u{c}', '\\']);
    ok.then_some((head, body))
}

fn child(v: &Value, indent: usize, out: &mut String) {
    match v {
        Value::Object(m) if !m.is_empty() => {
            out.push('\n');
            emit(v, indent + 2, out);
        }
        Value::Array(a) if !a.is_empty() => {
            out.push('\n');
            emit(v, indent, out);
        }
        _ => {
            out.push(' ');
            scalar(v, indent + 2, out);
        }
    }
}

fn scalar(v: &Value, indent: usize, out: &mut String) {
    match v {
        Value::String(s) => match block(s) {
            Some((head, body)) => {
                out.push_str(head);
                out.push('\n');
                for l in body.split('\n') {
                    if !l.is_empty() {
                        out.push_str(&" ".repeat(indent));
                    }
                    out.push_str(l);
                    out.push('\n');
                }
                return;
            }
            None => out.push_str(&text(s)),
        },
        // `{}`, `[]`, numbers, booleans, null: JSON's form is YAML's
        v => out.push_str(&v.to_string()),
    }
    out.push('\n');
}

fn emit(v: &Value, indent: usize, out: &mut String) {
    let pad = " ".repeat(indent);
    match v {
        Value::Object(m) if !m.is_empty() => {
            for (k, v) in m {
                out.push_str(&format!("{pad}{}:", text(k)));
                child(v, indent, out);
            }
        }
        Value::Array(a) if !a.is_empty() => {
            for v in a {
                let at = out.len();
                emit(v, indent + 2, out);
                out.replace_range(at + indent..at + indent + 1, "-");
            }
        }
        v => {
            out.push_str(&pad);
            scalar(v, indent, out);
        }
    }
}

pub fn to_string(v: &Value) -> String {
    let mut out = String::new();
    emit(v, 0, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Everything YAML 1.1 reads as something else than text.
    const SPECIAL: &[&str] = &[
        "no",
        "No",
        "NO",
        "on",
        "off",
        "y",
        "Y",
        "n",
        "yes",
        "true",
        "null",
        "Null",
        "~",
        "",
        "0777",
        "0o17",
        "0x1F",
        "0b1",
        "1_000",
        "12:30:45",
        "1e3",
        ".5",
        "1.",
        ".inf",
        "-.INF",
        ".nan",
        "2024-01-02",
        "<<",
        "=",
        "-",
        "- a",
        "a: b",
        "a #b",
        "!x",
    ];

    #[test]
    fn what_yaml_1_1_reads_otherwise_is_quoted_as_a_key_and_as_a_value() {
        for s in SPECIAL {
            let t = to_string(&json!({ *s: s }));
            assert_eq!(t, format!("{0}: {0}\n", quoted(s)), "{s:?}");
        }
        assert_eq!(
            to_string(&json!({"a": "nginx:1.2", "b": 80, "c": "80", "d": "x y"})),
            "a: nginx:1.2\nb: 80\nc: \"80\"\nd: x y\n"
        );
    }

    #[test]
    fn it_reads_back_the_same() {
        let texts = [
            "a\nb",
            "a\nb\n",
            "a\n\n  b\n",
            "a\n\n",
            "\na",
            " a\nb",
            "a\n \nb",
            "a\tb\nc",
            "a\\n\nb",
            "é\u{85}b",
            "\u{2028}",
            "'\"",
            "a\r\nb",
            "#a\n- b: c\n---\n",
        ];
        let v = json!({"m": {"e": {}, "l": [], "n": null, "t": true, "f": 1.5, "neg": -3}, "ll": [[1, [2]], [], {"a": 1, "b": [{"c": 2}]}], "texts": texts, "k": {"t": texts[2]}, "s": SPECIAL});
        let t = to_string(&v);
        assert_eq!(serde_yaml::from_str::<Value>(&t).unwrap(), v, "{t}");
        for v in [json!("no"), json!([1, "a\nb"]), json!({})] {
            assert_eq!(serde_yaml::from_str::<Value>(&to_string(&v)).unwrap(), v);
        }
    }
}
