//! Which functions keep the evidence of a write, read from the sources of the exports, and
//! the reading itself.

#[cfg(feature = "shielded")]
use std::collections::BTreeSet;
#[cfg(feature = "shielded")]
use std::fs;
#[cfg(feature = "shielded")]
use std::path::Path;

/// How a function keeps the evidence of a write.
const KEEP: &str = "keep(evidence";

/// What stands before every exported function.
const EXPORT: &str = "#[no_mangle]";

/// The functions that keep the evidence of a write in `files`, source files of this crate's
/// exports, by name: every `keep(evidence` in them, outside what is compiled for tests only,
/// must stand in a function named `kept_...`, a success exit that both forms of an export
/// share and that a test runs with a scripted success. So no export has a success tail of its
/// own. The shielded exports and the DashPay ones paid from the shielded pool are each held
/// to this, over their own files.
#[cfg(feature = "shielded")]
pub(super) fn shared_success_exits(files: &[&str]) -> Vec<String> {
    let mut exits = BTreeSet::new();
    for file in files {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join(file);
        let source = fs::read_to_string(&path)
            .expect("a source file is readable")
            .replace("\r\n", "\n");
        match held_to_shared_exits(&source) {
            Ok(found) => exits.extend(found),
            Err(broken) => panic!("{file}: {broken}"),
        }
    }
    exits.into_iter().collect()
}

/// The shared success exits of one source file, or why the file is not held to them: a
/// function that is no `kept_...` exit keeps evidence, or the read did not see every export
/// of the file, so it cannot say what the ones it missed do.
fn held_to_shared_exits(source: &str) -> Result<Vec<String>, String> {
    let code = production_code(source);
    let (seen, exported) = (code.matches(EXPORT).count(), source.matches(EXPORT).count());
    if exported == 0 {
        return Err("the file exports nothing, so it is not a file of exports".into());
    }
    if seen != exported {
        return Err(format!(
            "the read saw {seen} of the file's {exported} exports: an item compiled for tests \
             only hid production code from it"
        ));
    }
    let keeping = functions_keeping_evidence(&code);
    match keeping.iter().find(|name| !name.starts_with("kept_")) {
        Some(name) => Err(format!(
            "{name} keeps the evidence of a write outside a shared success exit"
        )),
        None => Ok(keeping),
    }
}

/// The function each `keep(evidence` in `code` stands in, by name, in the order of the calls.
fn functions_keeping_evidence(code: &str) -> Vec<String> {
    let mut keeping = Vec::new();
    let mut searched = 0;
    while let Some(at) = code[searched..].find(KEEP) {
        let at = searched + at;
        searched = at + KEEP.len();
        let function = code[..at]
            .rmatch_indices("fn ")
            .map(|(start, _)| &code[start + 3..])
            .find_map(|rest| {
                let name = rest.split(['(', '<']).next()?;
                name.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_')
                    .then_some(name)
            })
            .expect("a function holds the call");
        keeping.push(function.to_string());
    }
    keeping
}

/// `source` without the items compiled for tests only. Each such item is left out whole, from
/// its attribute to the end of its body, and what follows it stays: a test-only helper
/// between two exports hides neither.
fn production_code(source: &str) -> String {
    let mut code = String::new();
    let (mut at, mut kept_to) = (0, 0);
    while let Some(next) = source[at..].chars().next() {
        if let Some(end) = literal_or_comment_end(source, at) {
            at = end;
        } else if let Some(attribute_end) = test_only_attribute_end(source, at) {
            code.push_str(&source[kept_to..at]);
            at = item_end(source, attribute_end);
            kept_to = at;
        } else {
            at += next.len_utf8();
        }
    }
    code.push_str(&source[kept_to..]);
    code
}

/// Where the attribute that starts at `at` ends, when it compiles its item for tests only:
/// `#[cfg(test)]`, or a `#[cfg(all(...))]` that names `test`.
fn test_only_attribute_end(source: &str, at: usize) -> Option<usize> {
    const OPENING: &str = "#[cfg(";
    const CLOSING: &str = ")]";
    let (condition, _) = source[at..].strip_prefix(OPENING)?.split_once(CLOSING)?;
    let words: Vec<&str> = condition
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .collect();
    let test_only = words.contains(&"test") && !words.contains(&"not") && !words.contains(&"any");
    test_only.then_some(at + OPENING.len() + condition.len() + CLOSING.len())
}

/// Where the item that starts at `from` ends: after the brace that closes its body, or after
/// its semicolon when it has no body. Further attributes and doc comments before the item are
/// read as part of it. A brace or a semicolon in a comment, a string or a character is not
/// counted, and neither is the semicolon of an array type in a signature.
fn item_end(source: &str, from: usize) -> usize {
    let (mut at, mut braces, mut brackets) = (from, 0usize, 0usize);
    while let Some(next) = source[at..].chars().next() {
        if let Some(end) = literal_or_comment_end(source, at) {
            at = end;
            continue;
        }
        at += next.len_utf8();
        match next {
            '(' | '[' => brackets += 1,
            ')' | ']' => brackets = brackets.saturating_sub(1),
            '{' => braces += 1,
            '}' => {
                braces = braces.saturating_sub(1);
                if braces == 0 {
                    return at;
                }
            }
            ';' if braces == 0 && brackets == 0 => return at,
            _ => {}
        }
    }
    source.len()
}

/// Where the comment, string or character literal that starts at `at` ends, when one starts
/// there. A lifetime is none of them.
fn literal_or_comment_end(source: &str, at: usize) -> Option<usize> {
    let rest = &source[at..];
    if rest.starts_with("//") {
        return Some(at + rest.find('\n').unwrap_or(rest.len()));
    }
    if rest.starts_with("/*") {
        return Some(at + block_comment_len(rest));
    }
    if let Some(hashes) = raw_string_hashes(source, at) {
        let closing = format!("\"{}", "#".repeat(hashes));
        let opened = at + "r".len() + hashes + "\"".len();
        return Some(
            source[opened..]
                .find(&closing)
                .map_or(source.len(), |end| opened + end + closing.len()),
        );
    }
    if rest.starts_with('"') {
        let mut escaped = false;
        for (offset, c) in rest.char_indices().skip(1) {
            match c {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => return Some(at + offset + 1),
                _ => {}
            }
        }
        return Some(source.len());
    }
    let mut after_quote = rest.strip_prefix('\'')?.chars();
    let first = after_quote.next()?;
    if first == '\\' {
        let escape = 2 + after_quote.next()?.len_utf8();
        return rest[escape..].find('\'').map(|end| at + escape + end + 1);
    }
    let closing = 1 + first.len_utf8();
    rest[closing..]
        .starts_with('\'')
        .then_some(at + closing + 1)
}

/// The length of the block comment `rest` starts with; block comments nest.
fn block_comment_len(rest: &str) -> usize {
    let (mut at, mut depth) = (0, 0usize);
    while at < rest.len() {
        if rest[at..].starts_with("/*") {
            depth += 1;
            at += 2;
        } else if rest[at..].starts_with("*/") {
            depth -= 1;
            at += 2;
            if depth == 0 {
                return at;
            }
        } else {
            at += rest[at..].chars().next().map_or(1, char::len_utf8);
        }
    }
    rest.len()
}

/// The number of `#` a raw string that starts at `at` is fenced with, when one starts there.
fn raw_string_hashes(source: &str, at: usize) -> Option<usize> {
    let rest = source[at..].strip_prefix('r')?;
    let inside_a_name = source[..at]
        .chars()
        .next_back()
        .is_some_and(|c| (c.is_alphanumeric() || c == '_') && c != 'b');
    if inside_a_name {
        return None;
    }
    let hashes = rest.len() - rest.trim_start_matches('#').len();
    rest[hashes..].starts_with('"').then_some(hashes)
}

/// Two exports with a helper compiled for tests only between them, as `shielded_send.rs` has
/// one, and test modules after them. The helper holds what could end an item early or late if
/// it were counted: a brace in a string, in a raw string, in a character and in a comment, and
/// the semicolon of an array type.
const EXPORTS_AROUND_A_TEST_ONLY_ITEM: &str = r##"
#[no_mangle]
pub unsafe extern "C" fn first(evidence: &mut Evidence) {
    kept_first(evidence)
}

fn kept_first(evidence: &mut Evidence) {
    keep(evidence, 1);
}

/// A doc that names `#[cfg(test)]` is no attribute.
#[cfg(test)]
pub(crate) fn only_for_tests<'a>(evidence: &'a mut Evidence, _size: [u8; 2]) -> char {
    let _closing = "}";
    let _raw = r#"{ " }"#; // }
    /* { */
    keep(evidence, 0);
    '}'
}

#[no_mangle]
pub unsafe extern "C" fn second(evidence: &mut Evidence) {
    keep(evidence, 2);
}

#[cfg(all(test, feature = "shielded"))]
#[path = "elsewhere/tests.rs"]
mod tests_elsewhere;

#[cfg(test)]
mod tests {
    fn a_test(evidence: &mut Evidence) {
        keep(evidence, 3);
    }
}
"##;

/// A `keep(evidence` after an item compiled for tests only is found, and the one inside that
/// item is not: the read leaves out the item and no more. Reading only up to the first
/// `#[cfg(test)]` found `kept_first` alone here, and so passed `second`.
#[test]
fn should_read_the_exports_that_follow_a_test_only_item() {
    assert_eq!(
        functions_keeping_evidence(&production_code(EXPORTS_AROUND_A_TEST_ONLY_ITEM)),
        ["kept_first", "second"]
    );
    assert_eq!(
        held_to_shared_exits(EXPORTS_AROUND_A_TEST_ONLY_ITEM),
        Err("second keeps the evidence of a write outside a shared success exit".to_string())
    );
}

/// With the stray `keep` moved into a shared exit, the same file is held to its exits.
#[test]
fn should_name_the_shared_exits_of_a_file_that_keeps_evidence_nowhere_else() {
    let source = EXPORTS_AROUND_A_TEST_ONLY_ITEM.replace(
        "    keep(evidence, 2);\n}",
        "    kept_second(evidence)\n}\n\nfn kept_second(evidence: &mut Evidence) {\n    \
         keep(evidence, 2);\n}",
    );
    assert_eq!(
        held_to_shared_exits(&source),
        Ok(vec!["kept_first".to_string(), "kept_second".to_string()])
    );
}

/// A read that did not see every export of a file says so, and does not pass the file: here
/// a test-only item is never closed, so everything after it is read as part of it.
#[test]
fn should_refuse_a_file_whose_exports_the_read_did_not_all_see() {
    let source = EXPORTS_AROUND_A_TEST_ONLY_ITEM.replace("    '}'\n}\n", "    '}'\n");
    assert_eq!(
        held_to_shared_exits(&source),
        Err(
            "the read saw 1 of the file's 2 exports: an item compiled for tests only hid \
             production code from it"
                .to_string()
        )
    );
    assert_eq!(
        held_to_shared_exits("fn kept_nothing() {}"),
        Err("the file exports nothing, so it is not a file of exports".to_string())
    );
}

/// What decides whether an attribute compiles its item for tests only.
#[test]
fn should_take_for_test_only_an_attribute_that_requires_test() {
    for (attribute, test_only) in [
        ("#[cfg(test)]", true),
        ("#[cfg(all(test, feature = \"shielded\"))]", true),
        ("#[cfg(all(feature = \"shielded\", test))]", true),
        ("#[cfg(feature = \"shielded\")]", false),
        ("#[cfg(not(test))]", false),
        ("#[cfg(any(test, feature = \"shielded\"))]", false),
        ("#[cfg_attr(test, allow(dead_code))]", false),
    ] {
        assert_eq!(
            test_only_attribute_end(attribute, 0),
            test_only.then_some(attribute.len()),
            "{attribute}"
        );
    }
}
