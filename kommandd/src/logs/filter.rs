//! Which lines a view keeps: levels, a search, and filters on where a line comes from or what it says.
//! Every line left out is left out by one of them, the first to refuse it, so that the view can say by what.

use std::sync::LazyLock;

use regex::{Regex, RegexBuilder};
use serde::Deserialize;
use serde_json::Value;

use super::text::Level;

/// More would be a mistake, or an attack on the time it takes.
const MAX_FILTERS: usize = 20;
/// Bytes a regex compiles to. A repeat of a repeat of `\w` takes seconds over all the lines, and 2 MiB.
const MAX_REGEX: usize = 1 << 20;
/// Matches shown in one line.
const MARKS: usize = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum On {
    /// `v` is `namespace/name`.
    Pod,
    Container,
    Text,
    Re,
    /// `k` is `v`, in a JSON line (`k` is then a path, `req.id`) or as `k=v`.
    Field,
    /// An HTTP status in its usual places.
    Http,
    /// From `v` to `k`, in ms.
    Time,
}

#[derive(Deserialize)]
struct Asked {
    on: On,
    v: String,
    #[serde(default)]
    k: String,
    #[serde(default)]
    not: bool,
}

struct Criterion {
    asked: Asked,
    re: Option<Regex>,
    range: (i64, i64),
    /// The first of those that ask the same thing: one of them is enough (this pod or that one).
    lead: usize,
}

/// A line, and where it comes from.
pub struct Seen<'a> {
    pub ns: &'a str,
    pub pod: &'a str,
    pub container: &'a str,
    pub ts: i64,
    pub under: Level,
    pub text: &'a str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Kept {
        hit: bool,
    },
    /// Only the search leaves it out: it can still be shown around a line it finds.
    NotFound,
    /// By the filter of that number.
    By(usize),
    Level,
    /// By the levels, only because it states none.
    NoLevel,
}

#[derive(Default)]
pub struct Filter {
    re: Option<Regex>,
    /// Only the lines the search matches.
    only: bool,
    /// One bit per `Level`; 0: all.
    levels: u8,
    all: Vec<Criterion>,
}

/// In plain words, then the detail.
pub type Refused = (String, String);

fn build(pattern: &str, plain: bool) -> Result<Regex, Refused> {
    let escaped = regex::escape(pattern);
    RegexBuilder::new(if plain { &escaped } else { pattern })
        .case_insensitive(true)
        .size_limit(MAX_REGEX)
        .build()
        .map_err(|e| {
            let what = match e {
                regex::Error::CompiledTooBig(_) => "Regular expression too heavy",
                _ => "Invalid regular expression",
            };
            (what.into(), e.to_string())
        })
}

impl Filter {
    /// `filters`: a JSON list of `Asked`.
    pub fn new(
        q: &str,
        re: bool,
        only: bool,
        levels: &str,
        filters: &str,
    ) -> Result<Filter, Refused> {
        let mut bits = 0;
        for l in levels.split(',').filter(|l| !l.is_empty()) {
            bits |= match l {
                "error" => 1 << Level::Error as u8,
                "warn" => 1 << Level::Warn as u8,
                "info" => 1 << Level::Info as u8,
                "debug" => 1 << Level::Debug as u8,
                "unknown" => 1 << Level::Unknown as u8,
                _ => {
                    let m = format!("Unknown level: {l:?}");
                    return Err((m.clone(), m));
                }
            };
        }
        let asked: Vec<Asked> = match filters {
            "" => Vec::new(),
            f => serde_json::from_str(f)
                .map_err(|e| ("Unreadable filters".to_string(), e.to_string()))?,
        };
        if asked.len() > MAX_FILTERS {
            let m = format!("{MAX_FILTERS} filters at most");
            return Err((m.clone(), m));
        }
        let mut all: Vec<Criterion> = Vec::new();
        for a in asked {
            let re = match a.on {
                On::Text => Some(build(&a.v, true)?),
                On::Re => Some(build(&a.v, false)?),
                _ => None,
            };
            let bound = |s: &str| {
                s.parse::<i64>()
                    .map_err(|e| ("Unreadable time".into(), e.to_string()))
            };
            let range = match a.on {
                On::Time => (bound(&a.v)?, bound(&a.k)?),
                _ => (0, 0),
            };
            let either = !a.not && matches!(a.on, On::Pod | On::Container | On::Field | On::Http);
            let same = |c: &Criterion| !c.asked.not && c.asked.on == a.on && c.asked.k == a.k;
            let lead = all.iter().position(|c| either && same(c));
            all.push(Criterion {
                lead: lead.unwrap_or(all.len()),
                asked: a,
                re,
                range,
            });
        }
        Ok(Filter {
            re: match q {
                "" => None,
                q => Some(build(q, !re)?),
            },
            only,
            levels: bits,
            all,
        })
    }

    /// How many filters there are.
    pub fn len(&self) -> usize {
        self.all.len()
    }

    /// Whether the search leaves lines out.
    pub fn searches_only(&self) -> bool {
        self.only && self.re.is_some()
    }

    /// Where the search matches in `text`, in UTF-16 units as the mod counts. Done here only: the same regex in JS
    /// backtracks, and an ordinary line can freeze it.
    pub fn marks(&self, text: &str) -> Vec<(u32, u32)> {
        let (mut units, mut at) = (0, 0);
        let mut to = |i: usize| {
            units += text[at..i].encode_utf16().count() as u32;
            at = i;
            units
        };
        let all = self.re.iter().flat_map(|re| re.find_iter(text));
        all.filter(|m| !m.is_empty())
            .take(MARKS)
            .map(|m| (to(m.start()), to(m.end())))
            .collect()
    }

    pub fn test(&self, l: &Seen) -> Verdict {
        for (i, c) in self.all.iter().enumerate() {
            let refused = if c.asked.not {
                c.matches(l)
            } else {
                c.lead == i && !self.all[i..].iter().any(|o| o.lead == i && o.matches(l))
            };
            if refused {
                return Verdict::By(i);
            }
        }
        if self.levels != 0 && self.levels & (1 << l.under as u8) == 0 {
            return match l.under {
                Level::Unknown => Verdict::NoLevel,
                _ => Verdict::Level,
            };
        }
        match &self.re {
            None => Verdict::Kept { hit: false },
            Some(re) if re.is_match(l.text) => Verdict::Kept { hit: true },
            Some(_) if self.only => Verdict::NotFound,
            Some(_) => Verdict::Kept { hit: false },
        }
    }
}

impl Criterion {
    fn matches(&self, l: &Seen) -> bool {
        let v = self.asked.v.as_str();
        match self.asked.on {
            On::Pod => v
                .strip_prefix(l.ns)
                .and_then(|r| r.strip_prefix('/'))
                .is_some_and(|p| p == l.pod),
            On::Container => v == l.container,
            On::Text | On::Re => self.re.as_ref().is_some_and(|re| re.is_match(l.text)),
            On::Field => field_is(l.text, &self.asked.k, v),
            On::Http => HTTP.captures_iter(l.text).any(|c| &c[1] == v),
            On::Time => (self.range.0..self.range.1).contains(&l.ts.div_euclid(1_000_000)),
        }
    }
}

/// The same places as `STATUS` in the mod's logic/logline.js.
static HTTP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?:HTTP/\d(?:\.\d)?"?\s+|\b(?:status|status_code|statusCode|http_status|code)"?\s*[=:]\s*"?|\|\s*)([1-5]\d\d)(?:$|[\s",}|])"#)
        .unwrap()
});

fn field_is(text: &str, k: &str, v: &str) -> bool {
    let t = text.trim();
    // most lines are told apart without being parsed
    let name = k.rsplit('.').next().unwrap_or(k);
    if !t.contains(name) {
        return false;
    }
    if t.starts_with('{') {
        if let Ok(json) = serde_json::from_str::<Value>(t) {
            return at(&json, k).is_some_and(|x| match x {
                Value::String(s) => s == v,
                // a number or a boolean, as it is written
                other => {
                    let said = other.to_string();
                    said == v
                }
            });
        }
    }
    t.match_indices(k).any(|(i, _)| {
        let starts = i == 0 || t[..i].ends_with([' ', '\t', ',', '(', '{', '[']);
        let Some(rest) = t[i + k.len()..].strip_prefix('=').filter(|_| starts) else {
            return false;
        };
        match rest.strip_prefix('"') {
            Some(q) => quoted(q) == v,
            None => {
                let end = rest.find([' ', '\t', ',', ';', ')', '}', ']', '"']);
                &rest[..end.unwrap_or(rest.len())] == v
            }
        }
    })
}

/// `a.b.c`, where a key may hold a dot itself.
fn at<'a>(v: &'a Value, path: &str) -> Option<&'a Value> {
    if let Some(x) = v.get(path) {
        return Some(x);
    }
    path.match_indices('.')
        .find_map(|(i, _)| at(v.get(&path[..i])?, &path[i + 1..]))
}

/// Up to the closing quote.
fn quoted(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars();
    while let Some(c) = it.next() {
        match c {
            '"' => break,
            '\\' => out.extend(it.next()),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &str) -> Seen<'_> {
        Seen {
            ns: "shop",
            pod: "web-1",
            container: "app",
            ts: 5_000_000_000,
            under: super::super::text::level(text),
            text,
        }
    }

    fn by(filters: &str, l: &Seen) -> Verdict {
        Filter::new("", false, false, "", filters).unwrap().test(l)
    }

    const KEPT: Verdict = Verdict::Kept { hit: false };

    #[test]
    fn matches_are_placed_in_utf16() {
        let marks =
            |q: &str, re, text: &str| Filter::new(q, re, false, "", "").unwrap().marks(text);
        assert_eq!(marks("a.b", false, "a.b aXb"), [(0, 3)]);
        assert_eq!(marks("A.b", true, "é😀a.b aXb"), [(3, 6), (7, 10)]);
        assert_eq!(marks("x*", true, "ab"), []);
        assert_eq!(marks("a", false, &"a".repeat(100)).len(), MARKS);
        assert_eq!(marks("", false, "a"), []);
    }

    #[test]
    fn a_regex_that_would_take_seconds_is_refused() {
        let re = |p: &str| Filter::new(p, true, true, "", "").err().map(|e| e.0);
        assert_eq!(
            re(r"(\w+\W+){1,40}[#@]").unwrap(),
            "Regular expression too heavy"
        );
        assert_eq!(re("(").unwrap(), "Invalid regular expression");
        assert_eq!(re(r"\w+@\w+\.\w+|status=5\d\d.{0,40}time(d )?out"), None);
    }

    #[test]
    fn several_filters_at_once_and_the_one_that_refuses_is_named() {
        let l = line("GET /pay timeout");
        let f = |s: &str| by(s, &l);
        assert_eq!(f(r#"[{"on":"pod","v":"shop/web-1"}]"#), KEPT);
        assert_eq!(f(r#"[{"on":"pod","v":"other/web-1"}]"#), Verdict::By(0));
        // this pod or that one, and this text, and not that one
        let either = r#"{"on":"pod","v":"shop/x"},{"on":"pod","v":"shop/web-1"}"#;
        assert_eq!(f(&format!("[{either}]")), KEPT);
        assert_eq!(
            f(&format!(r#"[{either},{{"on":"text","v":"TIMEOUT"}}]"#)),
            KEPT
        );
        assert_eq!(
            f(&format!(r#"[{either},{{"on":"text","v":"a.b"}}]"#)),
            Verdict::By(2)
        );
        assert_eq!(
            f(&format!(
                r#"[{either},{{"on":"re","v":"/p.y","not":true}}]"#
            )),
            Verdict::By(2)
        );
        // two texts: both
        let both = r#"[{"on":"text","v":"pay"},{"on":"text","v":"nope"}]"#;
        assert_eq!(f(both), Verdict::By(1));
        assert_eq!(f(r#"[{"on":"container","v":"db"}]"#), Verdict::By(0));
        assert_eq!(f(r#"[{"on":"time","v":"5000","k":"5001"}]"#), KEPT);
        assert_eq!(
            f(r#"[{"on":"time","v":"4000","k":"5000"}]"#),
            Verdict::By(0)
        );
    }

    #[test]
    fn a_field_is_read_where_it_is_said() {
        for (text, k, v, want) in [
            (
                r#"{"status":500,"req":{"id":"a b"}}"#,
                "status",
                "500",
                true,
            ),
            (
                r#"{"status":500,"req":{"id":"a b"}}"#,
                "req.id",
                "a b",
                true,
            ),
            (r#"{"a.b":{"c":true}}"#, "a.b.c", "true", true),
            (r#"{"msg":"status=500"}"#, "status", "500", false),
            (r#"{"status":5000}"#, "status", "500", false),
            ("level=info status=500 x", "status", "500", true),
            ("level=info http_status=500", "status", "500", false),
            ("status=5001", "status", "500", false),
            (r#"msg="a \"b\" c" x=1"#, "msg", r#"a "b" c"#, true),
            ("status 500", "status", "500", false),
        ] {
            assert_eq!(field_is(text, k, v), want, "{k}={v} in {text}");
        }
        let http = |t: &str| by(r#"[{"on":"http","v":"502"}]"#, &line(t)) == KEPT;
        assert!(http(r#"10.0.0.1 "GET / HTTP/1.1" 502 12"#) && http("| 502 | 1ms"));
        assert!(!http("took 502 ms") && !http(r#""GET / HTTP/1.1" 200 502"#));
    }

    #[test]
    fn levels_then_the_search_and_what_is_refused_is_said() {
        let f = |only| Filter::new("boom", false, only, "error", "").unwrap();
        assert_eq!(
            f(false).test(&line("ERROR boom")),
            Verdict::Kept { hit: true }
        );
        assert_eq!(f(false).test(&line("ERROR x")), KEPT);
        assert_eq!(f(true).test(&line("ERROR x")), Verdict::NotFound);
        assert_eq!(f(true).test(&line("INFO boom")), Verdict::Level);
        assert_eq!(f(true).test(&line("boom")), Verdict::NoLevel);
        let bad = |q, re, levels, filters| Filter::new(q, re, false, levels, filters).is_err();
        assert!(bad("(", true, "", ""));
        assert!(!bad("(", false, "", ""));
        assert!(bad("", false, "loud", ""));
        assert!(bad("", false, "", "[{"));
        assert!(bad("", false, "", r#"[{"on":"re","v":"("}]"#));
        assert!(bad("", false, "", r#"[{"on":"time","v":"x","k":"1"}]"#));
        let many = vec![r#"{"on":"text","v":"a"}"#; 21].join(",");
        assert!(bad("", false, "", &format!("[{many}]")));
    }
}
