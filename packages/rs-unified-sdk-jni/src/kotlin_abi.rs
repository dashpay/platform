//! The Kotlin SDK's JNI entry points as released, one line each in `kotlin_abi.txt`.
//!
//! JNI looks an export up by its short name, `Java_<class>_<name>`, without the descriptor.
//! A native library built before an entry point's arguments or return changed still has a
//! function of that name, so the JVM binds it and hands it the wrong arguments, on a paid write
//! as on any other. An entry point whose descriptor changes therefore takes a new name on both
//! sides (a `V2` suffix, or the next number, as `fundFromWalletDrainV6`), and a stale library
//! fails with `UnsatisfiedLinkError` instead.
//!
//! This test holds every `external fun` of `kotlin-sdk/.../ffi/` to its line in
//! `kotlin_abi.txt`. A changed descriptor under an existing name fails, and says to rename; a new
//! name needs its line, and a removed one loses it. A line is never edited in place: the file
//! only records what a library that shipped binds. Nullability is left out (`String?` and
//! `String` have one descriptor), so it can change without a new name.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

/// The released entry points: `Class.name(Type, Type): Return`, sorted, `#` lines comments.
const RELEASED: &str = include_str!("kotlin_abi.txt");

/// The Kotlin sources that declare the entry points.
const KOTLIN_FFI_DIR: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi"
);

/// A Kotlin type as its JNI descriptor sees it: without its nullability.
fn descriptor_type(kotlin: &str) -> String {
    kotlin.trim().replace('?', "")
}

/// The name of the top-level class or object a declaration at `offset` of `source` belongs to.
fn enclosing_class(source: &str, offset: usize) -> String {
    source[..offset]
        .lines()
        .rev()
        .find_map(|line| {
            let line = ["internal ", "private ", "public "]
                .iter()
                .fold(line, |line, modifier| {
                    line.strip_prefix(modifier).unwrap_or(line)
                });
            ["object ", "class ", "abstract class ", "open class "]
                .iter()
                .find_map(|keyword| line.strip_prefix(keyword))
                .map(|rest| {
                    rest.chars()
                        .take_while(|c| c.is_alphanumeric() || *c == '_')
                        .collect::<String>()
                })
        })
        .unwrap_or_else(|| panic!("an `external fun` outside a class at byte {offset}"))
}

/// Every `external fun` the Kotlin SDK declares, as `Class.name` to `(Type, Type): Return`.
fn declared() -> BTreeMap<String, String> {
    let mut entries = BTreeMap::new();
    let mut paths: Vec<_> = fs::read_dir(Path::new(KOTLIN_FFI_DIR))
        .expect("the Kotlin SDK's ffi sources are next to this crate")
        .map(|entry| entry.expect("a readable entry").path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "kt"))
        .collect();
    paths.sort();
    for path in paths {
        let source = fs::read_to_string(&path).expect("a readable Kotlin source");
        let mut offset = 0;
        for line in source.split_inclusive('\n') {
            let start = offset;
            offset += line.len();
            let Some(rest) = line.trim_start().strip_prefix("external fun ") else {
                continue;
            };
            let name: String = rest.chars().take_while(|c| c.is_alphanumeric()).collect();
            let open = start + line.find("external fun ").expect("found above") + 13 + name.len();
            assert_eq!(
                &source[open..=open],
                "(",
                "{name}: a parameter list follows the name"
            );
            let mut depth = 0usize;
            let mut close = open;
            for (index, c) in source[open..].char_indices() {
                match c {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            close = open + index;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let parameters: Vec<String> = source[open + 1..close]
                .split(',')
                .map(str::trim)
                .filter(|parameter| !parameter.is_empty())
                .map(|parameter| {
                    let (_, kind) = parameter
                        .split_once(':')
                        .unwrap_or_else(|| panic!("{name}: a parameter is `name: Type`"));
                    descriptor_type(kind)
                })
                .collect();
            let returns = source[close + 1..]
                .lines()
                .next()
                .and_then(|line| line.trim().strip_prefix(':'))
                .map_or_else(|| "Unit".to_string(), descriptor_type);
            let key = format!("{}.{name}", enclosing_class(&source, start));
            let signature = format!("({}): {returns}", parameters.join(", "));
            assert!(
                entries.insert(key.clone(), signature).is_none(),
                "{key} is declared twice"
            );
        }
    }
    entries
}

/// The lines of `kotlin_abi.txt`, as `Class.name` to `(Type, Type): Return`.
fn released() -> BTreeMap<String, String> {
    RELEASED
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| {
            let open = line.find('(').expect("a line is `Class.name(...): Return`");
            (line[..open].to_string(), line[open..].to_string())
        })
        .collect()
}

/// The file as it would be for the declarations of today, for a failure to show.
fn listing(entries: &BTreeMap<String, String>) -> String {
    entries
        .iter()
        .map(|(key, signature)| format!("{key}{signature}\n"))
        .collect()
}

/// A Kotlin entry point keeps its descriptor for as long as it keeps its name.
#[test]
fn should_rename_an_entry_point_whose_descriptor_changes() {
    let declared = declared();
    let released = released();
    assert!(declared.len() > 600, "the Kotlin entry points were read");
    let mut problems = Vec::new();
    for (key, signature) in &declared {
        match released.get(key) {
            Some(was) if was != signature => problems.push(format!(
                "{key}: its JNI descriptor changed from {was} to {signature} under the same \
                 name. A stale libdash_sdk_jni.so would still bind it and pass mismatched \
                 arguments: give the entry point a new name on both sides (the `external fun` \
                 and its Rust export, for example with a `V2` suffix), add the new name's line \
                 to kotlin_abi.txt and remove the old one. Never edit a line in place."
            )),
            Some(_) => {}
            None => problems.push(format!(
                "{key}{signature} is new: add its line to kotlin_abi.txt"
            )),
        }
    }
    for key in released.keys() {
        if !declared.contains_key(key) {
            problems.push(format!(
                "{key} is no longer declared: remove its line from kotlin_abi.txt"
            ));
        }
    }
    assert!(
        problems.is_empty(),
        "{}\n\nThe entry points declared today:\n{}",
        problems.join("\n"),
        listing(&declared)
    );
}
