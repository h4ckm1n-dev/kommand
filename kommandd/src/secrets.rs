//! A Secret's values never leave kommandd unless asked (`reveal`):
//! each is replaced by a mark that says only whether it changed. An edit sends the
//! marks back and gets the live values in their place, so a mark is never stored.

use std::hash::{BuildHasher, RandomState};
use std::sync::LazyLock;

use k8s_openapi::ByteString;
use kube::api::DynamicObject;
use regex::Regex;
use serde_json::{Map, Value};

use crate::discovery::ResourceInfo;

/// Where tools keep a copy of the whole object, values included (Rancher's is compressed).
const COPIES: [&str; 3] = [
    "kubectl.kubernetes.io/last-applied-configuration",
    "kapp.k14s.io/original",
    "objectset.rio.cattle.io/applied",
];
/// A clear value shorter than this is not looked for in annotations: "1" is everywhere.
pub(crate) const MIN_CLEAR: usize = 4;
/// Neither base64 nor JSON starts like this.
pub(crate) const MARK: &str = "<masked ";

pub fn is_secret(res: &ResourceInfo) -> bool {
    res.group.is_empty() && res.kind == "Secret"
}

/// Keyed with a random key of this process: a short value can't be guessed from its mark.
/// After a restart the marks differ, and an edit in progress is refused as out of date.
pub(crate) fn mark(value: &str) -> String {
    static KEY: LazyLock<RandomState> = LazyLock::new(RandomState::new);
    if value.starts_with(MARK) {
        return value.into(); // masked already
    }
    format!("{MARK}{:016x}>", KEY.hash_one(value))
}

/// A whole mark, and nothing around it.
pub(crate) fn is_mark(s: &str) -> bool {
    s.strip_prefix(MARK)
        .and_then(|s| s.strip_suffix('>'))
        .is_some_and(|h| h.len() == 16 && h.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// A tool's words without the values it was given, in any form it may quote them: as they are, line by
/// line, escaped as JSON (once or twice, with Go's `\u003c`), in base64. The longest first: a
/// value that is part of another must not leave the rest of it readable.
pub(crate) fn hide<'a>(text: &str, values: impl IntoIterator<Item = &'a str>) -> String {
    let json = |s: &str| {
        let q = serde_json::to_string(s).unwrap_or_default();
        q[1..q.len() - 1].to_string()
    };
    let go = |s: &str| {
        s.replace('<', "\\u003c")
            .replace('>', "\\u003e")
            .replace('&', "\\u0026")
    };
    let mut forms: Vec<String> = Vec::new();
    for v in values {
        for s in std::iter::once(v).chain(v.lines().map(str::trim)) {
            let j = json(s);
            let b64 = serde_json::to_value(ByteString(s.as_bytes().to_vec())).unwrap_or_default();
            forms.extend([s.into(), json(&j), json(&go(&j)), go(&j), j]);
            forms.extend(b64.as_str().map(String::from));
        }
    }
    forms.retain(|f| f.len() >= MIN_CLEAR);
    forms.sort_by(|a, b| (b.len(), a).cmp(&(a.len(), b)));
    forms.dedup();
    let mut out = text.to_string();
    for f in &forms {
        out = out.replace(f.as_str(), "<masked>");
    }
    out
}

fn map<'a>(o: &'a mut DynamicObject, field: &str) -> Option<&'a mut Map<String, Value>> {
    o.data.get_mut(field)?.as_object_mut()
}

pub(crate) fn clear(v: &Value) -> Option<String> {
    let b = serde_json::from_value::<ByteString>(v.clone()).ok()?;
    String::from_utf8(b.0).ok()
}

/// The values of these versions of a Secret, as stored and in clear.
fn values(of: &[&DynamicObject]) -> Vec<String> {
    let mut out = Vec::new();
    for v in of
        .iter()
        .filter_map(|o| o.data.get("data")?.as_object())
        .flat_map(|m| m.values())
    {
        out.extend(v.as_str().filter(|s| !s.is_empty()).map(String::from));
        out.extend(clear(v).filter(|c| c.len() >= MIN_CLEAR));
    }
    // a manifest not sent to the cluster yet may still have it
    out.extend(
        of.iter()
            .filter_map(|o| o.data.get("stringData")?.as_object())
            .flat_map(|m| m.values())
            .filter_map(Value::as_str)
            .filter(|s| s.len() >= MIN_CLEAR && !s.starts_with(MARK))
            .map(String::from),
    );
    out
}

fn mask_annotations(o: &mut DynamicObject, values: &[String]) {
    for (k, v) in o.metadata.annotations.iter_mut().flatten() {
        if COPIES.contains(&k.as_str()) || values.iter().any(|x| v.contains(x)) {
            *v = mark(v);
        }
    }
}

/// The Secret with a mark for each value; its keys stay readable. An annotation that quotes a
/// value of the Secret, or of `others` (its versions before and after an edit), is masked too.
pub fn mask(mut o: DynamicObject, others: &[&DynamicObject]) -> DynamicObject {
    let mut known = values(&[&o]);
    known.extend(values(others));
    for field in ["data", "stringData"] {
        for v in map(&mut o, field).into_iter().flat_map(|m| m.values_mut()) {
            *v = mark(v.as_str().unwrap_or_default()).into();
        }
    }
    mask_annotations(&mut o, &known);
    o
}

/// The Secret with its values readable: text goes to `stringData` (what one would write),
/// binary stays base64 in `data`.
pub fn reveal(mut o: DynamicObject) -> DynamicObject {
    let known = values(&[&o]);
    mask_annotations(&mut o, &known);
    let mut text = Map::new();
    if let Some(data) = map(&mut o, "data") {
        data.retain(|k, v| match clear(v) {
            Some(p) => {
                text.insert(k.clone(), p.into());
                false
            }
            None => true,
        });
        if data.is_empty() {
            o.data.as_object_mut().map(|m| m.remove("data"));
        }
    }
    if !text.is_empty() {
        o.data["stringData"] = text.into();
    }
    o
}

/// `kubectl describe` of a Secret gives sizes for values, but prints annotations, copies of the
/// object included: they are left out. It also prints a service account's token in clear: under
/// `Data`, only sizes are kept.
pub fn describe(text: &str) -> String {
    let mut out = String::new();
    let (mut skipping, mut data) = (false, false);
    for line in text.lines() {
        // a value over several lines is indented
        skipping = skipping && line.starts_with(' ');
        if line.starts_with("Annotations:") && !line.trim_end().ends_with("<none>") {
            skipping = true;
            out.push_str("Annotations:  (see the YAML, where the values are masked)\n");
        }
        if data && !line.trim().is_empty() && !line.ends_with(" bytes") {
            // a value; its following lines, if any, have no key to show
            if let Some((key, _)) = line.split_once(':') {
                out.push_str(&format!("{key}:  (masked value)\n"));
            }
            continue;
        }
        data = data || line == "====";
        if !skipping {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// Puts the live values back where `edit` still has their marks (under another key too: a key
/// renamed keeps its value). Anything else under `data` is refused: a clear word such as
/// "password" is also valid base64, and the masked diff could not show that it was stored as
/// garbage. A mark left anywhere is refused too.
pub fn unmask(edit: &mut DynamicObject, live: &DynamicObject) -> Result<(), String> {
    let mut copy = live.clone();
    let values: Vec<Value> = map(&mut copy, "data")
        .into_iter()
        .flat_map(|m| m.values().cloned())
        .collect();
    for (k, v) in map(edit, "data").into_iter().flatten() {
        let real = values
            .iter()
            .find(|r| *r == v || r.as_str().map(mark).as_deref() == v.as_str());
        *v = real
            .ok_or_else(|| {
                format!("\"{k}\": a new value is written in clear text under stringData, not under data (there, leave the masked value as it is)")
            })?
            .clone();
    }
    for (k, v) in edit.metadata.annotations.iter_mut().flatten() {
        let real = live.metadata.annotations.as_ref().and_then(|a| a.get(k));
        if let Some(r) = real.filter(|r| mark(r) == *v) {
            *v = r.clone();
        }
    }
    if serde_json::to_string(&*edit).is_ok_and(|s| s.contains(MARK)) {
        return Err("A masked value was moved or changed: it can only be kept under data, or in its annotation".into());
    }
    Ok(())
}

// ---- the other kinds ------------------------------------------------------------------------------

/// Best effort, never a promise: a pod's variable named like a secret, or a URL with a password.
pub(crate) fn looks_secret(name: &str, value: &str) -> bool {
    static NAME: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)pass|pwd|token|secret|credential|private|api_?key|(^|[_.-])key$")
            .expect("fixed")
    });
    static URL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"://[^/\s:@]*:[^/\s@]+@").expect("fixed"));
    // `$(OTHER)` is a reference, not a value
    static REF: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\$\([\w.-]+\)").expect("fixed"));
    let value = REF.replace_all(value, "");
    !value.is_empty() && (NAME.is_match(name) || URL.is_match(&value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tool_s_words_hide_a_value_in_every_form() {
        let vals = [
            "pa\"ss\\w<rd",
            "line-one\nline-two",
            "hunter22-long",
            "hunter22",
        ];
        let text = r#"a pa"ss\w<rd b pa\"ss\\w<rd c pa\"ss\\w\u003crd d pa\\\"ss e line-one\nline-two f line-two g hunter22-long h aHVudGVyMjI="#;
        let out = hide(text, vals);
        for left in ["ss\\w", "line", "hunter", "-long", "aHVu", "rd"] {
            assert!(!out.contains(left), "{left}: {out}");
        }
        assert_eq!(
            hide("an 80 here", ["80", "an"]),
            "an 80 here",
            "too short to look for"
        );
    }

    fn secret() -> DynamicObject {
        // url = "s3cret", key = "tls", bin = 0xff 0xfe
        serde_yaml::from_str(
            r#"
apiVersion: v1
kind: Secret
metadata:
  name: db
  annotations: {kubectl.kubernetes.io/last-applied-configuration: '{"data":{"url":"czNjcmV0"}}'}
data: {url: czNjcmV0, key: dGxz, bin: "//4="}
"#,
        )
        .unwrap()
    }
    fn yaml(o: &DynamicObject) -> String {
        serde_yaml::to_string(o).unwrap()
    }

    #[test]
    fn a_masked_secret_has_its_keys_and_no_value_even_in_the_annotation() {
        let m = mask(secret(), &[]);
        let y = yaml(&m);
        for v in ["czNjcmV0", "dGxz", "//4=", "s3cret"] {
            assert!(!y.contains(v), "{y}");
        }
        assert!(y.contains("url:") && y.contains("bin:"));
        assert_eq!(yaml(&mask(m, &[])), y, "masking twice changes nothing");
    }

    #[test]
    fn revealed_text_is_readable_and_binary_stays_base64() {
        let r = reveal(secret());
        assert_eq!(
            r.data["stringData"],
            serde_json::json!({"url": "s3cret", "key": "tls"})
        );
        assert_eq!(r.data["data"], serde_json::json!({"bin": "//4="}));
        assert!(!yaml(&r).contains("czNjcmV0"));
    }

    #[test]
    fn an_edit_gets_the_live_values_back_a_renamed_key_too() {
        let live = secret();
        let mut e: DynamicObject = serde_yaml::from_str(&yaml(&mask(live.clone(), &[]))).unwrap();
        let d = map(&mut e, "data").unwrap();
        let url = d.remove("url").unwrap();
        d.insert("dsn".into(), url);
        unmask(&mut e, &live).unwrap();
        assert_eq!(
            e.data["data"],
            serde_json::json!({"dsn": "czNjcmV0", "key": "dGxz", "bin": "//4="})
        );
        assert_eq!(e.metadata.annotations, live.metadata.annotations);
    }

    #[test]
    fn a_mark_that_is_no_live_value_is_never_sent() {
        let live = secret();
        for (field, v) in [
            ("data", mark("other")),
            ("data", format!("{MARK}00>")),
            ("stringData", mark("czNjcmV0")),
        ] {
            let mut e = mask(live.clone(), &[]);
            e.data[field]["url"] = v.into();
            assert!(unmask(&mut e, &live).is_err(), "{field}");
        }
        // moved to another annotation, or damaged
        for (k, v) in [("note", mark("czNjcmV0")), (COPIES[0], mark("x"))] {
            let mut e = mask(live.clone(), &[]);
            let a = e.metadata.annotations.as_mut().unwrap();
            a.insert(k.into(), v);
            assert!(unmask(&mut e, &live).is_err(), "{k}");
        }
    }

    #[test]
    fn describe_leaves_annotations_out_and_keeps_the_rest() {
        let t = "Name:  db\nAnnotations:  a: s3cret\n              b:\n                s3cret\n\nType:  Opaque\n\nurl:  6 bytes\n";
        let d = describe(t);
        assert!(!d.contains("s3cret"), "{d}");
        assert!(d.ends_with("\n\nType:  Opaque\n\nurl:  6 bytes\n"), "{d}");
        let sa = "Name:  sa\n\nType:  kubernetes.io/service-account-token\n\nData\n====\nca.crt:  570 bytes\ntoken:  eyJhbGciOi.s3cret\n";
        let d = describe(sa);
        assert!(
            !d.contains("eyJ") && d.contains("ca.crt:  570 bytes\ntoken:  (masked value)\n"),
            "{d}"
        );
        let none = "Name:  db\nAnnotations:  <none>\n";
        assert_eq!(describe(none), none);
    }

    #[test]
    fn a_new_value_under_data_is_refused_even_when_it_looks_like_base64() {
        let live = secret();
        for v in ["password", "hunter2!", "bmV3"] {
            let mut e = mask(live.clone(), &[]);
            e.data["data"]["url"] = v.into();
            assert!(unmask(&mut e, &live).unwrap_err().contains("stringData"));
        }
    }

    #[test]
    fn annotations_that_copy_a_value_are_masked_before_and_after_an_edit() {
        let mut live = secret();
        let a = live.metadata.annotations.as_mut().unwrap();
        a.insert("kapp.k14s.io/original".into(), "x".into());
        a.insert("mine/dsn".into(), "pg://s3cret@db".into());
        a.insert("mine/note".into(), "nothing".into());
        let y = yaml(&mask(live.clone(), &[]));
        assert!(
            !y.contains("s3cret") && y.contains("mine/note: nothing"),
            "{y}"
        );
        assert!(!yaml(&reveal(live.clone())).contains("pg://"));
        let mut after = live.clone();
        after.data["data"]["url"] = "bmV3".into();
        assert!(
            !yaml(&mask(after, &[&live])).contains("s3cret"),
            "the old value in the diff"
        );
        let mut e = mask(live.clone(), &[]);
        unmask(&mut e, &live).unwrap();
        assert_eq!(e.metadata.annotations, live.metadata.annotations);
    }
}
