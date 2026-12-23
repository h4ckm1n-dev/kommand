//! Loose search, as fzf does: the letters typed, in order, near each other. Pure.

/// What was typed: words that must all be found, in any order, case ignored.
pub struct Query(Vec<Vec<char>>);

pub struct Found {
    pub score: i32,
    /// Where each letter was found, in characters, sorted.
    pub at: Vec<usize>,
}

const LETTER: i32 = 16;
/// Right after the letter before it.
const NEXT: i32 = 10;
/// Where a word starts.
const START: i32 = 8;
const GAP: i32 = 2;

fn lower(c: char) -> char {
    if c.is_ascii() {
        c.to_ascii_lowercase()
    } else {
        c.to_lowercase().next().unwrap_or(c)
    }
}

impl Query {
    pub fn new(q: &str) -> Query {
        Query(
            q.split_whitespace()
                .map(|w| w.chars().map(lower).collect())
                .collect(),
        )
    }

    /// `buf` is only there to be used again from one line to the next.
    pub fn find(&self, text: &str, buf: &mut Vec<char>) -> Option<Found> {
        buf.clear();
        buf.extend(text.chars().map(lower));
        let mut found = Found {
            score: 0,
            at: Vec::new(),
        };
        for word in &self.0 {
            let (score, at) = best(buf, word)?;
            found.score += score;
            found.at.extend(at);
        }
        found.at.sort_unstable();
        found.at.dedup();
        (!found.at.is_empty()).then_some(found)
    }
}

/// The best place of `word` in `text`. Letters too far apart are chance, not a match: in a long
/// line any word could be found.
fn best(text: &[char], word: &[char]) -> Option<(i32, Vec<usize>)> {
    let within = word.len() * 3 + 2;
    let mut best: Option<(i32, Vec<usize>)> = None;
    for start in (0..text.len()).filter(|i| text[*i] == word[0]) {
        let mut at = Vec::with_capacity(word.len());
        at.push(start);
        let end = text.len().min(start + within);
        let mut i = start + 1;
        for c in &word[1..] {
            match text[i.min(end)..end].iter().position(|t| t == c) {
                Some(p) => {
                    at.push(i + p);
                    i += p + 1;
                }
                None => break,
            }
        }
        if at.len() < word.len() {
            continue;
        }
        let score = score(text, &at);
        if best.as_ref().is_none_or(|b| score > b.0) {
            best = Some((score, at));
        }
    }
    best
}

fn score(text: &[char], at: &[usize]) -> i32 {
    let mut score = 0;
    for (k, &i) in at.iter().enumerate() {
        score += LETTER;
        if i == 0 || !text[i - 1].is_alphanumeric() {
            // less inside: letters each at a start are an acronym, or chance
            score += if k == 0 { START } else { START / 3 };
        }
        if k > 0 {
            match i - at[k - 1] - 1 {
                0 => score += NEXT,
                gap => score -= GAP * gap as i32,
            }
        }
    }
    score
}

#[cfg(test)]
mod tests {
    use super::*;

    fn score_of(q: &str, text: &str) -> Option<i32> {
        Some(Query::new(q).find(text, &mut Vec::new())?.score)
    }

    #[test]
    fn letters_in_order_near_each_other_every_word_somewhere() {
        for (q, text) in [
            ("tmout", "connection timeout"),
            ("ordsvc", "order-service"),
            ("boom ERR", "error: Boom"),
            ("été", "un ÉTÉ"),
        ] {
            assert!(score_of(q, text).is_some(), "{q} in {text}");
        }
        for (q, text) in [
            ("toumet", "timeout"),
            ("tmout", "the machine of our unit"),
            ("boom nope", "boom"),
            ("", "x"),
            ("abc", ""),
        ] {
            assert!(score_of(q, text).is_none(), "{q} in {text}");
        }
    }

    #[test]
    fn the_closest_comes_first_and_its_letters_are_known() {
        let s = |t| score_of("conn", t).unwrap();
        assert!(s("conn refused") > s("reconn"), "at a word's start");
        assert!(s("reconn") > s("c-o-n-n"), "in one piece");
        // the best place, not the first
        let f = Query::new("err").find("he read rows, err=1", &mut Vec::new());
        assert_eq!(f.unwrap().at, [14, 15, 16]);
        let f = Query::new("b a").find("🙂 a b", &mut Vec::new()).unwrap();
        assert_eq!(f.at, [2, 4]);
    }
}
