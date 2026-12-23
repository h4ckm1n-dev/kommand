//! What may be written down of an object: without the server's bookkeeping, a Secret's values
//! replaced by a keyed mark, and so are the values elsewhere that look like credentials.
//! Also the diff of two such states, and that diff in plain words. Pure.
//!
//! Only fields are left out or masked, never moved: a path of the diff is a path of the object.

use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

use regex::{Captures, Regex};
use ring::hmac;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::triage::rules::str_at;

/// A text longer than this is known by its mark only.
const LONG: usize = 64 * 1024;
const MARK: &str = "<masked ";
/// A Secret's value this short is looked for as a whole word only: "1" is everywhere.
const MIN_QUOTED: usize = 4;

/// Annotations written by tools for themselves, or that copy the whole object (values included).
const NOISE: [&str; 9] = [
    "kubectl.kubernetes.io/last-applied",
    "kapp.k14s.io/original",
    "objectset.rio.cattle.io/",
    "deployment.kubernetes.io/",
    "deprecated.daemonset.template.generation",
    "control-plane.alpha.kubernetes.io/leader",
    "endpoints.kubernetes.io/last-change-trigger-time",
    "argocd.argoproj.io/refresh",
    "argocd.argoproj.io/hydrate-timestamp",
];

/// Names of credentials: whole words (`DB_PASS`, not `bypass`), any prefix, several or numbered.
const NAMES: &str = r"(?:password|passwd|pwd|passphrase|secret|token|jwt|api[_-]?key|access[_-]?key|private[_-]?key|encryption[_-]?key|secret[_-]?key(?:[_-]?base)?|(?:signing|master|account|shared|session|cookie|auth|hmac|jwt|licen[sc]e|storage|ssh|tls|admin|root|crypt|webhook)[_-]?key|client-key-data|credential|connection[_-]?string|dsn|dockerconfigjson|authorization|requirepass|masterauth|\b(?:[\w.-]*[_.-])?(?:pass|auth|pw|psw)|(?:db|pg|sql|postgres|redis|mongo|rabbit|kafka|elastic|smtp|mail|ldap|ftp|bind|root|admin|user|app|api|client|svc|store|key)(?:pass|pw)|[\w.-]*[_-]key|(?-i:[a-z](?:Pass|Auth|Pw))|(?-i:(?:PASSWORD|PASSWD|SECRET|TOKEN)_[A-Z0-9_]+))(?:s|\d+)?";
/// A quote that ends or starts a name, escaped or not.
const Q: &str = r#"(?:\\*["'])?"#;
const QUOTED: &str = r#""(?:[^"\\\n]|\\.)*"|'(?:[^'\n]|'')*'"#;

/// `NAMES`, `Q` and `QUOTED` stand for themselves in `pattern`.
fn regex(pattern: &str) -> Regex {
    let p = pattern.replace("QUOTED", QUOTED);
    let p = p.replace("NAMES", NAMES).replace("Q?", Q);
    Regex::new(&p).unwrap()
}

/// A field, variable, file or flag whose value is a credential, by its name.
static CREDENTIAL: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?i)(?:(?:NAMES)(\.\w+)?|\.(key|pem|p12|pfx|jks))$"));
/// What is under it is credentials too, whatever the names there.
static ALL_UNDER: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?i)(?:passwords?|passwd|pwd|passphrases?|credentials?|secrets|tokens|[_-]keys|(?:^|[_.-])(?:pass|pw))\d*$",
    )
});
/// `password: x` and `password = x` at the start of a line, to its end.
static LINE: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r#"(?im)([\w.-]*(?:NAMES)Q?[ \t]*:[ \t]*|^[ \t]*(?:export[ \t]+)?["']?[\w.-]*(?:NAMES)Q?[ \t]*=+>?[ \t]*)(QUOTED|[^\s"'=][^\n]*)"#,
    )
});
/// `--password=x`, `'password' => 'x'`, `define('PASSWORD', 'x')`: to the next space.
static WORD: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r#"(?i)([\w.-]*(?:NAMES)(?:Q?[ \t]*=+>?|\\*["'][ \t]*,)[ \t]*)(QUOTED|[^\s"'=&;][^\s"'&;]*)"#,
    )
});
/// `--password x`, in a command line.
static FLAG: LazyLock<Regex> = LazyLock::new(|| {
    regex(r#"(?i)((?:^|[\s"'=(\[])--?[\w.-]*(?:NAMES)Q?[ \t]+)(QUOTED|[^\s"']\S*)"#)
});
/// A name, then something on the same line: in doubt, all of it.
static DOUBT: LazyLock<Regex> =
    LazyLock::new(|| regex(r#"(?i)([\w.-]*(?:NAMES)Q?[ \t]+)(\S[^\n]*)"#));
/// `<password>x</password>`
static TAG: LazyLock<Regex> =
    LazyLock::new(|| regex(r#"(?i)(<[\w.:-]*(?:NAMES)(?:\s[^<>]*)?>)([\s\S]+?)(</)"#));
/// `<property name="password">x</property>`
static NAMED_TAG: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r#"(?i)(<[\w:-]+\s(?:[^<>]*\s)?(?:name|key|id)\s*=\s*["'][\w.-]*(?:NAMES)["'][^<>]*>)([^<]+)(</)"#,
    )
});
/// `password:` then `value: x` under it.
static NESTED: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r#"(?i)([\w.-]*(?:NAMES)Q?[ \t]*:\s*\{?\s*Q?valueQ?[ \t]*:[ \t]*)(QUOTED|[^\s"'{\[|>][^\n]*)"#,
    )
});
/// `name: PASSWORD` then `value: x`, in YAML, JSON or attributes, and the other way round.
static NAME_VALUE: LazyLock<Regex> = LazyLock::new(|| {
    regex(r#"(?i)(\b(?:name|key)Q?[ \t]*[:=][ \t]*Q?[\w.-]*(?:NAMES)Q?,?\s*Q?value Q?[ \t]*[:=][ \t]*)([|>][-+\d]*[ \t]*\n(?:[ \t]*\n|[ \t]+[^\n]*(?:\n|\z))+|QUOTED|[^\s"'][^\n]*)"#.replace("value Q?", "valueQ?").as_str())
});
static VALUE_NAME: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r#"(?i)(\bvalueQ?[ \t]*[:=][ \t]*)(QUOTED|[^\s"'][^\n]*)(,?\s+Q?(?:name|key)Q?[ \t]*[:=][ \t]*Q?[\w.-]*(?:NAMES)\b|,Q?(?:name|key)Q?[ \t]*[:=][ \t]*Q?[\w.-]*(?:NAMES)\b)"#,
    )
});
/// A line that names a credential whose value is on the next ones: `password: |`, `passwords:`.
static BLOCK: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r#"(?i)^([ \t]*)(?:- )?["']?([\w.-]*(?:NAMES))["']?[ \t]*[:=][ \t]*([|>][-+\d]*|[\[{(])?[ \t]*$"#,
    )
});
/// nginx: where a request goes, not a password.
static UPSTREAM: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:proxy|fastcgi|uwsgi|scgi|grpc|memcached)_pass[ \t]+$").unwrap()
});
/// A variable's name instead of a value.
static REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"^["']?\$(\{\w+\}|\(\w+\)|[A-Z_][A-Z0-9_]*)["']?[\s,;)}]*$"#).unwrap()
});
/// redis.conf: a name, a space, the value.
static SPACED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?im)^([ \t]*(?:requirepass|masterauth)[ \t]+)(\S+)").unwrap());
static BEARER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b((?:bearer|basic)[ \t]+)([\w.~+/=-]{8,})").unwrap());
/// `scheme://user:password@host`, an `@` in the password included
static IN_URL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(://[^/\s:@"']*:)([^\s@"']+(?:@[^\s@"'/,]+)*)(@)"#).unwrap());
/// `https://token@host`, `https://token:x-oauth-basic@host`
static IN_HTTP: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)(\bhttps?://)([^/\s@"']+)(@)"#).unwrap());
static PRIVATE_KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?(-----END [A-Z ]*PRIVATE KEY-----|\z)")
        .unwrap()
});

/// Mark → what it stands for: made from the live object, to go back to a state that has marks.
pub type Marks = HashMap<String, Value>;

/// The key is in the Keychain, never in the file: without it, a mark can't be tried against a
/// list of likely passwords.
pub struct Masker {
    key: hmac::Key,
}

/// One object being cleaned: its marks depend on the object, so the file does not tell that two
/// objects share a value; the same value under another key of one object keeps its mark.
struct One<'a> {
    masker: &'a Masker,
    scope: String,
    marks: Option<&'a mut Marks>,
    /// A sentence of the cluster's, not something a person wrote.
    prose: bool,
}

impl Masker {
    pub fn new(key: &[u8]) -> Masker {
        Masker {
            key: hmac::Key::new(hmac::HMAC_SHA256, key),
        }
    }

    pub fn digest(&self, text: &str) -> String {
        let tag = hmac::sign(&self.key, text.as_bytes());
        tag.as_ref()[..8]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    /// A free text (an event's message) without what looks like a credential.
    pub fn text(&self, scope: &str, text: &str) -> String {
        let mut one = One {
            masker: self,
            scope: scope.into(),
            marks: None,
            prose: true,
        };
        one.text(text)
    }

    /// A pod template alone, for the revisions the cluster keeps.
    pub fn template(&self, scope: &str, mut t: Value) -> Value {
        let mut one = One {
            masker: self,
            scope: scope.into(),
            marks: None,
            prose: false,
        };
        one.walk(&mut t, "");
        t
    }

    /// The state to record of a `kind`; `marks` collects what each mark hides. `scope` names the
    /// context: the rest of the identity is the object's own.
    pub fn clean(&self, scope: &str, kind: &str, o: &Value, marks: Option<&mut Marks>) -> Value {
        let at = |p| str_at(o, p).unwrap_or("");
        let mut one = One {
            masker: self,
            scope: format!(
                "{scope}\0{kind}\0{}/{}",
                at("/metadata/namespace"),
                at("/metadata/name")
            ),
            marks,
            prose: false,
        };
        let mut v = o.clone();
        let Some(top) = v.as_object_mut() else {
            return Value::Null;
        };
        let status = top.remove("status").and_then(|s| status_of(kind, &s));
        top.remove("operation"); // Argo CD's request in progress
        let mut meta = top
            .remove("metadata")
            .and_then(|m| match m {
                Value::Object(m) => Some(m),
                _ => None,
            })
            .unwrap_or_default();
        meta.retain(|k, _| ["name", "namespace", "labels", "annotations"].contains(&k.as_str()));
        // always there, so that adding the first one is a change inside the map
        for k in ["labels", "annotations"] {
            if !meta.get(k).is_some_and(Value::is_object) || (kind == "Node" && k == "annotations")
            {
                meta.insert(k.into(), json!({}));
            }
        }
        top.insert("metadata".into(), Value::Object(meta));
        if kind == "Secret" {
            one.secret(top);
        } else {
            one.walk(&mut v, "");
        }
        if let Some(s) = status {
            v["status"] = s;
        }
        v
    }
}

/// What a kind's status says that is worth a line in the history; the rest is heartbeat.
fn status_of(kind: &str, s: &Value) -> Option<Value> {
    let conditions = || {
        let all: Map<String, Value> = s["conditions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| Some((c["type"].as_str()?.to_string(), c["status"].clone())))
            .collect();
        Value::Object(all)
    };
    let mut out = match kind {
        "Node" => {
            json!({"conditions": conditions(), "kubeletVersion": s["nodeInfo"]["kubeletVersion"]})
        }
        "Certificate" => json!({"conditions": conditions(), "notAfter": s["notAfter"]}),
        "Job" => json!({"conditions": conditions()}),
        "PersistentVolumeClaim" => json!({"phase": s["phase"], "capacity": s["capacity"]}),
        "Application" => json!({
            "sync": s["sync"]["status"], "health": s["health"]["status"],
            "revision": if s["sync"]["revision"].is_null() { &s["sync"]["revisions"] } else { &s["sync"]["revision"] },
        }),
        _ => return None,
    };
    out.as_object_mut()?.retain(|_, v| !v.is_null());
    Some(out)
}

fn is_mark(s: &str) -> bool {
    s.starts_with(MARK)
}

impl One<'_> {
    fn mark(&mut self, value: &str) -> String {
        if value.is_empty() || is_mark(value) {
            return value.into();
        }
        let id = self.masker.digest(&format!("{}\0{value}", self.scope));
        let m = format!("{MARK}{id}>");
        if let Some(marks) = self.marks.as_deref_mut() {
            marks.insert(m.clone(), value.into());
        }
        m
    }

    /// The same for a value that is not a text: going back gives it its type again.
    fn mark_number(&mut self, value: &Value) -> Value {
        let id = self
            .masker
            .digest(&format!("{}\0number\0{value}", self.scope));
        let m = format!("{MARK}{id}>");
        if let Some(marks) = self.marks.as_deref_mut() {
            marks.insert(m.clone(), value.clone());
        }
        m.into()
    }

    /// The keys and a mark for each value; annotations by name only, and no label that has a value.
    fn secret(&mut self, top: &mut Map<String, Value>) {
        let mut known: Vec<String> = Vec::new();
        for field in ["data", "stringData"] {
            for v in top
                .get(field)
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
                .map(|(_, v)| v)
            {
                let raw = v.as_str().unwrap_or_default().to_string();
                let clear = serde_json::from_value::<k8s_openapi::ByteString>(v.clone())
                    .ok()
                    .and_then(|b| String::from_utf8(b.0).ok());
                known.extend(clear);
                known.push(raw);
            }
        }
        known.retain(|k| !k.is_empty());
        top.retain(|k, _| {
            [
                "apiVersion",
                "kind",
                "metadata",
                "type",
                "immutable",
                "data",
                "stringData",
            ]
            .contains(&k.as_str())
        });
        for field in ["data", "stringData"] {
            for (_, v) in top
                .get_mut(field)
                .and_then(Value::as_object_mut)
                .into_iter()
                .flatten()
            {
                *v = match v.as_str() {
                    Some(s) => self.mark(s),
                    None => self.mark(&v.to_string()),
                }
                .into();
            }
        }
        let meta = &mut top["metadata"];
        if let Some(a) = meta["annotations"].as_object_mut() {
            a.retain(|k, _| !NOISE.iter().any(|n| k.starts_with(n)));
            for v in a.values_mut() {
                *v = self.mark(v.as_str().unwrap_or_default()).into();
            }
        }
        for (_, v) in meta["labels"].as_object_mut().into_iter().flatten() {
            let l = v.as_str().unwrap_or_default();
            if known
                .iter()
                .any(|k| k == l || (k.len() >= MIN_QUOTED && l.contains(k.as_str())))
            {
                *v = self.mark(l).into();
            }
        }
    }

    fn walk(&mut self, v: &mut Value, key: &str) {
        match v {
            // only names there, by Kubernetes' own definition
            Value::Object(_) if key != "imagePullSecrets" && ALL_UNDER.is_match(key) => self.all(v),
            Value::Object(m) => {
                m.retain(|_, v| !v.is_null());
                if key == "annotations" {
                    m.retain(|k, _| !NOISE.iter().any(|n| k.starts_with(n)));
                    // often the plain SHA of a Secret: guessing a weak value from it is easy
                    for (_, v) in m.iter_mut().filter(|(k, _)| is_checksum(k)) {
                        *v = self.mark(v.as_str().unwrap_or_default()).into();
                    }
                }
                // an environment variable, a Helm parameter; or `token: {value: x}`
                let name = m.get("name").and_then(Value::as_str);
                let named = [name, Some(key)]
                    .into_iter()
                    .flatten()
                    .any(|n| CREDENTIAL.is_match(n));
                match m.get_mut("value").filter(|_| named) {
                    Some(Value::String(s)) => *s = self.mark(s),
                    Some(v @ Value::Number(_)) => *v = self.mark_number(v),
                    _ => {}
                }
                // encrypted, and only useful to know that it changed
                if let Some(Value::Object(e)) = m.get_mut("encryptedData") {
                    for v in e.values_mut() {
                        *v = self.mark(v.as_str().unwrap_or_default()).into();
                    }
                }
                for (k, v) in m.iter_mut() {
                    self.walk(v, k);
                }
            }
            Value::Array(a) => {
                let mut flag = false; // `--password`, then its value
                for v in a {
                    let next = v
                        .as_str()
                        .is_some_and(|s| s.starts_with('-') && CREDENTIAL.is_match(s));
                    match v {
                        Value::String(s) if flag => *s = self.mark(s),
                        v => self.walk(v, key),
                    }
                    flag = next;
                }
            }
            // an image's name and tag look like `key: value`, and are what one wants to see
            Value::String(s) if key == "image" && s.len() <= LONG => {}
            Value::String(s) => {
                *s = if CREDENTIAL.is_match(key) || s.len() > LONG {
                    self.mark(s)
                } else {
                    self.text(s)
                };
            }
            Value::Number(_) if CREDENTIAL.is_match(key) => *v = self.mark_number(v),
            _ => {}
        }
    }

    /// The values of `password: |` and the like: the lines under the name, further to the right.
    fn blocks(&mut self, s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        let mut lines = s.split_inclusive('\n').peekable();
        while let Some(l) = lines.next() {
            out.push_str(l);
            let Some(c) = BLOCK.captures(l.trim_end_matches(['\n', '\r'])) else {
                continue;
            };
            let deep = |l: &str| l.len() - l.trim_start_matches([' ', '\t']).len();
            let mut block = String::new();
            while let Some(n) = lines.next_if(|n| {
                n.trim().is_empty() || deep(n) > c[1].len() || n.trim_start().starts_with("- ")
            }) {
                block.push_str(n);
            }
            let map = c.get(3).is_none_or(|k| k.as_str() == "{") && block.contains([':', '=']);
            // names of their own below: each is judged by its name
            if block.trim().is_empty() || (map && !ALL_UNDER.is_match(&c[2])) {
                out.push_str(&self.blocks(&block));
                continue;
            }
            let value = block.trim_end_matches(['\n', '\r']);
            out.push_str(&self.mark(value));
            out.push_str(&block[value.len()..]);
        }
        out
    }

    /// `name` and the `value` after it, masked unless it is a variable's name or masked already.
    fn pair(&mut self, name: &str, value: &str) -> String {
        if REFERENCE.is_match(value) || is_mark(value) {
            return format!("{name}{value}");
        }
        format!("{name}{}", self.mark(value))
    }

    fn doubt(&mut self, s: &str) -> String {
        let replaced = DOUBT.replace_all(s, |c: &Captures| {
            let value = c[2].trim_start_matches([' ', '\t', ':', '=', '>', ',', ')', ']', '}']);
            let name = &c[0][..c[0].len() - value.len()];
            // masked already, or another flag: what follows is looked at again
            let done = match value.find('>').filter(|_| is_mark(value)) {
                Some(end) => end + 1,
                None if value.starts_with("--") => 2,
                None if UPSTREAM.is_match(name) => 0,
                None => return self.pair(name, value),
            };
            format!("{name}{}{}", &value[..done], self.doubt(&value[done..]))
        });
        replaced.into_owned()
    }

    fn text(&mut self, s: &str) -> String {
        let s = PRIVATE_KEY.replace_all(s, |c: &Captures| self.mark(&c[0]));
        let s = NAME_VALUE.replace_all(&s, |c: &Captures| self.pair(&c[1], &c[2]));
        let s = NESTED.replace_all(&s, |c: &Captures| self.pair(&c[1], &c[2]));
        let s = VALUE_NAME.replace_all(&s, |c: &Captures| {
            format!("{}{}", self.pair(&c[1], &c[2]), &c[3])
        });
        let s = self.blocks(&s);
        let s = TAG.replace_all(&s, |c: &Captures| {
            format!("{}{}", self.pair(&c[1], &c[2]), &c[3])
        });
        let s = NAMED_TAG.replace_all(&s, |c: &Captures| {
            format!("{}{}", self.pair(&c[1], &c[2]), &c[3])
        });
        let s = SPACED.replace_all(&s, |c: &Captures| self.pair(&c[1], &c[2]));
        let s = BEARER.replace_all(&s, |c: &Captures| {
            // "basic authentication" is prose
            if c[2].len() < 20 && !c[2].contains(|c: char| c.is_ascii_digit() || c == '=') {
                return c[0].to_string();
            }
            format!("{}{}", &c[1], self.mark(&c[2]))
        });
        let s = IN_HTTP.replace_all(&s, |c: &Captures| {
            format!("{}{}{}", &c[1], self.mark(&c[2]), &c[3])
        });
        let s = IN_URL.replace_all(&s, |c: &Captures| {
            format!("{}{}{}", &c[1], self.mark(&c[2]), &c[3])
        });
        let s = LINE.replace_all(&s, |c: &Captures| self.pair(&c[1], &c[2]));
        let s = WORD.replace_all(&s, |c: &Captures| self.pair(&c[1], &c[2]));
        let s = FLAG.replace_all(&s, |c: &Captures| {
            if c[2].starts_with("--") {
                return c[0].to_string();
            }
            self.pair(&c[1], &c[2])
        });
        // the cluster's own messages name Secrets: `secret "x" not found` must stay readable
        if self.prose {
            return s.into_owned();
        }
        self.doubt(&s)
    }

    /// Every value under a name that says it all.
    fn all(&mut self, v: &mut Value) {
        match v {
            Value::String(s) => *s = self.mark(s),
            Value::Number(_) => *v = self.mark_number(v),
            Value::Array(a) => a.iter_mut().for_each(|v| self.all(v)),
            Value::Object(m) => m.values_mut().for_each(|v| self.all(v)),
            _ => {}
        }
    }
}

fn is_checksum(annotation: &str) -> bool {
    let a = annotation.to_lowercase();
    a.contains("checksum") || a.contains("hash") || a.contains("sha256")
}

// ---- diff --------------------------------------------------------------------------------------

/// One field that changed; absent on the side where it did not exist.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Change {
    #[serde(rename = "p")]
    pub path: String,
    #[serde(rename = "o", default, skip_serializing_if = "Option::is_none")]
    pub old: Option<Value>,
    #[serde(rename = "n", default, skip_serializing_if = "Option::is_none")]
    pub new: Option<Value>,
}

fn token(k: &str) -> String {
    k.replace('~', "~0").replace('/', "~1")
}

/// Lists of one length are compared item by item; otherwise the whole list is the change.
pub fn diff(a: &Value, b: &Value) -> Vec<Change> {
    fn go(a: &Value, b: &Value, path: String, out: &mut Vec<Change>) {
        match (a, b) {
            _ if a == b => {}
            (Value::Object(x), Value::Object(y)) => {
                let keys: std::collections::BTreeSet<&String> = x.keys().chain(y.keys()).collect();
                for k in keys {
                    let p = format!("{path}/{}", token(k));
                    match (x.get(k), y.get(k)) {
                        (Some(a), Some(b)) => go(a, b, p, out),
                        (old, new) => out.push(Change {
                            path: p,
                            old: old.cloned(),
                            new: new.cloned(),
                        }),
                    }
                }
            }
            (Value::Array(x), Value::Array(y)) if x.len() == y.len() => {
                for (i, (a, b)) in x.iter().zip(y).enumerate() {
                    go(a, b, format!("{path}/{i}"), out);
                }
            }
            _ => out.push(Change {
                path,
                old: Some(a.clone()),
                new: Some(b.clone()),
            }),
        }
    }
    let mut out = Vec::new();
    go(a, b, String::new(), &mut out);
    out
}

/// Puts `value` at `path`, making the maps on the way; `None` removes what is there.
fn put(root: &mut Value, path: &str, value: Option<Value>) {
    let mut at = root;
    let mut keys = path
        .split('/')
        .skip(1)
        .map(|k| k.replace("~1", "/").replace("~0", "~"))
        .peekable();
    while let Some(k) = keys.next() {
        let last = keys.peek().is_none();
        at = match at {
            Value::Array(a) => match k.parse::<usize>().ok().and_then(|i| a.get_mut(i)) {
                Some(v) if last => {
                    if let Some(n) = value {
                        *v = n;
                    }
                    return;
                }
                Some(v) => v,
                None => return,
            },
            Value::Object(m) if last => {
                match value {
                    Some(n) => m.insert(k, n),
                    None => m.remove(&k),
                };
                return;
            }
            Value::Object(m) => m.entry(k).or_insert_with(|| json!({})),
            _ => return,
        };
    }
}

/// `state` as it was before `changes`.
pub fn undo(state: &mut Value, changes: &[Change]) {
    for c in changes {
        put(state, &c.path, c.old.clone());
    }
}

/// The live object with the fields that differ between `now` (its clean state) and `then` put
/// back. A value the history only knows by its mark comes from the live object, if it is still
/// the same there; the others are named in the error.
pub fn go_back(
    live: &Value,
    now: &Value,
    then: &Value,
    marks: &Marks,
) -> Result<Value, Vec<String>> {
    let mut out = live.clone();
    let mut lost = Vec::new();
    for mut c in diff(now, then) {
        if c.path.starts_with("/status") {
            continue; // the cluster's business
        }
        // a checksum only says that something else changed: the live one stays
        if c.path.contains("/annotations/") && is_checksum(&c.path) {
            continue;
        }
        if let Some(n) = c.new.as_mut() {
            if !unmark(n, marks) {
                lost.push(c.path.clone());
                continue;
            }
        }
        put(&mut out, &c.path, c.new);
    }
    if lost.is_empty() {
        Ok(out)
    } else {
        Err(lost)
    }
}

/// Every mark in `v` replaced by its value; false when one is unknown.
fn unmark(v: &mut Value, marks: &Marks) -> bool {
    static ONE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(&format!("{MARK}[0-9a-f]{{16}}>")).unwrap());
    match v {
        Value::String(s) => {
            let mut known = true;
            if let Some(n @ Value::Number(_)) = marks.get(s.as_str()) {
                *v = n.clone();
                return true;
            }
            let full = ONE.replace_all(s, |c: &Captures| match marks.get(&c[0]) {
                Some(Value::String(v)) => v.clone(),
                Some(v) => v.to_string(),
                None => {
                    known = false;
                    c[0].to_string()
                }
            });
            // values hidden inside a hidden value (a key inside a masked text)
            let nested = known && full.contains(MARK) && *full != **s;
            *s = full.into_owned();
            known && (!nested || unmark(v, marks))
        }
        Value::Array(a) => a.iter_mut().all(|v| unmark(v, marks)),
        Value::Object(m) => m.values_mut().all(|v| unmark(v, marks)),
        _ => true,
    }
}

/// YAML to read or to diff: without the empty maps `clean` adds. "" for no object.
pub fn yaml(state: Option<&Value>) -> String {
    let Some(mut v) = state.cloned() else {
        return String::new();
    };
    if let Some(m) = v.get_mut("metadata").and_then(Value::as_object_mut) {
        m.retain(|_, v| v.as_object().is_none_or(|m| !m.is_empty()));
    }
    serde_yaml::to_string(&v).unwrap_or_default()
}

// ---- in plain words ----------------------------------------------------------------------------

fn short(v: &Option<Value>) -> String {
    let s = match v {
        None => return "nothing".into(),
        Some(Value::String(s)) => s.replace('\n', " "),
        Some(v) => v.to_string(),
    };
    if s.chars().count() > 60 {
        format!("{}…", s.chars().take(60).collect::<String>())
    } else {
        s
    }
}

/// `nginx:1.2` of `registry/team/nginx:1.2`.
fn image(v: &Option<Value>) -> String {
    let s = v.as_ref().and_then(Value::as_str).unwrap_or("?");
    s.rsplit('/').next().unwrap_or(s).chars().take(60).collect()
}

fn taints(v: &Option<Value>) -> String {
    let list = v.as_ref().and_then(Value::as_array).into_iter().flatten();
    let all: Vec<String> = list
        .map(|t| {
            format!(
                "{}:{}",
                t["key"].as_str().unwrap_or("?"),
                t["effect"].as_str().unwrap_or("?")
            )
        })
        .collect();
    if all.is_empty() {
        "none".into()
    } else {
        all.join(", ")
    }
}

/// `template`: the change makes new pods. `quiet`: only Argo CD's own status, and nothing broken.
#[derive(Debug, Clone, PartialEq)]
pub struct Told {
    pub summary: String,
    pub template: bool,
    pub quiet: bool,
}

const TEMPLATE: &str = "/spec/template/";

/// A change of a `kind` in one line, the most telling fields first.
pub fn tell(kind: &str, changes: &[Change]) -> Told {
    let mut said: Vec<(u8, String)> = Vec::new();
    let mut say = |rank: u8, s: String| said.push((rank, s));
    let mut keys: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for c in changes {
        let p = c.path.as_str();
        let last = || {
            p.rsplit('/')
                .next()
                .unwrap_or("")
                .replace("~1", "/")
                .replace("~0", "~")
        };
        let arrow = || format!("{} → {}", short(&c.old), short(&c.new));
        if p == "/spec/replicas" {
            say(0, format!("replicas {}", arrow()));
        } else if p.ends_with("/image") {
            say(0, format!("image {} → {}", image(&c.old), image(&c.new)));
        } else if p == "/spec/unschedulable" {
            let on = c.new == Some(Value::Bool(true));
            say(
                0,
                if on {
                    "closed to new pods (cordon)"
                } else {
                    "open to new pods again (uncordon)"
                }
                .into(),
            );
        } else if p == "/status/health" || p == "/status/sync" || p == "/status/phase" {
            say(1, arrow());
        } else if p == "/status/revision" {
            say(
                2,
                format!(
                    "revision {}",
                    c.new
                        .as_ref()
                        .and_then(Value::as_str)
                        .map_or("?".into(), |r| r.chars().take(7).collect::<String>())
                ),
            );
        } else if p == "/status/notAfter" {
            say(
                0,
                format!(
                    "certificate renewed, valid until {}",
                    short(&c.new).chars().take(10).collect::<String>()
                ),
            );
        } else if p.starts_with("/status/conditions/") {
            say(1, format!("{}: {}", last(), arrow()));
        } else if p.ends_with("/kubectl.kubernetes.io~1restartedAt") {
            say(1, "restart requested".into());
        } else if ["/data/", "/binaryData/", "/stringData/"]
            .iter()
            .any(|d| p.starts_with(d))
        {
            let what = match (&c.old, &c.new) {
                (None, _) => "added",
                (_, None) => "deleted",
                _ => "changed",
            };
            keys.entry(what).or_default().push(last());
        } else if p == "/data" {
            say(
                1,
                if c.new.is_none() {
                    "all keys deleted"
                } else {
                    "keys added"
                }
                .into(),
            );
        } else if p == "/spec/taints" {
            say(2, format!("taints {} → {}", taints(&c.old), taints(&c.new)));
        } else if let Some(m) = (c.old.as_ref().or(c.new.as_ref()))
            .and_then(Value::as_object)
            .filter(|_| p.ends_with("/annotations") || p.ends_with("/labels"))
        {
            let names: Vec<&str> = m.keys().take(3).map(String::as_str).collect();
            say(3, format!("{} {}", last(), names.join(", ")));
        } else if let Some(t) = p.strip_prefix(TEMPLATE) {
            say(3, t.trim_start_matches("spec/").replace("~1", "/"));
        } else {
            say(3, p[1..].replace("~1", "/"));
        }
    }
    // the same value (or its mark) gone from a key and come under another: a rename
    let gone: Vec<&Change> = changes
        .iter()
        .filter(|c| c.new.is_none() && c.path.starts_with("/data/"))
        .collect();
    for g in gone {
        let to = changes
            .iter()
            .find(|c| c.old.is_none() && c.path.starts_with("/data/") && c.new == g.old);
        if let Some(to) = to {
            let name = |c: &Change| {
                c.path["/data/".len()..]
                    .replace("~1", "/")
                    .replace("~0", "~")
            };
            let (a, b) = (name(g), name(to));
            for list in keys.values_mut() {
                list.retain(|k| *k != a && *k != b);
            }
            say(0, format!("key {a} renamed to {b}"));
        }
    }
    for (what, list) in keys.into_iter().filter(|(_, l)| !l.is_empty()) {
        let n = list.len();
        let s = if n > 1 { "s" } else { "" };
        let more = if n > 3 {
            format!(" and {} more", n - 3)
        } else {
            String::new()
        };
        say(
            1,
            format!("key{s} {what}: {}{more}", list[..n.min(3)].join(", ")),
        );
    }
    said.sort_by_key(|(rank, _)| *rank);
    let n = said.len();
    let mut summary = said
        .into_iter()
        .take(3)
        .map(|(_, s)| s)
        .collect::<Vec<_>>()
        .join(" · ");
    if n > 3 {
        summary.push_str(&format!(" · and {} more", n - 3));
    }
    let broken = |c: &Change| {
        matches!(
            c.new.as_ref().and_then(Value::as_str),
            Some("Degraded" | "Missing")
        )
    };
    Told {
        summary,
        template: changes.iter().any(|c| c.path.starts_with(TEMPLATE)),
        quiet: kind == "Application"
            && changes
                .iter()
                .all(|c| c.path.starts_with("/status/") && !broken(c)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m() -> Masker {
        Masker::new(b"k")
    }
    fn y(t: &str) -> Value {
        serde_yaml::from_str(t).unwrap()
    }
    fn clean(kind: &str, o: &Value) -> Value {
        m().clean("c", kind, o, None)
    }

    const SECRET: &str = r#"
apiVersion: v1
kind: Secret
type: Opaque
metadata:
  name: db
  namespace: shop
  labels: {app: web, oops: hunter2}
  annotations:
    kubectl.kubernetes.io/last-applied-configuration: '{"data":{"url":"aHVudGVyMg=="}}'
    note: "the password is hunter2"
data: {url: aHVudGVyMg==, pin: MQ==}
"#;

    #[test]
    fn a_secret_keeps_its_keys_and_no_value_in_any_form() {
        let s = clean("Secret", &y(SECRET));
        let t = s.to_string();
        for v in ["aHVudGVyMg", "hunter2", "MQ=="] {
            assert!(!t.contains(v), "{t}");
        }
        assert!(s["data"]["url"].is_string() && s["data"]["pin"].is_string());
        assert_eq!(s["metadata"]["labels"]["app"], "web");
        // another key, another mark; and not the same in another Secret with the same value
        assert_ne!(
            Masker::new(b"other").clean("c", "Secret", &y(SECRET), None),
            s
        );
        let other = y(&SECRET.replace("name: db", "name: db2"));
        assert_ne!(clean("Secret", &other)["data"]["url"], s["data"]["url"]);
    }

    #[test]
    fn a_renamed_key_and_a_changed_value_are_told_without_the_value() {
        let a = clean("Secret", &y(SECRET));
        let b = clean("Secret", &y(&SECRET.replace("data: {url:", "data: {dsn:")));
        assert_eq!(
            tell("Secret", &diff(&a, &b)).summary,
            "key url renamed to dsn"
        );
        let c = clean("Secret", &y(&SECRET.replace("MQ==", "Mg==")));
        assert_eq!(tell("Secret", &diff(&a, &c)).summary, "key changed: pin");
    }

    const DEPLOY: &str = r#"
apiVersion: apps/v1
kind: Deployment
metadata:
  name: web
  namespace: shop
  uid: u1
  resourceVersion: "5"
  annotations: {deployment.kubernetes.io/revision: "3"}
  managedFields: [{manager: kubectl}]
spec:
  replicas: 2
  template:
    metadata: {annotations: {checksum/secret: abcdef}}
    spec:
      containers:
      - name: web
        image: ghcr.io/x/my-token:1.0
        args: ["--password", "p4ss-arg", "--api-key=k3y-arg", "--token=$(TOKEN)"]
        env:
        - {name: DB_PASSWORD, value: p4ss-env}
        - {name: DATABASE_URL, value: "postgres://u:p4ss-url@db/x"}
        - {name: MODE, value: fast}
status: {readyReplicas: 2}
"#;

    #[test]
    fn credentials_outside_secrets_are_masked_and_noise_is_left_out() {
        let s = clean("Deployment", &y(DEPLOY));
        let t = s.to_string();
        for v in [
            "p4ss",
            "k3y-arg",
            "abcdef",
            "readyReplicas",
            "managedFields",
            "revision",
            "\"uid\"",
        ] {
            assert!(!t.contains(v), "{v} in {t}");
        }
        for v in ["my-token:1.0", "fast", "postgres://u:", "@db/x", "$(TOKEN)"] {
            assert!(t.contains(v), "{v} not in {t}");
        }
        let cm = y("{kind: ConfigMap, metadata: {name: c}, data: {app.yaml: \"db:\\n  password: two words\\n  host: db1\\n\", tls.key: zzz, big: x}}");
        let t = clean("ConfigMap", &cm).to_string();
        assert!(
            !t.contains("two words") && !t.contains("words") && !t.contains("zzz"),
            "{t}"
        );
        assert!(t.contains("host: db1"));
        let pem = "a\n-----BEGIN RSA PRIVATE KEY-----\nMIIabc\n-----END RSA PRIVATE KEY-----\nb";
        let t = m().text("s", pem);
        assert!(
            !t.contains("MIIabc") && t.starts_with("a\n") && t.ends_with("\nb"),
            "{t}"
        );
    }

    #[test]
    fn credentials_in_their_usual_shapes_are_masked() {
        let text = |s: &str| m().text("s", s);
        // as in a ConfigMap, where the rest of the line goes in doubt
        let written = |s: &str| {
            let c = clean("ConfigMap", &json!({"kind": "ConfigMap", "data": {"f": s}}));
            c["data"]["f"].as_str().unwrap().to_string()
        };
        for t in [
            "DB_PASS=zzz9",
            "SECRET_KEY_BASE=zzz9",
            "TOKEN_GITHUB: zzz9",
            "REDIS_AUTH: zzz9",
            "SIGNING_KEY=zzz9",
            "dbPass: zzz9",
            "password: 99999zzz9",
            "a:\n  password: |\n    zzz9\n    zzz9 b\n  host: h\n",
            "a:\n  password: >-\n    zzz9\n",
            "tokens:\nadmin_token:\n  - zzz9\nhost: h",
            "curl -H 'Authorization: Bearer zzz9'",
            "header is bearer zzz9zzz9zzz9",
            r#"{"auths":{"r.io":{"auth":"zzz9"}}}"#,
            "client-key-data: zzz9",
            "requirepass zzz9",
            "https://zzz9@github.com/o/r",
            "https://zzz9:x-oauth-basic@github.com/o/r",
            "postgres://u:zz/zzz9@db/x",
            // what a parser per format would miss: anything on the line after the name
            r#"sh -c "redis-server --requirepass zzz9 --port 1""#,
            "run --password zzz9 && x --token 'zzz9 b'",
            "mysql --password \"zzz9 b\"",
            "<db><password>zzz9</password><host>h</host></db>",
            "<Secret kind=\"a\">\n  zzz9\n</Secret>",
            "<property name=\"password\" value=\"zzz9\"/>",
            "define('DB_PASSWORD', 'zzz9');",
            "define( \"DB_PASSWORD\", \"zzz9\" );",
            "'password' => 'zzz9',",
            "password := zzz9",
            "password = one zzz9",
            "export DB_PASS=one zzz9",
            "set password zzz9",
            "# the password is zzz9",
            "passwords:\n  - zzz9\n  - zzz9 b\nhost: h",
            "passwords:\n- zzz9\nhost: h",
            "passwords: [zzz9, b]",
            "\"passwords\": [\n  \"zzz9\"\n]",
            "passwords:\n  joe: zzz9\nhost: h",
            "- name: DB_PASSWORD\n  value: zzz9\n- name: B",
            "- name: DB_PASSWORD\n  value: |\n    zzz9\n",
            "value: zzz9\nname: DB_PASSWORD",
            r#"[{"name":"DB_PASSWORD","value":"zzz9"}]"#,
            r#"[{"value":"zzz9","name":"DB_PASSWORD"}]"#,
            "[{\\\"password\\\":\\\"zzz9\\\"}]",
            "DB_PW=zzz9",
            "dbPw: zzz9",
            "password2: zzz9",
            "PASSWORD=${X:-zzz9}",
            "password: $2a$10$zzz9",
            "DBPASS=zzz9",
            "POSTGRESPASS=zzz9",
            "APPPASS: zzz9",
            "JWTKEY=zzz9",
            "licenseKey: zzz9",
            "proxy_pass http://u:zzz9@h;",
            "db_pass zzz9",
            "MYSQL_ROOTPASS: zzz9",
            "dbpass=zzz9",
            "bindPW: zzz9",
            "rootpw zzz9",
            "signingKey: zzz9",
            "masterKey: zzz9",
            "AccountName=a;AccountKey=zzz9==;EndpointSuffix=x",
            "<property name=\"connection.password\">zzz9</property>",
            "password: 'ab''zzz9'",
            "postgres://u:p@zzz9@db/x",
            "clientSecret:\n  value: zzz9\n",
            "token: {value: zzz9}",
            "{\"token\": {\"value\": \"zzz9\"}}",
        ] {
            let got = written(t);
            assert!(!got.contains("zzz9") && got.contains(MARK), "{t} -> {got}");
            // and comes back as it was
            let live = json!({"kind": "ConfigMap", "data": {"f": t}});
            let mut marks = Marks::new();
            let mut v = m().clean("c", "ConfigMap", &live, Some(&mut marks));
            assert!(unmark(&mut v, &marks));
            assert_eq!(v["data"]["f"], t);
        }
        for t in [
            "bypass: true",
            "author: joe",
            "compass=north",
            "basic authentication failed",
            "http://web:80/healthz",
            "ssh://git@github.com/o/r",
            "auth:\n  enabled: true\n  issuer: https://x\n",
            "topologyKey: zone",
            "partitionKey: id",
            "location / {\n  proxy_pass http://web:80;\n  fastcgi_pass php:9000;\n}",
            "DB_PASSWORD=$DB_PASSWORD",
            "--password ${DB_PASSWORD}",
            "- name: HOST\n  value: h\n- name: DB_PASSWORD\n  valueFrom: x",
        ] {
            assert_eq!(written(t), t);
        }
        assert!(text("a:\n  password: |\n    zzz9\n  host: h\n").ends_with("\n  host: h\n"));
        // only the value goes where the shape is known
        assert!(text("sh -c 'x --password zzz9 --port 1'").ends_with("--port 1'"));
        assert!(text("<password>zzz9</password><host>h</host>").ends_with("<host>h</host>"));
        // the cluster's own sentences stay readable
        let said = "MountVolume.SetUp failed: secret \"db-tls\" not found";
        assert_eq!(text(said), said);
        let map =
            y("{kind: ConfigMap, data: {note: 'the password is zzz9', a: 'x --password zzz9'}}");
        let map = clean("ConfigMap", &map).to_string();
        assert!(!map.contains("zzz9"), "{map}");
        let nested =
            y("{kind: X, spec: {clientSecret: {value: zzz9}, token: {value: 5, from: here}}}");
        let nested = clean("X", &nested);
        assert!(!nested.to_string().contains("zzz9") && nested["spec"]["token"]["value"] != 5);
        assert_eq!(nested["spec"]["token"]["from"], "here");
        let under = y("{kind: X, spec: {passwords: {joe: zzz9, all: [zzz9, 5]}, imagePullSecrets: [{name: reg}]}}");
        let under = clean("X", &under).to_string();
        assert!(!under.contains("zzz9") && under.contains("reg"), "{under}");
        // the fields Kubernetes itself names so are not credentials
        let pod = y("{kind: X, spec: {secretName: s, tokenExpirationSeconds: 60, secretKeyRef: {key: k, name: n}, automountServiceAccountToken: true}}");
        assert_eq!(clean("X", &pod)["spec"], pod["spec"]);
    }

    #[test]
    fn a_number_and_a_block_are_masked_and_come_back_as_they_were() {
        let app = |n: i64, host: &str| {
            json!({"kind": "Application", "metadata": {}, "spec": {"db": {"password": n, "port": 5432},
                "host": host, "values": "a:\n  password: |\n    line1\n    line2\n  b: 1\n"}})
        };
        let then = clean("Application", &app(778899, "a"));
        let t = then.to_string();
        assert!(
            !t.contains("778899") && !t.contains("line1") && t.contains("5432"),
            "{t}"
        );
        let live = app(778899, "b");
        let mut marks = Marks::new();
        let now = m().clean("c", "Application", &live, Some(&mut marks));
        assert_eq!(
            go_back(&live, &now, &then, &marks).unwrap(),
            app(778899, "a")
        );
        // put back through the marks themselves
        let mut spec = then["spec"].clone();
        assert!(unmark(&mut spec, &marks));
        assert_eq!(spec, app(778899, "a")["spec"]);
    }

    #[test]
    fn what_is_sealed_is_known_by_its_mark() {
        let s = y(
            "{kind: SealedSecret, metadata: {name: s}, spec: {encryptedData: {url: AgBcipher}}}",
        );
        let t = clean("SealedSecret", &s).to_string();
        assert!(!t.contains("AgBcipher") && t.contains("url"), "{t}");
    }

    #[test]
    fn diff_then_undo_gives_the_old_state_back() {
        let a = clean("Deployment", &y(DEPLOY));
        let new = DEPLOY
            .replace("replicas: 2\n", "replicas: 5\n")
            .replace(":1.0", ":2.0")
            .replace("- {name: MODE, value: fast}", "");
        let b = clean("Deployment", &y(&new));
        let d = diff(&a, &b);
        let told = tell("Deployment", &d);
        assert!(told.template);
        assert!(
            told.summary
                .starts_with("replicas 2 → 5 · image my-token:1.0 → my-token:2.0"),
            "{}",
            told.summary
        );
        let stored: Vec<Change> =
            serde_json::from_str(&serde_json::to_string(&d).unwrap()).unwrap();
        let mut back = b;
        undo(&mut back, &stored);
        assert_eq!(back, a);
    }

    #[test]
    fn going_back_keeps_what_the_history_does_not_know_and_refuses_a_lost_value() {
        let mk = m();
        let then = clean("Deployment", &y(DEPLOY));
        let live = y(&DEPLOY
            .replace("replicas: 2\n", "replicas: 5\n")
            .replace("abcdef", "ffff"));
        let mut marks = Marks::new();
        let now = mk.clean("c", "Deployment", &live, Some(&mut marks));
        let back = go_back(&live, &now, &then, &marks).unwrap();
        let mut want = live.clone();
        want["spec"]["replicas"] = json!(2);
        assert_eq!(
            back, want,
            "only the replicas: status, uid, checksum, annotations are the live ones"
        );
        // the image went back with the list it is in; the password is the same: taken from the live one
        let live = y(&DEPLOY.replace("- {name: MODE, value: fast}", ""));
        let mut marks = Marks::new();
        let now = mk.clean("c", "Deployment", &live, Some(&mut marks));
        let back = go_back(&live, &now, &then, &marks).unwrap();
        assert_eq!(back["spec"], y(DEPLOY)["spec"]);
        // the password changed since: its old value is not known
        let live = y(&DEPLOY.replace("p4ss-env", "new-one"));
        let mut marks = Marks::new();
        let now = mk.clean("c", "Deployment", &live, Some(&mut marks));
        let lost = go_back(&live, &now, &then, &marks).unwrap_err();
        assert_eq!(lost, ["/spec/template/spec/containers/0/env/0/value"]);
    }

    #[test]
    fn a_heartbeat_is_not_a_change_and_a_node_going_down_is() {
        let node = |ready: &str, beat: &str| {
            y(&format!("{{kind: Node, metadata: {{name: n, annotations: {{x: \"{beat}\"}}}}, status: {{conditions: [{{type: Ready, status: \"{ready}\", lastHeartbeatTime: \"{beat}\"}}]}}}}"))
        };
        assert!(diff(
            &clean("Node", &node("True", "1")),
            &clean("Node", &node("True", "2"))
        )
        .is_empty());
        let d = diff(
            &clean("Node", &node("True", "1")),
            &clean("Node", &node("False", "2")),
        );
        assert_eq!(tell("Node", &d).summary, "Ready: True → False");
    }
}
