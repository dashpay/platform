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
//! only records what a library that shipped binds. A line of the sources that declares an
//! `external fun` this test cannot read fails too, so a new spelling cannot slip past it.
//!
//! Nullability changes the JVM descriptor of a primitive and of `Unit` (`J` for `Long`,
//! `Ljava/lang/Long;` for `Long?`), and of nothing else (`String?` and `String` are both
//! `Ljava/lang/String;`). The lines keep it on those types and leave it out elsewhere.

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

/// The Kotlin types that are JVM primitives, or `void`, when not nullable, and a boxed reference
/// when nullable: their nullability is part of the descriptor.
const PRIMITIVES: &[&str] = &[
    "Boolean", "Byte", "Char", "Short", "Int", "Long", "Float", "Double", "Unit",
];

/// The visibility modifiers an `external fun` may be written with.
const VISIBILITIES: &[&str] = &["private ", "internal ", "public ", "protected "];

/// A Kotlin type as its JVM descriptor sees it: a primitive or `Unit` keeps its nullability,
/// every other type loses it (inside its type arguments too, which are boxed either way).
fn descriptor_type(kotlin: &str) -> String {
    let kotlin = kotlin.trim();
    let bare = kotlin.strip_suffix('?').unwrap_or(kotlin);
    if PRIMITIVES.contains(&bare) {
        kotlin.to_string()
    } else {
        kotlin.replace('?', "")
    }
}

/// `line` without one leading visibility modifier, if it has one.
fn without_visibility(line: &str) -> &str {
    VISIBILITIES
        .iter()
        .find_map(|modifier| line.strip_prefix(modifier))
        .unwrap_or(line)
}

/// The name of the top-level class or object a declaration at `offset` of `source` belongs to.
fn enclosing_class(source: &str, offset: usize) -> String {
    source[..offset]
        .lines()
        .rev()
        .find_map(|line| {
            let line = without_visibility(line);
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

/// What one Kotlin source declares: its entry points, as `Class.name` to
/// `(Type, Type): Return`, and the lines that mention `external fun` outside a comment but are
/// not a declaration this test reads.
#[derive(Default)]
struct Declarations {
    entries: Vec<(String, String)>,
    unread: Vec<String>,
}

/// The `external fun`s `source` declares.
fn parse(source: &str) -> Declarations {
    let mut declarations = Declarations::default();
    let mut offset = 0;
    for line in source.split_inclusive('\n') {
        let start = offset;
        offset += line.len();
        let trimmed = line.trim_start();
        if !trimmed.contains("external fun")
            || trimmed.starts_with("//")
            || trimmed.starts_with('*')
            || trimmed.starts_with("/*")
        {
            continue;
        }
        let Some(rest) = without_visibility(trimmed).strip_prefix("external fun ") else {
            declarations.unread.push(line.trim().to_string());
            continue;
        };
        let name: String = rest.chars().take_while(|c| c.is_alphanumeric()).collect();
        let open = start + (line.len() - rest.len()) + name.len();
        if name.is_empty() || source.as_bytes().get(open) != Some(&b'(') {
            declarations.unread.push(line.trim().to_string());
            continue;
        }
        let mut depth = 0usize;
        let mut close = None;
        for (index, c) in source[open..].char_indices() {
            match c {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        close = Some(open + index);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(close) = close else {
            declarations.unread.push(line.trim().to_string());
            continue;
        };
        let parameters: Option<Vec<String>> = source[open + 1..close]
            .split(',')
            .map(str::trim)
            .filter(|parameter| !parameter.is_empty())
            .map(|parameter| {
                parameter
                    .split_once(':')
                    .map(|(_, kind)| descriptor_type(kind))
            })
            .collect();
        let Some(parameters) = parameters else {
            declarations.unread.push(line.trim().to_string());
            continue;
        };
        let returns = source[close + 1..]
            .lines()
            .next()
            .and_then(|line| line.trim().strip_prefix(':'))
            .map_or_else(|| "Unit".to_string(), descriptor_type);
        let key = format!("{}.{name}", enclosing_class(source, start));
        let signature = format!("({}): {returns}", parameters.join(", "));
        declarations.entries.push((key, signature));
    }
    declarations
}

/// Every `external fun` the Kotlin SDK declares, and the lines naming one it cannot read.
fn declared() -> (BTreeMap<String, String>, Vec<String>) {
    let mut entries = BTreeMap::new();
    let mut unread = Vec::new();
    let mut paths: Vec<_> = fs::read_dir(Path::new(KOTLIN_FFI_DIR))
        .expect("the Kotlin SDK's ffi sources are next to this crate")
        .map(|entry| entry.expect("a readable entry").path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "kt"))
        .collect();
    paths.sort();
    for path in paths {
        let source = fs::read_to_string(&path).expect("a readable Kotlin source");
        let file = path
            .file_name()
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
        let declarations = parse(&source);
        for (key, signature) in declarations.entries {
            assert!(
                entries.insert(key.clone(), signature).is_none(),
                "{key} is declared twice"
            );
        }
        unread.extend(
            declarations
                .unread
                .into_iter()
                .map(|line| format!("{file}: {line}")),
        );
    }
    (entries, unread)
}

/// The lines of `released`, as `Class.name` to `(Type, Type): Return`.
fn released_entries(released: &str) -> BTreeMap<String, String> {
    released
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| {
            let open = line.find('(').expect("a line is `Class.name(...): Return`");
            (line[..open].to_string(), line[open..].to_string())
        })
        .collect()
}

/// What keeps `declared` from matching `released`, one sentence each.
fn problems(
    declared: &BTreeMap<String, String>,
    released: &BTreeMap<String, String>,
) -> Vec<String> {
    let mut problems = Vec::new();
    for (key, signature) in declared {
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
    problems
}

/// The file as it would be for the declarations of today, for a failure to show.
fn listing(entries: &BTreeMap<String, String>) -> String {
    entries
        .iter()
        .map(|(key, signature)| format!("{key}{signature}\n"))
        .collect()
}

/// A Kotlin entry point keeps its descriptor for as long as it keeps its name. No count is held:
/// a source this test could not read fails on its line, and one it did not find fails on every
/// line of `kotlin_abi.txt` it declares.
#[test]
fn should_rename_an_entry_point_whose_descriptor_changes() {
    let (declared, unread) = declared();
    assert!(
        unread.is_empty(),
        "lines that declare an `external fun` this test cannot read; write the declaration as \
         `[visibility] external fun name(` on its own line, or teach `parse` the new form:\n{}",
        unread.join("\n")
    );
    let problems = problems(&declared, &released_entries(RELEASED));
    assert!(
        problems.is_empty(),
        "{}\n\nThe entry points declared today:\n{}",
        problems.join("\n"),
        listing(&declared)
    );
}

/// `Long` and `Long?` are `J` and `Ljava/lang/Long;`: the change needs a new name. `String` and
/// `String?` are one descriptor: it does not.
#[test]
fn should_tell_a_primitive_made_nullable_from_a_reference_made_nullable() {
    let before = "object Native {\n    external fun read(a: Long, b: String): Long\n}\n";
    let released: BTreeMap<_, _> = parse(before).entries.into_iter().collect();
    let entries =
        |source: &str| -> BTreeMap<String, String> { parse(source).entries.into_iter().collect() };

    let boxed_argument =
        entries("object Native {\n    external fun read(a: Long?, b: String): Long\n}\n");
    assert_eq!(problems(&boxed_argument, &released).len(), 1);
    let boxed_return =
        entries("object Native {\n    external fun read(a: Long, b: String): Long?\n}\n");
    assert_eq!(problems(&boxed_return, &released).len(), 1);
    let nullable_reference =
        entries("object Native {\n    external fun read(a: Long, b: String?): Long\n}\n");
    assert!(problems(&nullable_reference, &released).is_empty());
    assert_eq!(descriptor_type("Array<Long?>?"), "Array<Long>");
    assert_eq!(descriptor_type("Unit?"), "Unit?");
}

/// A declaration with a visibility modifier is read; one written another way is reported, not
/// skipped; a comment that names `external fun` is neither.
#[test]
fn should_read_every_spelling_of_an_entry_point_or_report_it() {
    let read = parse(
        "object NativeLoader {\n    private external fun probe(): DashSDKException?\n    internal external fun other(a: Int)\n}\n",
    );
    assert_eq!(
        read.entries,
        vec![
            (
                "NativeLoader.probe".to_string(),
                "(): DashSDKException".to_string()
            ),
            ("NativeLoader.other".to_string(), "(Int): Unit".to_string()),
        ]
    );
    assert!(read.unread.is_empty());

    let unread = parse(
        "object Native {\n    /** Calls an `external fun` below. */\n    @JvmStatic external fun annotated(): Long\n}\n",
    );
    assert!(unread.entries.is_empty());
    assert_eq!(
        unread.unread,
        vec!["@JvmStatic external fun annotated(): Long"]
    );
}
