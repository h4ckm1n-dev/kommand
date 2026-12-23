//! What one log line says, from untrusted text: safe to draw, its time, its level. Pure.

use std::sync::LazyLock;

use k8s_openapi::jiff::Timestamp;
use regex::Regex;
use serde_json::Value;

/// `Unknown` is an answer: a level is only given when the line states it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Level {
    Error,
    Warn,
    Info,
    Debug,
    Unknown,
}

impl Level {
    pub fn letter(self) -> &'static str {
        ["e", "w", "i", "d", ""][self as usize]
    }
}

/// Its own colours, kept apart from the text: from, to (UTF-16, as the UI counts), look. The look is a
/// colour of the terminal's 16, or 16 for none, plus 32 when bold.
pub type Styles = Vec<(u32, u32, u8)>;
const PLAIN: u8 = 16;
const BOLD: u8 = 32;
const MAX_STYLES: usize = 64;

/// A line as the UI may draw it: no escape sequence, no control character but the tab, and none of
/// the Unicode marks that reorder text or don't show (a log must not be able to disguise another line,
/// nor hide a word from a search). And the colours it asked for.
pub fn clean(raw: &str) -> (String, Styles) {
    let raw = raw.trim_end_matches(['\r', '\n']);
    let mut out = String::with_capacity(raw.len());
    let mut styles = Styles::new();
    let (mut look, mut from, mut at) = (PLAIN, 0u32, 0u32);
    let mut it = raw.chars().peekable();
    let mut sgr = |it: &mut Chars, at: u32| {
        let Some(params) = csi(it) else { return };
        let next = restyle(look, &params);
        if next != look {
            if look != PLAIN && at > from && styles.len() < MAX_STYLES {
                styles.push((from, at, look));
            }
            (look, from) = (next, at);
        }
    };
    while let Some(c) = it.next() {
        match c {
            '\u{1b}' => match it.peek() {
                Some('[') => {
                    it.next();
                    sgr(&mut it, at);
                }
                // OSC, DCS, SOS, PM, APC
                Some(']' | 'P' | 'X' | '^' | '_') => {
                    it.next();
                    string(&mut it);
                }
                // ESC ( B, ESC c and the like: intermediates, then one final
                _ => {
                    while it.next_if(|c| (' '..='/').contains(c)).is_some() {}
                    it.next_if(|c| ('0'..='~').contains(c));
                }
            },
            '\u{9b}' => sgr(&mut it, at),
            '\u{9d}' | '\u{90}' | '\u{98}' | '\u{9e}' | '\u{9f}' => string(&mut it),
            c if (c.is_control() && !matches!(c, '\t' | '\r')) || unseen(c) => {}
            c => {
                // a progress bar redraws itself with \r
                out.push(if c == '\r' { ' ' } else { c });
                at += c.len_utf16() as u32;
            }
        }
    }
    if look != PLAIN && at > from && styles.len() < MAX_STYLES {
        styles.push((from, at, look));
    }
    (out, styles)
}

/// The look after `ESC [ params m`.
fn restyle(mut look: u8, params: &str) -> u8 {
    let mut it = params
        .split([';', ':'])
        .map(|p| p.parse::<u16>().unwrap_or(0));
    let color = |look: u8, c: u8| look & BOLD | c;
    while let Some(p) = it.next() {
        look = match p {
            0 => PLAIN,
            1 => look | BOLD,
            22 => look & !BOLD,
            30..=37 => color(look, p as u8 - 30),
            90..=97 => color(look, p as u8 - 90 + 8),
            39 => color(look, PLAIN),
            38 | 48 => {
                let c = match it.next() {
                    Some(5) => it.next().map(|n| indexed(n as u8)),
                    Some(2) => {
                        let mut v = || it.next().unwrap_or(0) as u8;
                        Some(nearest(v(), v(), v()))
                    }
                    _ => None,
                };
                match c {
                    Some(c) if p == 38 => color(look, c),
                    _ => look,
                }
            }
            _ => look, // backgrounds, underlines: they would fight the view's own
        };
    }
    look
}

/// One of 256 colours as one of 16.
fn indexed(n: u8) -> u8 {
    match n {
        0..=15 => n,
        232..=243 => 8,
        244.. => 7,
        _ => {
            let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            let n = n - 16;
            nearest(level(n / 36), level(n / 6 % 6), level(n % 6))
        }
    }
}

fn nearest(r: u8, g: u8, b: u8) -> u8 {
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    if max - min < 40 {
        return if max < 110 { 8 } else { 7 };
    }
    let mid = min + (max - min) / 2;
    let on = |v: u8, bit: u8| u8::from(v > mid) << bit;
    on(r, 0) | on(g, 1) | on(b, 2) | if min > 90 { 8 } else { 0 }
}

/// The line without what changes each time a program says the same thing: times, durations, long
/// numbers and ids. Short numbers stay: a status, a port or a count makes another line.
pub fn shape(text: &str) -> u32 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    CHANGES.replace_all(text, "#").hash(&mut h);
    h.finish() as u32
}

static CHANGES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"\d{4}[-/]\d\d[-/]\d\d[T ]\d\d:\d\d:\d\d(?:[.,]\d+)?(?:Z|[+-]\d\d:?\d\d)?",
        r"|\d\d:\d\d:\d\d(?:[.,]\d+)?|\b\d+(?:\.\d+)?(?:ns|µs|us|ms|s)\b",
        r"|\b[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}\b|\b[0-9a-f]{12,}\b|\b\d{6,}(?:\.\d+)?\b"
    ))
    .unwrap()
});

/// Takes no room on screen, or changes the order of what does.
fn unseen(c: char) -> bool {
    matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{e0000}'..='\u{e007f}')
}

type Chars<'a> = std::iter::Peekable<std::str::Chars<'a>>;

/// Parameters, intermediates, one final. A malformed one doesn't eat the text that follows.
/// Its parameters when it sets a colour (`m`).
fn csi(it: &mut Chars) -> Option<String> {
    let mut params = String::new();
    while let Some(c) = it.next_if(|c| ('0'..='?').contains(c)) {
        params.push(c);
    }
    while it.next_if(|c| (' '..='/').contains(c)).is_some() {}
    let last = it.next_if(|c| ('@'..='~').contains(c));
    (last == Some('m')).then_some(params)
}

/// A string up to BEL or ST. One that never ends is text: only what introduced it goes. The look
/// ahead stops at any other escape, so a line made of them is still read in one pass.
fn string(it: &mut Chars) {
    let mut ahead = it.clone();
    while let Some(c) = ahead.next() {
        match c {
            '\u{7}' | '\u{9c}' => {
                *it = ahead;
                return;
            }
            '\u{1b}' if ahead.next_if_eq(&'\\').is_some() => {
                *it = ahead;
                return;
            }
            '\u{1b}' | '\u{90}' | '\u{98}' | '\u{9b}' | '\u{9d}'..='\u{9f}' => return,
            _ => {}
        }
    }
}

/// `<RFC 3339> <text>` as the API sends it with `timestamps=true`: nanoseconds, and the text.
/// `None` for the kubelet's own messages, which carry no time.
pub fn split_time(raw: &str) -> (Option<i64>, &str) {
    let (head, rest) = raw.split_once(' ').unwrap_or((raw, ""));
    match head.parse::<Timestamp>() {
        Ok(t) => (i64::try_from(t.as_nanosecond()).ok(), rest),
        Err(_) => (None, raw),
    }
}

/// How a line without a level of its own relates to the entry above it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Follows {
    /// The rest of it, whatever it is (indented, empty).
    Always,
    /// An exception or a traceback: it belongs to an error or a warning, and to nothing else.
    AnError,
    No,
}

static RAISED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^(?:Traceback \(most recent call last\):|During handling of the above exception",
        r"|The above exception was|Exception in thread |goroutine \d+ \[",
        r"|(?:[A-Za-z_$][\w$]*\.)+[\w$]*(?:Exception|Error|Throwable|Failure|Warning)(?::|\s|$)",
        r"|[A-Z]\w*(?:Exception|Error|Warning|Interrupt|Exit)(?::|$))"
    ))
    .unwrap()
});

pub fn follows(text: &str) -> Follows {
    if text.is_empty() || text.starts_with([' ', '\t']) || text.starts_with("Caused by:") {
        Follows::Always
    } else if RAISED.is_match(text) {
        Follows::AnError
    } else {
        Follows::No
    }
}

fn word(w: &str) -> Level {
    match w.to_ascii_lowercase().as_str() {
        "error" | "err" | "eror" | "fatal" | "panic" | "dpanic" | "critical" | "crit" | "alert"
        | "emerg" | "emergency" | "severe" | "fail" => Level::Error,
        "warn" | "warning" | "wrn" => Level::Warn,
        "info" | "information" | "inf" | "notice" => Level::Info,
        "debug" | "dbg" | "trace" | "trc" | "verbose" => Level::Debug,
        _ => Level::Unknown,
    }
}

/// pino and bunyan write numbers.
fn number(n: i64) -> Level {
    match n {
        10 | 20 => Level::Debug,
        30 => Level::Info,
        40 => Level::Warn,
        50 | 60 => Level::Error,
        _ => Level::Unknown,
    }
}

const WORDS: &str = "TRACE|TRC|DEBUG|DBG|INFO|INF|NOTICE|WARNING|WARN|WRN|ERROR|ERR|SEVERE|CRITICAL|CRIT|ALERT|EMERG|FATAL|PANIC";

static KLOG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([IWEF])\d{4} \d\d:\d\d:\d\d\.\d+\s").unwrap());
static LOGFMT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?:^|\s)(?:level|lvl|severity)="?([A-Za-z]+)"?(?:\s|$)"#).unwrap()
});
/// After nothing but a time and brackets: `2026-12-22 10:00:00,123 ERROR …`, `[…] [error] …`,
/// `10:00:00.123 [main] ERROR …`, Celery's `[…: ERROR/MainProcess] …`.
static LEADING: LazyLock<Regex> = LazyLock::new(|| {
    let time = r"^[\s\d\[\](){}TZ:.,+\-/|]*(?:(?:AM|PM|UTC|GMT|CET|CEST)\b[\s\d\[\](){}:.,\-|]*)?";
    // lazy: in `[INFO] ERROR …` the first says it
    let thread = r"(?:\[[^\[\]]{1,100}\]\s*){0,2}?";
    Regex::new(&format!(
        r"{time}{thread}(?:\[?({WORDS})(?:[\]\s:|,]|/\w|$)|\[(?i:({WORDS}))\])"
    ))
    .unwrap()
});
/// `error: …` opening the line, in any case.
static PREFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"^(?i:({WORDS}|fail)):(?:\s|$)")).unwrap());
/// Python's `time - name - ERROR - …`, Laravel's `[time] production.ERROR: …`.
static NAMED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"^[\[\d][\d\s:.,\-+TZ\]]*(?:- \S+ - ({WORDS}) - |\w+\.({WORDS}): )"
    ))
    .unwrap()
});

fn json(text: &str) -> Option<Level> {
    let v: Value = serde_json::from_str(text).ok()?;
    let keys = [
        "level",
        "severity",
        "lvl",
        "log.level",
        "levelname",
        "loglevel",
        "log_level",
        "Level",
        "LogLevel",
        "@l",
    ];
    let found = keys
        .iter()
        .find_map(|k| v.get(k))
        .or_else(|| v.pointer("/log/level"))?;
    Some(match found {
        Value::String(s) => match s.parse() {
            Ok(n) => number(n),
            Err(_) => word(s),
        },
        Value::Number(n) => number(n.as_i64().unwrap_or(0)),
        _ => Level::Unknown,
    })
}

pub fn level(text: &str) -> Level {
    let t = text.trim();
    if t.starts_with('{') {
        return json(t).unwrap_or(Level::Unknown); // words inside a JSON message prove nothing
    }
    if let Some(c) = KLOG.captures(t) {
        return match &c[1] {
            "I" => Level::Info,
            "W" => Level::Warn,
            _ => Level::Error,
        };
    }
    if let Some(c) = LOGFMT.captures(t) {
        // inside a quoted message it is someone else's level
        let before = &t[..c.get(0).unwrap().start()];
        if before.matches('"').count().is_multiple_of(2) {
            return word(&c[1]);
        }
    }
    [&LEADING, &PREFIX, &NAMED]
        .iter()
        .find_map(|re| {
            let c = re.captures(t)?;
            let w = c.iter().skip(1).flatten().next()?;
            Some(word(w.as_str()))
        })
        .unwrap_or(Level::Unknown)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_can_neither_drive_the_screen_nor_disguise_itself() {
        for (raw, want) in [
            ("\u{1b}[31mERROR\u{1b}[0m boom\r", "ERROR boom"),
            ("\u{1b}[38;5;196mred\u{1b}[K", "red"),
            ("a\u{1b}]0;title\u{7}b", "ab"),
            (
                "a\u{1b}]8;;http://x\u{1b}\\link\u{1b}]8;;\u{1b}\\b",
                "alinkb",
            ),
            ("a\u{1b}(Bb\u{1b}cc", "abc"),
            ("\u{9b}31mx", "x"),
            ("bell\u{7} back\u{8} nul\u{0}", "bell back nul"),
            ("a\tb", "a\tb"),
            ("10%\r20%", "10% 20%"),
            ("abc\u{202e}fed\u{2066}", "abcfed"),
            ("cut \u{1b}[", "cut "),
            ("cut \u{1b}[31é kept", "cut é kept"),
            // never finished: only the introducer goes, the text stays
            ("a\u{1b}]0;ERROR boom", "a0;ERROR boom"),
            ("a\u{1b}PERROR boom", "aERROR boom"),
            ("a\u{9d}ERROR boom", "aERROR boom"),
            ("a\u{1b}]x\u{1b}[31mERROR", "axERROR"),
            ("a\u{1b}[ 12:00 boom", "a12:00 boom"),
            ("a\u{1b}é", "aé"),
            // what doesn't show can't split a word
            (
                "pass\u{200b}wo\u{ad}rd\u{2060}\u{feff}\u{e0041} \u{200f}x",
                "password x",
            ),
            ("été 日本 🙂", "été 日本 🙂"),
        ] {
            assert_eq!(clean(raw).0, want, "{raw:?}");
        }
    }

    #[test]
    fn its_colours_are_kept_apart_from_the_text() {
        for (raw, want) in [
            ("\u{1b}[31mERR\u{1b}[0m x", vec![(0, 3, 1)]),
            ("🙂\u{1b}[1;92mok", vec![(2, 4, 10 + 32)]),
            ("\u{1b}[1mb\u{1b}[22mn", vec![(0, 1, 16 + 32)]),
            ("\u{1b}[33ma\u{1b}[34mb", vec![(0, 1, 3), (1, 2, 4)]),
            ("\u{1b}[33m\u{1b}[34mb\u{1b}[m.", vec![(0, 1, 4)]),
            ("\u{1b}[38;5;196mr\u{1b}[39m.", vec![(0, 1, 1)]),
            ("\u{1b}[38;2;120;200;255mb", vec![(0, 1, 14)]),
            ("\u{1b}[38;5;240mg\u{1b}[48;5;1mh", vec![(0, 2, 8)]),
            ("\u{1b}[41;4mplain\u{1b}[2J", vec![]),
        ] {
            assert_eq!(clean(raw).1, want, "{raw:?}");
        }
        let many = "\u{1b}[31ma\u{1b}[0mb".repeat(1000);
        assert_eq!(clean(&many).1.len(), MAX_STYLES);
    }

    #[test]
    fn the_same_thing_said_again_has_the_same_shape_and_nothing_else_has() {
        let same = |a: &str, b: &str| shape(a) == shape(b);
        for (a, b) in [
            (
                "2026-12-22T10:00:00Z GET /health 200 1.2ms",
                "2026-12-22T10:00:05.1Z GET /health 200 31ms",
            ),
            (
                "req 0b8e1c9a-1111-2222-3333-444455556666 done",
                "req 0b8e1c9a-9999-2222-3333-444455556666 done",
            ),
            ("offset 1234567", "offset 1234999"),
        ] {
            assert!(same(a, b), "{a} / {b}");
        }
        for (a, b) in [
            ("GET /health 200 1ms", "GET /health 500 1ms"),
            ("10.0.0.1:5432 refused", "10.0.0.1:6379 refused"),
            ("attempt 1", "attempt 2"),
            ("pod a", "pod b"),
        ] {
            assert!(!same(a, b), "{a} / {b}");
        }
    }

    #[test]
    fn levels_of_the_usual_formats() {
        use Level::*;
        for (text, want) in [
            // JSON
            (r#"{"level":"error","msg":"x"}"#, Error),
            (r#"{"severity":"WARNING","message":"x"}"#, Warn),
            (r#"{"level":30,"msg":"x"}"#, Info),
            (r#"{"level":50}"#, Error),
            (r#"{"log":{"level":"debug"}}"#, Debug),
            (r#"{"log.level":"info"}"#, Info),
            (r#"{"msg":"level=error"}"#, Unknown),
            (r#"{"level":"error","msg":"cut"#, Unknown),
            // klog
            ("E1222 14:18:00.123456       1 reflector.go:1] x", Error),
            ("W1222 14:18:00.123456       1 a.go:1] error", Warn),
            ("I1222 14:18:00.123456       1 a.go:1] error", Info),
            // logfmt
            (r#"time="2026-12-22T10:00:00Z" level=warning msg="x""#, Warn),
            ("ts=1 lvl=dbug lvl=x", Unknown),
            (r#"ts=1 msg="got level=error from" code=2"#, Unknown),
            // text
            ("2026-12-22 10:00:00,123 ERROR [main] c.f.X - boom", Error),
            ("2026-12-22T10:00:00.000Z  WARN 1 --- [main] x", Warn),
            ("2026-12-22T10:00:00.000Z  INFO kommandd: x", Info),
            ("2026-12-22 10:00:00.000 UTC [123] ERROR:  relation", Error),
            ("2026/12/22 10:00:00 [error] 1#1: *1 open() failed", Error),
            ("[INFO] ready", Info),
            ("ERROR:root:boom", Error),
            ("error: no such file", Error),
            ("warn: Microsoft.AspNetCore", Warn),
            ("fail: Microsoft.AspNetCore", Error),
            ("12:04PM ERR boom", Error),
            ("10:00:00.123 [main] ERROR c.f.X - boom", Error),
            ("10:00:00.123 [http-nio-8080-exec-1]  WARN c.f.X - x", Warn),
            ("[INFO] [main] ERROR in the text", Info),
            ("[2026-12-22 10:00:00,123: ERROR/MainProcess] Task x", Error),
            ("[2026-12-22 10:00:00,123: INFO/ForkPoolWorker-1] x", Info),
            ("2026-12-22 10:00:00,123 - app.db - WARNING - slow", Warn),
            ("[2026-12-22 10:00:00] production.ERROR: boom", Error),
            // nothing states a level
            (
                r#"10.0.0.1 - - [22/Dec/2026:10:00:00 +0000] "GET /error HTTP/1.1" 500 12"#,
                Unknown,
            ),
            ("0 errors found", Unknown),
            ("Error rate is fine", Unknown),
            ("INFORMATION desk", Unknown),
            ("the ERROR was fixed", Unknown),
            ("", Unknown),
        ] {
            assert_eq!(level(text), want, "{text}");
        }
    }

    #[test]
    fn the_time_is_split_off_and_a_message_without_one_is_kept_whole() {
        let (t, rest) = split_time("2026-12-22T14:18:00.123456789Z  a b");
        assert_eq!(t.unwrap() % 1_000_000_000, 123_456_789);
        assert_eq!(rest, " a b");
        assert_eq!(split_time("2026-12-22T14:18:00Z").1, "");
        let m = "unable to retrieve container logs for containerd://x";
        assert_eq!(split_time(m), (None, m));
    }

    #[test]
    fn an_exception_belongs_to_the_error_above() {
        use Follows::*;
        for (text, want) in [
            ("\tat a.b.C(D.java:1)", Always),
            ("Caused by: x", Always),
            ("", Always),
            ("java.lang.IllegalStateException: x", AnError),
            ("com.foo.Bar$BazException", AnError),
            ("Traceback (most recent call last):", AnError),
            ("ValueError: x", AnError),
            ("KeyboardInterrupt", AnError),
            ("django.db.utils.OperationalError: x", AnError),
            ("at once", No),
            ("Error rate is fine", No),
            ("GET /x", No),
        ] {
            assert_eq!(follows(text), want, "{text}");
        }
    }

    /// Escapes that each look for an end that isn't there: still one pass.
    #[test]
    fn a_hostile_line_is_read_in_one_pass() {
        for unit in ["\u{1b}]", "\u{9d}", "\u{1b}]x\u{90}", "\u{1b}["] {
            let start = std::time::Instant::now();
            clean(&unit.repeat(300_000));
            assert!(start.elapsed().as_secs() < 5, "{unit:?}");
        }
    }
}
