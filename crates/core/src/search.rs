//! Filter box syntax and matching.
//!
//! Terms are separated by spaces and must all match; `"quoted text"` keeps spaces.
//! * `report` - name contains the text, ignoring case
//! * `*.iso`, `img_????.jpg` - whole-name wildcard when the term has `*` or `?`
//! * `ext:mp4` or `ext:mp4,mkv` - extension; `ext:""` finds files without one
//! * `>100mb`, `<4kb`, `>=1.5gb`, `<=10`, also `size:>100mb` - size (binary units; b/k/kb/m/mb/g/gb/t/tb)
//! * `type:video` - category, matched against the label or its singular
//! * `older:1y`, `newer:30d` - last write age (d, w, m = 30 days, y = 365 days); unknown dates never match
//! * `-term` - excludes

use crate::category::Category;
use crate::stats::Largest;
use crate::tree::{NodeId, SizeMetric, Tree};
use std::ops::RangeInclusive;

/// Terms grouped by what they inspect, cheapest to test first.
#[derive(Clone, Debug, PartialEq)]
pub struct Query {
    kinds: Vec<Term<Kind>>,
    attributes: Vec<Term<Attribute>>,
    names: Vec<Term<Name>>,
}

#[derive(Clone, Debug, PartialEq)]
struct Term<T> {
    exclude: bool,
    test: T,
}

/// Depends on nothing but the extension.
#[derive(Clone, Debug, PartialEq)]
enum Kind {
    Extensions(Vec<String>),
    Categories(Vec<Category>),
}

#[derive(Clone, Debug, PartialEq)]
enum Attribute {
    Size(RangeInclusive<u64>),
    /// Seconds since the last write.
    Age(RangeInclusive<i64>),
}

/// Text is stored case-folded.
#[derive(Clone, Debug, PartialEq)]
enum Name {
    ContainsAscii(Vec<u8>),
    Contains(Vec<char>),
    Wildcard(Vec<char>),
}

impl Query {
    /// `None` when the text has no terms. Malformed operators are treated as plain name text.
    pub fn parse(text: &str) -> Option<Self> {
        let mut query = Self {
            kinds: Vec::new(),
            attributes: Vec::new(),
            names: Vec::new(),
        };
        let mut rest = text;
        while let Some(word) = Word::next(&mut rest) {
            query.add(&word);
        }
        let empty = query.kinds.is_empty() && query.attributes.is_empty() && query.names.is_empty();
        (!empty).then_some(query)
    }

    fn add(&mut self, word: &Word) {
        let (exclude, bare, text) = match word.text.strip_prefix('-') {
            Some(rest) if word.bare > 0 && (word.quoted || !rest.is_empty()) => {
                (true, word.bare - 1, rest)
            }
            _ => (false, word.bare, word.text.as_str()),
        };
        if text.is_empty() {
            return;
        }
        if let Some(test) = parse_kind(text, bare, word.quoted) {
            self.kinds.push(Term { exclude, test });
        } else if let Some(test) = parse_attribute(text, bare) {
            self.attributes.push(Term { exclude, test });
        } else {
            let test = Name::new(text);
            self.names.push(Term { exclude, test });
        }
    }

    /// Whether a single *file* matches. Folders match on name terms only when every term is a
    /// name or wildcard term.
    ///
    /// A query made only of exclusions never matches a folder: a match covers the folder's whole
    /// contents, which would bring the excluded files back.
    pub fn matches(&self, tree: &Tree, id: NodeId, metric: SizeMetric, now: i64) -> bool {
        if tree.is_dir(id) {
            self.can_match_folders() && self.matches_name(tree.name(id))
        } else {
            self.matches_extension(tree.extension(id))
                && self.matches_attributes(tree, id, metric, now)
                && self.matches_name(tree.name(id))
        }
    }

    fn can_match_folders(&self) -> bool {
        self.kinds.is_empty()
            && self.attributes.is_empty()
            && self.names.iter().any(|term| !term.exclude)
    }

    fn matches_extension(&self, extension: &str) -> bool {
        Term::all(&self.kinds, |kind| match kind {
            Kind::Extensions(list) => list.iter().any(|item| item == extension),
            Kind::Categories(list) => list.contains(&Category::of_extension(extension)),
        })
    }

    fn matches_attributes(&self, tree: &Tree, id: NodeId, metric: SizeMetric, now: i64) -> bool {
        Term::all(&self.attributes, |attribute| match attribute {
            Attribute::Size(range) => range.contains(&tree.size(id, metric)),
            Attribute::Age(range) => tree
                .modified(id)
                .is_some_and(|modified| range.contains(&now.saturating_sub(modified.into()))),
        })
    }

    fn matches_name(&self, name: &str) -> bool {
        Term::all(&self.names, |test| test.matches(name))
    }
}

impl<T> Term<T> {
    fn all(terms: &[Self], test: impl Fn(&T) -> bool) -> bool {
        terms.iter().all(|term| test(&term.test) != term.exclude)
    }
}

/// One space-separated piece of the filter text with its quotes removed.
struct Word {
    text: String,
    /// Bytes of `text` before the first quote. Operators must lie within them.
    bare: usize,
    quoted: bool,
}

impl Word {
    fn next(rest: &mut &str) -> Option<Self> {
        let source = rest.trim_start();
        if source.is_empty() {
            return None;
        }
        let mut in_quotes = false;
        let end = source
            .find(|c: char| {
                in_quotes ^= c == '"';
                !in_quotes && c.is_whitespace()
            })
            .unwrap_or(source.len());
        let (word, tail) = source.split_at(end);
        *rest = tail;
        Some(Self {
            text: word.replace('"', ""),
            bare: word.find('"').unwrap_or(word.len()),
            quoted: word.contains('"'),
        })
    }
}

/// Removes an operator such as `ext:` that was typed without quotes.
fn operand<'a>(text: &'a str, bare: usize, operator: &str) -> Option<&'a str> {
    let (head, tail) = text.split_at_checked(operator.len())?;
    (bare >= operator.len() && head.eq_ignore_ascii_case(operator)).then_some(tail)
}

fn parse_kind(text: &str, bare: usize, quoted: bool) -> Option<Kind> {
    if quoted && bare == text.len() && text == "ext:" {
        return Some(Kind::Extensions(vec![String::new()]));
    }
    let items = |list: &'static str| {
        operand(text, bare, list).map(|tail| {
            tail.split(',')
                .map(|item| item.trim().trim_start_matches('.'))
                .filter(|item| !item.is_empty())
        })
    };
    if let Some(items) = items("ext:") {
        let list: Vec<_> = items.map(str::to_lowercase).collect();
        (!list.is_empty()).then_some(Kind::Extensions(list))
    } else {
        let list = items("type:")?.map(parse_category);
        let list: Vec<_> = list.collect::<Option<_>>()?;
        (!list.is_empty()).then_some(Kind::Categories(list))
    }
}

fn parse_category(text: &str) -> Option<Category> {
    fn key(text: &str) -> String {
        let mut key: String = text.chars().filter(|c| c.is_alphanumeric()).collect();
        key.make_ascii_lowercase();
        key.truncate(key.trim_end_matches('s').len());
        key
    }
    let wanted = key(text);
    Category::ALL
        .into_iter()
        .find(|category| key(category.label()) == wanted)
}

fn parse_attribute(text: &str, bare: usize) -> Option<Attribute> {
    if let Some(tail) = operand(text, bare, "older:") {
        // One second past the limit, so `older:` and `newer:` never overlap.
        return Some(Attribute::Age(
            parse_age(tail)?.saturating_add(1)..=i64::MAX,
        ));
    }
    if let Some(tail) = operand(text, bare, "newer:") {
        return Some(Attribute::Age(i64::MIN..=parse_age(tail)?));
    }
    let comparison = match operand(text, bare, "size:") {
        Some(tail) => tail.trim_start(),
        None if bare > 0 => text,
        None => return None,
    };
    parse_size_range(comparison).map(Attribute::Size)
}

fn parse_age(text: &str) -> Option<i64> {
    let (number, unit) = parse_number(text)?;
    let days = match unit.to_ascii_lowercase().as_str() {
        "d" => 1.0,
        "w" => 7.0,
        "m" => 30.0,
        "y" => 365.0,
        _ => return None,
    };
    // Float casts saturate, so absurd ages are merely never reached.
    Some((number * days * 86_400.0) as i64)
}

/// Turns `>1.5kb` and friends into the whole byte counts that satisfy them.
fn parse_size_range(text: &str) -> Option<RangeInclusive<u64>> {
    #[expect(
        clippy::reversed_empty_ranges,
        reason = "no size satisfies the comparison"
    )]
    const NOTHING: RangeInclusive<u64> = 1..=0;
    let (above, tail) = match text.strip_prefix('>') {
        Some(tail) => (true, tail),
        None => (false, text.strip_prefix('<')?),
    };
    let (inclusive, tail) = match tail.strip_prefix('=') {
        Some(tail) => (true, tail),
        None => (false, tail),
    };
    let (number, unit) = parse_number(tail)?;
    let shift = match unit.to_ascii_lowercase().as_str() {
        "" | "b" => 0,
        "k" | "kb" => 10,
        "m" | "mb" => 20,
        "g" | "gb" => 30,
        "t" | "tb" => 40,
        _ => return None,
    };
    let bytes = number * (1u64 << shift) as f64;
    Some(match (above, inclusive) {
        (true, true) => bytes.ceil() as u64..=u64::MAX,
        (true, false) => (bytes.floor() as u64)
            .checked_add(1)
            .map_or(NOTHING, |min| min..=u64::MAX),
        (false, true) => 0..=bytes.floor() as u64,
        (false, false) => (bytes.ceil() as u64)
            .checked_sub(1)
            .map_or(NOTHING, |max| 0..=max),
    })
}

/// Splits `1.5gb` into its non-negative value and its unit.
fn parse_number(text: &str) -> Option<(f64, &str)> {
    let text = text.trim();
    let end = text
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(end);
    Some((number.parse().ok()?, unit.trim_start()))
}

impl Name {
    fn new(text: &str) -> Self {
        let folded: Vec<char> = text.chars().map(fold).collect();
        if folded.contains(&'*') || folded.contains(&'?') {
            let mut pattern = folded;
            pattern.dedup_by(|a, b| *a == '*' && *b == '*');
            Self::Wildcard(pattern)
        } else if folded.iter().all(char::is_ascii) {
            Self::ContainsAscii(folded.into_iter().map(|c| c as u8).collect())
        } else {
            Self::Contains(folded)
        }
    }

    fn matches(&self, name: &str) -> bool {
        let ascii = name.is_ascii();
        match self {
            Self::ContainsAscii(needle) if ascii => contains_ascii(name.as_bytes(), needle),
            // Folding can yield ASCII, e.g. from the Kelvin sign, so there is no shortcut here.
            Self::ContainsAscii(needle) => {
                contains(name, needle.iter().map(|&byte| char::from(byte)))
            }
            Self::Contains(_) if ascii => false,
            Self::Contains(needle) => contains(name, needle.iter().copied()),
            Self::Wildcard(pattern) if ascii => wildcard(
                pattern,
                name.bytes().map(|byte| byte.to_ascii_lowercase().into()),
            ),
            Self::Wildcard(pattern) => wildcard(pattern, name.chars().map(fold)),
        }
    }
}

/// Case folding that maps every character to exactly one, as file systems do.
fn fold(c: char) -> char {
    match c {
        _ if c.is_ascii() => c.to_ascii_lowercase(),
        'ς' => 'σ',
        _ => c.to_lowercase().next().unwrap_or(c),
    }
}

/// `needle` must be lowercase and not empty.
fn contains_ascii(name: &[u8], needle: &[u8]) -> bool {
    let Some((&first, rest)) = needle.split_first() else {
        return true;
    };
    name.windows(needle.len()).any(|window| {
        window[0].to_ascii_lowercase() == first && window[1..].eq_ignore_ascii_case(rest)
    })
}

/// `needle` must be folded.
fn contains(name: &str, mut needle: impl Iterator<Item = char> + Clone) -> bool {
    let Some(first) = needle.next() else {
        return true;
    };
    let mut name = name.chars().map(fold);
    while let Some(c) = name.next() {
        if c == first {
            let mut candidate = name.clone();
            if needle
                .clone()
                .all(|wanted| candidate.next() == Some(wanted))
            {
                return true;
            }
        }
    }
    false
}

/// Matches the whole name, returning to at most the latest `*` on a mismatch, which bounds the
/// work by the product of both lengths.
fn wildcard(pattern: &[char], name: impl DoubleEndedIterator<Item = char> + Clone) -> bool {
    let fits = |wanted: char, c: char| wanted == '?' || wanted == c;

    // Most patterns look like `*.iso`, and most names fail on their last characters.
    if let Some(star) = pattern.iter().rposition(|&c| c == '*') {
        let mut end = name.clone().rev();
        let mut tail = pattern[star + 1..].iter().rev();
        if !tail.all(|&wanted| end.next().is_some_and(|c| fits(wanted, c))) {
            return false;
        }
    }

    let mut name = name;
    let mut position = 0;
    let mut retry = None;
    loop {
        let wanted = pattern.get(position).copied();
        if wanted == Some('*') {
            position += 1;
            if position == pattern.len() {
                return true;
            }
            retry = Some((position, name.clone()));
            continue;
        }
        match (name.next(), wanted) {
            (None, wanted) => return wanted.is_none(),
            (Some(c), Some(wanted)) if fits(wanted, c) => position += 1,
            _ => {
                let Some((after_star, start)) = &mut retry else {
                    return false;
                };
                start.next();
                position = *after_star;
                name = start.clone();
            }
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Matches {
    /// One bit per tree slot: the node matches, lies in a matching folder, or contains a match.
    lit: Vec<u64>,
    /// Matching files, and matching folders' files, counted once.
    pub files: u32,
    pub bytes: u64,
    /// Directly matching nodes (files or folders), largest first, at most `limit`.
    pub top: Vec<NodeId>,
}

impl Matches {
    /// Evaluates `query` over the live nodes beneath `root`.
    ///
    /// `root` itself is never tested, but is lit when it contains a match.
    pub fn compute(
        tree: &Tree,
        root: NodeId,
        query: &Query,
        metric: SizeMetric,
        now: i64,
        limit: usize,
    ) -> Self {
        let extensions: Vec<bool> = (0..tree.extension_count())
            .map(|id| query.matches_extension(tree.extension_name(id as u16)))
            .collect();
        let folders = query.can_match_folders();
        let mut top = Largest::new(limit);
        let (mut files, mut bytes) = (0, 0u64);
        // Directly matching nodes and everything inside them.
        let mut covered = BitSet::new(tree.len());
        // Folders that contain a match without being covered.
        let mut containing = BitSet::new(tree.len());
        let mut inside = (root != NodeId::ROOT).then(|| {
            let mut inside = BitSet::new(tree.len());
            inside.insert(root);
            inside
        });

        // Parents precede their children, so each node finds its parent already decided.
        for id in (root.0 + 1..tree.len() as u32).map(NodeId) {
            if tree.is_removed(id) {
                continue;
            }
            let Some(parent) = tree.parent(id) else {
                continue;
            };
            if let Some(inside) = &mut inside {
                if !inside.contains(parent) {
                    continue;
                }
                inside.insert(id);
            }
            if covered.contains(parent) {
                covered.insert(id);
                continue;
            }
            let is_dir = tree.is_dir(id);
            let matches = if is_dir {
                folders
            } else {
                extensions[usize::from(tree.extension_id(id))]
                    && query.matches_attributes(tree, id, metric, now)
            } && query.matches_name(tree.name(id));
            if !matches {
                continue;
            }
            covered.insert(id);
            files += if is_dir { tree.file_count(id) } else { 1 };
            bytes = bytes.saturating_add(tree.size(id, metric));
            top.push(tree.size(id, metric), id);
            let mut ancestor = Some(parent);
            while let Some(folder) = ancestor
                && containing.insert(folder)
                && folder != root
            {
                ancestor = tree.parent(folder);
            }
        }

        let mut lit = covered.0;
        for (word, more) in lit.iter_mut().zip(containing.0) {
            *word |= more;
        }
        Self {
            lit,
            files,
            bytes,
            top: top.into_vec(),
        }
    }

    /// Whether the node should be drawn at full strength.
    pub fn is_lit(&self, id: NodeId) -> bool {
        self.lit
            .get(id.index() / 64)
            .is_some_and(|word| word >> (id.index() % 64) & 1 != 0)
    }
}

struct BitSet(Vec<u64>);

impl BitSet {
    fn new(len: usize) -> Self {
        Self(vec![0; len.div_ceil(64)])
    }

    fn contains(&self, id: NodeId) -> bool {
        self.0[id.index() / 64] >> (id.index() % 64) & 1 != 0
    }

    /// Returns whether the bit was clear.
    fn insert(&mut self, id: NodeId) -> bool {
        let word = &mut self.0[id.index() / 64];
        let bit = 1 << (id.index() % 64);
        let clear = *word & bit == 0;
        *word |= bit;
        clear
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::testing::{Dir, File, tree};
    use crate::tree::{Batch, flags};

    const METRIC: SizeMetric = SizeMetric::Allocated;
    const DAY: i64 = 86_400;
    const NOW: i64 = 20_000 * DAY;

    fn query(text: &str) -> Query {
        Query::parse(text).unwrap_or_else(|| panic!("{text:?} should have terms"))
    }

    /// Tests a lone file.
    fn hit(text: &str, name: &str, size: u64) -> bool {
        let tree = tree("C:\\", vec![File(name, size)]);
        query(text).matches(&tree, NodeId(1), METRIC, NOW)
    }

    fn compute(tree: &Tree, root: NodeId, text: &str) -> Matches {
        Matches::compute(tree, root, &query(text), METRIC, NOW, 10)
    }

    fn names(tree: &Tree, ids: &[NodeId]) -> Vec<String> {
        ids.iter().map(|&id| tree.name(id).to_owned()).collect()
    }

    #[test]
    fn blank_text_has_no_terms() {
        for text in ["", "   \t", "\"\"", "\"", "-\"\"", "-\"", " \"\" -\"\" "] {
            assert_eq!(Query::parse(text), None, "{text:?}");
        }
    }

    #[test]
    fn plain_text_ignores_case_and_all_terms_must_match() {
        assert!(hit("REPORT", "Annual report.docx", 1));
        assert!(hit("report annual", "Annual report.docx", 1));
        assert!(!hit("report weekly", "Annual report.docx", 1));
        assert!(hit(".docx", "Annual report.docx", 1));
        assert!(!hit("reports", "report", 1));
        assert!(hit("aab", "aaab", 1));
        assert!(hit("report", "report", 1));
    }

    #[test]
    fn case_folding_covers_unicode() {
        assert!(hit("ÜBER", "über.txt", 1));
        assert!(hit("über", "X ÜBER.TXT", 1));
        assert!(hit("отчёт", "Годовой ОТЧЁТ.docx", 1));
        assert!(hit("ΟΔΟΣ", "οδος", 1));
        assert!(hit("k", "\u{212a}elvin", 1));
        assert!(hit("istanbul", "İstanbul", 1));
        assert!(hit("report", "é report", 1));
        assert!(hit("写真", "旅行写真.jpg", 1));
        assert!(!hit("über", "uber", 1));
        assert!(!hit("report", "é repor", 1));
        assert!(hit("ü*.TXT", "ÜBER.txt", 1));
    }

    #[test]
    fn quotes_keep_spaces_and_disable_operators() {
        assert!(hit("\"annual report\"", "My Annual Report", 1));
        assert!(!hit("\"annual report\"", "report annual", 1));
        assert!(hit("\"annual rep", "annual report", 1));
        assert!(hit("\"-draft\"", "x-draft", 1));
        assert!(!hit("-\"my draft\"", "my draft", 1));
        assert!(hit("-\"my draft\"", "draft my", 1));
        assert!(!hit("\"ext:mp4\"", "a.mp4", 1));
        assert!(hit("ext:\"mp4\"", "a.mp4", 1));
        assert!(hit("ext:\"\"", "README", 1) && hit("ext:\"\"", ".gitignore", 1));
        assert!(!hit("ext:\"\"", "a.mp4", 1));
        assert!(!hit("\">1\"", "a", 5));
        assert!(hit("\"my *.txt\"", "My file.txt", 1));
    }

    #[test]
    fn wildcards_match_whole_names() {
        for (pattern, name, expected) in [
            ("*.iso", "Win.ISO", true),
            ("*.iso", "win.iso.bak", false),
            ("*.iso", ".iso", true),
            ("img_????.jpg", "IMG_1234.JPG", true),
            ("img_????.jpg", "img_123.jpg", false),
            ("img_????.jpg", "img_12é4.jpg", true),
            ("a*b*c", "aXbXbc", true),
            ("a*b*c", "aXcXb", false),
            ("ab*ba", "aba", false),
            ("ab*ba", "abba", true),
            ("*", "anything", true),
            ("**", "é", true),
            ("?", "é", true),
            ("?", "ab", false),
            ("?*", "a", true),
            ("*a", "ba", true),
            ("a*", "ba", false),
            ("*ab?d*", "xxabababcdxx", true),
        ] {
            assert_eq!(hit(pattern, name, 1), expected, "{pattern} on {name}");
        }
    }

    #[test]
    fn hostile_wildcards_finish_quickly() {
        let name = "a".repeat(5_000);
        let pattern = "*a".repeat(60) + "*b*";
        assert!(!hit(&pattern, &name, 1));
    }

    #[test]
    fn extensions() {
        assert!(hit("ext:mp4", "a.MP4", 1));
        assert!(hit("EXT:.MKV,mp4,", "a.mkv", 1));
        assert!(!hit("ext:mp4,mkv", "mp4.zip", 1));
        assert!(!hit("-ext:mp4", "a.mp4", 1));
        assert!(hit("-ext:mp4", "a", 1));
    }

    #[test]
    fn sizes() {
        const MB: u64 = 1 << 20;
        for (text, size, expected) in [
            (">100mb", 100 * MB, false),
            (">100mb", 100 * MB + 1, true),
            (">=100MB", 100 * MB, true),
            ("<4kb", 4095, true),
            ("<4k", 4096, false),
            ("<=10", 10, true),
            ("<=10b", 11, false),
            (">=1.5gb", 1536 * MB, true),
            (">=1.5g", 1536 * MB - 1, false),
            ("<1.5", 1, true),
            ("<1.5", 2, false),
            (">1.5", 2, true),
            (">1.5", 1, false),
            ("<0", 0, false),
            (">=0", 0, true),
            (">1t", (1 << 40) + 1, true),
            ("<1tb", 1 << 40, false),
            ("size:>1kb", 1025, true),
            ("SIZE:<1kb", 1025, false),
            ("size:\"> 1 kb\"", 1025, true),
            ("-size:>1kb", 1025, false),
            (">1kb <2kb", 1500, true),
            (">1kb <2kb", 2500, false),
            (">99999999999999999999999tb", u64::MAX, false),
        ] {
            assert_eq!(hit(text, "x", size), expected, "{text} on {size}");
        }
    }

    #[test]
    fn categories_match_by_label_or_singular() {
        assert!(hit(r#"type:"disk images""#, "a.iso", 1));
        assert!(!hit(r#"type:"disk images""#, "a.mp4", 1));
        for text in [
            "type:video",
            "type:VIDEOS",
            "-type:image",
            "type:image,video",
        ] {
            assert!(hit(text, "a.mp4", 1), "{text}");
            assert!(!hit(text, "a.jpg", 1) || text.contains(','), "{text}");
        }
        for category in Category::ALL {
            let expected = [Term {
                exclude: false,
                test: Kind::Categories(vec![category]),
            }];
            let label = category.label();
            for text in [
                format!("type:\"{label}\""),
                format!("type:\"{}\"", label.trim_end_matches('s')),
                format!("type:{}", label.replace(' ', "")),
            ] {
                assert_eq!(query(&text).kinds, expected, "{text}");
            }
        }
    }

    #[test]
    fn ages_need_a_known_date() {
        let aged = |days: i64| {
            let mut batch = Batch::new(0);
            batch.first_id = 1;
            batch.push("x", 0, 1, 1, (NOW - days * DAY) as u32);
            Tree::from_batches("C:\\", flags::DIR, vec![batch])
        };
        for (text, days, expected) in [
            ("older:1y", 366, true),
            ("older:1y", 365, false),
            ("newer:1y", 365, true),
            ("newer:30d", 31, false),
            ("newer:1M", 30, true),
            ("older:2w", 15, true),
            ("newer:2w", 15, false),
            ("newer:1d", -5, true),
            ("-newer:1d", 5, true),
            ("older:99999999999999999999y", 5, false),
        ] {
            let matched = query(text).matches(&aged(days), NodeId(1), METRIC, NOW);
            assert_eq!(matched, expected, "{text} at {days} days");
        }
        assert!(!hit("older:1d", "x", 1));
        assert!(!hit("newer:1d", "x", 1));
        assert!(!query("newer:1d").matches(&aged(0), NodeId(1), METRIC, i64::MAX));
        assert!(query("newer:1d").matches(&aged(0), NodeId(1), METRIC, i64::MIN));
    }

    #[test]
    fn malformed_operators_are_plain_text() {
        for text in [
            "-",
            ">",
            "<=",
            ">mb",
            ">1xb",
            ">1.2.3",
            ">-1",
            ">.",
            ">inf",
            "ext:",
            "ext:,",
            "size:",
            "size:5",
            "type:",
            "type:nonsense",
            "older:",
            "older:5",
            "newer:d",
            "older:5q",
            "é:x",
        ] {
            let parsed = query(text);
            assert_eq!(parsed.names.len(), 1, "{text}");
            assert!(!parsed.names[0].exclude, "{text}");
            assert!(hit(text, &format!("a {text} b"), 1), "{text}");
            assert!(!hit(text, "zzz", 1), "{text}");
        }
    }

    fn sample() -> Tree {
        tree(
            "C:\\Reports",
            vec![
                Dir(
                    "Report 2024",
                    vec![
                        File("report.docx", 100),
                        File("photo.jpg", 50),
                        Dir("inner report", vec![File("x.bin", 7)]),
                    ],
                ),
                Dir(
                    "Other",
                    vec![File("old report.pdf", 30), File("song.mp3", 400)],
                ),
                Dir("Empty", vec![]),
                File("notes.txt", 1),
            ],
        )
    }

    fn lit(tree: &Tree, matches: &Matches) -> Vec<String> {
        let ids: Vec<_> = tree
            .descendants(NodeId::ROOT)
            .filter(|&id| matches.is_lit(id))
            .collect();
        names(tree, &ids)
    }

    #[test]
    fn matching_folders_cover_their_contents() {
        let tree = sample();
        let matches = compute(&tree, NodeId::ROOT, "report");
        assert_eq!((matches.files, matches.bytes), (4, 187));
        assert_eq!(
            names(&tree, &matches.top),
            ["Report 2024", "old report.pdf"]
        );
        assert_eq!(
            lit(&tree, &matches),
            [
                "C:\\Reports",
                "Other",
                "old report.pdf",
                "Report 2024",
                "report.docx",
                "photo.jpg",
                "inner report",
                "x.bin",
            ]
        );
    }

    #[test]
    fn folders_only_match_on_names() {
        let tree = sample();
        let matches = compute(&tree, NodeId::ROOT, "report <1gb");
        assert_eq!((matches.files, matches.bytes), (2, 130));
        assert_eq!(
            names(&tree, &matches.top),
            ["report.docx", "old report.pdf"]
        );
        let matches = compute(&tree, NodeId::ROOT, "-photo -song");
        assert_eq!((matches.files, matches.bytes), (4, 138));
        assert!(!lit(&tree, &matches).contains(&"photo.jpg".to_owned()));
    }

    #[test]
    fn restricted_to_the_subtree_and_live_nodes() {
        let mut tree = sample();
        let other = tree.find("C:\\Reports\\Other").unwrap();
        let matches = compute(&tree, other, "report");
        assert_eq!((matches.files, matches.bytes), (1, 30));
        assert_eq!(lit(&tree, &matches), ["Other", "old report.pdf"]);

        let folder = tree.find("C:\\Reports\\Report 2024").unwrap();
        let matches = compute(&tree, folder, "report");
        assert_eq!((matches.files, matches.bytes), (2, 107));
        assert_eq!(names(&tree, &matches.top), ["report.docx", "inner report"]);

        tree.remove(folder);
        let matches = compute(&tree, NodeId::ROOT, "report");
        assert_eq!((matches.files, matches.bytes), (1, 30));
        assert!(!matches.is_lit(folder));
        assert_eq!(compute(&tree, folder, "report").files, 0);
        assert!(!matches.is_lit(NodeId(u32::MAX)));
    }

    #[test]
    fn no_match_lights_nothing_and_limit_applies() {
        let tree = sample();
        let matches = compute(&tree, NodeId::ROOT, "zebra");
        assert_eq!((matches.files, matches.bytes), (0, 0));
        assert!(lit(&tree, &matches).is_empty() && matches.top.is_empty());
        assert!(!Matches::default().is_lit(NodeId::ROOT));
        let matches = Matches::compute(&tree, NodeId::ROOT, &query("ext:bin,mp3"), METRIC, NOW, 1);
        assert_eq!(matches.files, 2);
        assert_eq!(names(&tree, &matches.top), ["song.mp3"]);
    }

    /// Checks the linear pass against the definition of [`Matches`] on irregular trees.
    #[test]
    fn agrees_with_the_definition() {
        let mut seed = 12_345u64;
        let mut random = move |below: u64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 33) % below
        };
        for _ in 0..40 {
            let mut batches = Vec::new();
            let mut folders = std::collections::VecDeque::from([0]);
            let mut next = 1;
            while let Some(parent) = folders.pop_front() {
                let mut batch = Batch::new(parent);
                batch.first_id = next;
                for _ in 0..random(8) {
                    let name: String = (0..3).map(|_| (b'a' + random(5) as u8) as char).collect();
                    if random(3) == 0 && next < 150 {
                        batch.push(&name, flags::DIR, 0, 0, 0);
                        folders.push_back(next);
                    } else {
                        let size = random(100);
                        let extension = ["x", "y"][random(2) as usize];
                        batch.push(&format!("{name}.{extension}"), 0, size, size, 0);
                        if random(6) == 0 {
                            batch.mark_hard_link(batch.len() - 1);
                        }
                    }
                    next += 1;
                }
                batches.push(batch);
            }
            let mut tree = Tree::from_batches("C:\\", flags::DIR, batches);
            for _ in 0..3 {
                tree.remove(NodeId(random(tree.len() as u64) as u32));
            }
            let mut root = NodeId(random(tree.len() as u64) as u32);
            if random(2) == 0 || tree.is_removed(root) {
                root = NodeId::ROOT;
            }
            for text in ["a", "ab", "a*", "-c", "a -b", "ext:x", "b >20", "b"] {
                let query = query(text);
                let nodes: Vec<_> = tree.descendants(root).skip(1).collect();
                let direct: Vec<_> = nodes
                    .iter()
                    .copied()
                    .filter(|&id| query.matches(&tree, id, METRIC, NOW))
                    .collect();
                let covered = |id| direct.iter().any(|&hit| tree.is_within(id, hit));
                let matches = Matches::compute(&tree, root, &query, METRIC, NOW, usize::MAX);
                for id in (0..tree.len() as u32).map(NodeId) {
                    let within = !tree.is_removed(id) && tree.is_within(id, root);
                    let expected = within
                        && (covered(id) || direct.iter().any(|&hit| tree.is_within(hit, id)));
                    assert_eq!(matches.is_lit(id), expected, "{text}: {}", tree.path(id));
                }
                let files: Vec<_> = nodes
                    .iter()
                    .copied()
                    .filter(|&id| !tree.is_dir(id) && covered(id))
                    .collect();
                assert_eq!(matches.files as usize, files.len(), "{text}");
                let bytes: u64 = files.iter().map(|&id| tree.size(id, METRIC)).sum();
                assert_eq!(matches.bytes, bytes, "{text}");
                let mut top: Vec<_> = direct
                    .iter()
                    .copied()
                    .filter(|&id| tree.parent(id).is_none_or(|parent| !covered(parent)))
                    .collect();
                top.sort_by_key(|&id| (std::cmp::Reverse(tree.size(id, METRIC)), id));
                assert_eq!(matches.top, top, "{text}");
            }
        }
    }
}
