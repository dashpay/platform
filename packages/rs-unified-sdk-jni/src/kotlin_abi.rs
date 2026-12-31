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
//! only records what a library that shipped binds.
//!
//! The reader fails closed: it records a declaration only in the one form it was written for,
//! and fails the test, naming the file and line, for anything else that uses the keyword
//! `external` outside a comment or a literal. The form: a member directly in the body of a
//! top-level `object` or plain `class`, on a line indented four spaces, as
//! `[visibility] external fun name(param: Type, ...)[: Type]`, preceded by nothing but
//! `@Suppress` and `@Deprecated` annotations, with every type an unqualified name, `Name?`, or
//! `Name<Type, ...>`. Refused: a qualified type, an unsigned type (they are not used at the
//! native boundary), a type the SDK declares as a `typealias` or a value class or imports under
//! another name (`import kotlin.Long as Handle`), as its descriptor is another type's, any other
//! annotation or modifier, a default value, and any other block it could sit in. Comments are read as spaces, inside a declaration too; the return type is read
//! after the closing parenthesis, on that line or a later one.
//!
//! Nullability changes the JVM descriptor of a primitive and of `Unit` (`J` for `Long`,
//! `Ljava/lang/Long;` for `Long?`), and of nothing else (`String?` and `String` are both
//! `Ljava/lang/String;`). The lines keep it on those types and leave it out elsewhere.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Every declaration held to this crate's export of its name and types, both ways.
mod jni_bindings;

/// The released entry points: `Class.name(Type, Type): Return`, sorted, `#` lines comments.
const RELEASED: &str = include_str!("kotlin_abi.txt");

/// The Kotlin sources that declare the entry points.
const KOTLIN_FFI_DIR: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi"
);

/// All of the SDK's Kotlin sources, read for the names it declares as a `typealias` or a value
/// class, or imports under another name.
const KOTLIN_MAIN_DIR: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../kotlin-sdk/sdk/src/main/kotlin"
);

/// The Kotlin types that are JVM primitives, or `void`, when not nullable, and a boxed reference
/// when nullable: their nullability is part of the descriptor.
const PRIMITIVES: &[&str] = &[
    "Boolean", "Byte", "Char", "Short", "Int", "Long", "Float", "Double", "Unit",
];

/// The unsigned types: inline classes whose descriptor is not their name's.
const UNSIGNED: &[&str] = &[
    "UByte",
    "UShort",
    "UInt",
    "ULong",
    "UByteArray",
    "UShortArray",
    "UIntArray",
    "ULongArray",
];

/// The visibility modifiers an `external fun` may be written with, on its own line.
const VISIBILITIES: &[&str] = &["private", "internal", "public", "protected"];

/// The modifiers that would change what is bound if they stood on the line before a
/// declaration; any of them there fails the test.
const MODIFIERS: &[&str] = &[
    "private",
    "internal",
    "public",
    "protected",
    "suspend",
    "inline",
    "actual",
    "expect",
    "override",
    "open",
    "final",
    "abstract",
    "external",
    "operator",
    "infix",
    "tailrec",
];

/// The annotations that may precede a declaration: they change nothing that is bound.
const ALLOWED_ANNOTATIONS: &[&str] = &["Suppress", "Deprecated"];

/// How to write a type this reader accepts, for its failures.
const TYPE_FORM: &str = "write it as an unqualified name (`Long`, not `kotlin.Long`), `Name?`, \
                         or `Name<Type, ...>`; unsigned types are not used at the native boundary";

/// `source` with every comment, and the contents of every string and character literal, replaced
/// by spaces, newlines kept, so offsets match. A comment marker, a parenthesis or the word
/// `external` inside a literal then means nothing. The expression of a string template
/// (`"${...}"`) is part of its literal, strings inside it too, and a raw string ends at the last
/// three quotes of a run (`""""a""""` holds `"a"`). `None` when a comment or literal never ends.
fn mask_comments(source: &str) -> Option<String> {
    let bytes = source.as_bytes();
    let mut code = bytes.to_vec();
    mask_kotlin(bytes, &mut code, 0, false)?;
    String::from_utf8(code).ok()
}

/// Blank `code[from..to]`, newlines kept.
fn blank(code: &mut [u8], from: usize, to: usize) {
    let to = to.min(code.len());
    for byte in &mut code[from..to] {
        if *byte != b'\n' {
            *byte = b' ';
        }
    }
}

/// Mask the Kotlin code of `bytes` from `i` into `code`: to the end, or, for the expression of a
/// template (`nested`), through the `}` that closes it, blanking all of it. The index after what
/// was masked, or `None` when something never ends.
fn mask_kotlin(bytes: &[u8], code: &mut [u8], mut i: usize, nested: bool) -> Option<usize> {
    let mut depth = 0usize;
    while i < bytes.len() {
        let start = i;
        let rest = &bytes[i..];
        if rest.starts_with(b"//") {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            blank(code, start, i);
        } else if rest.starts_with(b"/*") {
            // Kotlin's block comments nest.
            let mut comments = 0usize;
            loop {
                if i >= bytes.len() {
                    return None;
                }
                if bytes[i..].starts_with(b"/*") {
                    comments += 1;
                    i += 2;
                } else if bytes[i..].starts_with(b"*/") {
                    comments -= 1;
                    i += 2;
                    if comments == 0 {
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            blank(code, start, i);
        } else if rest.starts_with(b"\"\"\"") {
            i = mask_string(bytes, code, i, true)?;
        } else if rest[0] == b'"' {
            i = mask_string(bytes, code, i, false)?;
        } else if rest[0] == b'\'' {
            i += 1;
            loop {
                match *bytes.get(i)? {
                    b'\\' => i += 2,
                    b'\'' => break,
                    _ => i += 1,
                }
            }
            blank(code, start + 1, i);
            i += 1;
        } else if rest[0] == b'`' {
            // A name in backticks, as a test's, may hold a quote or the word `external`.
            i += 1 + bytes[i + 1..].iter().position(|byte| *byte == b'`')?;
            blank(code, start + 1, i);
            i += 1;
        } else if nested && rest[0] == b'{' {
            depth += 1;
            i += 1;
        } else if nested && rest[0] == b'}' {
            i += 1;
            if depth == 0 {
                blank(code, start, i);
                return Some(i);
            }
            depth -= 1;
        } else {
            i += 1;
        }
        if nested {
            blank(code, start, i);
        }
    }
    (!nested).then_some(i)
}

/// Mask the string literal at `bytes[i]`, raw (`"""`) or not, keeping its quotes and blanking
/// what is between them, templates included. The index after its closing quotes.
fn mask_string(bytes: &[u8], code: &mut [u8], i: usize, raw: bool) -> Option<usize> {
    let open = if raw { 3 } else { 1 };
    let mut j = i + open;
    loop {
        let rest = bytes.get(j..)?;
        if rest.is_empty() {
            return None;
        }
        if raw && rest.starts_with(b"\"\"\"") {
            let mut end = j + 3;
            while bytes.get(end) == Some(&b'"') {
                end += 1;
            }
            blank(code, i + open, end - 3);
            return Some(end);
        }
        if !raw && rest[0] == b'"' {
            blank(code, i + open, j);
            return Some(j + 1);
        }
        if rest.starts_with(b"${") {
            j = mask_kotlin(bytes, code, j + 2, true)?;
        } else if !raw && rest[0] == b'\\' {
            j += 2;
        } else {
            j += 1;
        }
    }
}

/// A Kotlin identifier character as this reader accepts it in names.
fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric()
}

/// `text` split at the commas outside any `<...>` or `(...)`.
fn split_top_level(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut start = 0;
    for (index, c) in text.char_indices() {
        match c {
            '<' | '(' => depth += 1,
            '>' | ')' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(&text[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    parts.push(&text[start..]);
    parts
}

/// [`descriptor_type_in`] for a source tree that declares no `typealias` and no value class.
#[cfg(test)]
fn descriptor_type(kotlin: &str) -> Result<String, String> {
    descriptor_type_in(kotlin, &BTreeSet::new())
}

/// A Kotlin type as its JVM descriptor sees it, or why this reader refuses it: a primitive or
/// `Unit` keeps its nullability, every other type loses it (inside its type arguments too, which
/// are boxed either way). A name in `aliases` (a `typealias`, a value class or an import alias of
/// the SDK) is
/// refused, as its descriptor is another type's.
fn descriptor_type_in(kotlin: &str, aliases: &BTreeSet<String>) -> Result<String, String> {
    let kotlin = kotlin.trim();
    let (bare, nullable) = match kotlin.strip_suffix('?') {
        Some(bare) => (bare, true),
        None => (kotlin, false),
    };
    let (name, arguments) = match bare.find('<') {
        Some(open) => {
            let Some(inner) = bare[open + 1..].strip_suffix('>') else {
                return Err(format!(
                    "`{kotlin}` is not a type this reader knows: {TYPE_FORM}"
                ));
            };
            (&bare[..open], Some(inner))
        }
        None => (bare, None),
    };
    if name.contains('.') {
        return Err(format!(
            "`{kotlin}` is a qualified name: write the type unqualified, as the nullability of \
             a primitive is read off its bare name"
        ));
    }
    if UNSIGNED.contains(&name) {
        return Err(format!(
            "`{kotlin}` is an unsigned type: they are not used at the native boundary; pass the \
             signed type of the same width"
        ));
    }
    if name.is_empty()
        || !name.starts_with(|c: char| c.is_ascii_uppercase())
        || !name.chars().all(is_name_char)
    {
        return Err(format!(
            "`{kotlin}` is not a type this reader knows: {TYPE_FORM}"
        ));
    }
    if aliases.contains(name) {
        return Err(format!(
            "`{kotlin}` names a `typealias`, a value class or an import alias of the SDK, whose \
             descriptor is another type's: write the type it stands for"
        ));
    }
    match arguments {
        None if PRIMITIVES.contains(&name) => Ok(kotlin.to_string()),
        None => Ok(name.to_string()),
        Some(inner) => {
            // A type argument is a boxed reference whatever it is written as.
            let arguments = split_top_level(inner)
                .into_iter()
                .map(|argument| {
                    descriptor_type_in(argument, aliases).map(|kind| kind.replace('?', ""))
                })
                .collect::<Result<Vec<_>, _>>()?;
            if nullable && PRIMITIVES.contains(&name) {
                return Err(format!(
                    "`{kotlin}` is not a type this reader knows: {TYPE_FORM}"
                ));
            }
            Ok(format!("{name}<{}>", arguments.join(", ")))
        }
    }
}

/// The name of the top-level `object` or `class` whose body holds the declaration at `offset` of
/// `code` (comments and literals masked), or why this reader refuses it. The declaration must sit
/// directly in that body, one brace deep: in a nested or a companion object, or at the top level
/// of the file, JNI binds another class name. The block's header must read
/// `[visibility] [abstract|open] (object|class) Name`; a `data`, `sealed`, `enum` or `inner`
/// class, an interface or anything else is refused.
fn enclosing_class(code: &str, offset: usize) -> Result<String, String> {
    let mut depth = 0i32;
    let mut opener = None;
    for (index, c) in code[..offset].char_indices().rev() {
        match c {
            '}' => depth += 1,
            '{' if depth == 0 => {
                opener = Some(index);
                break;
            }
            '{' => depth -= 1,
            _ => {}
        }
    }
    let opener = opener.ok_or("it is not inside a class or object")?;
    if code[..opener].chars().filter(|c| *c == '{').count()
        != code[..opener].chars().filter(|c| *c == '}').count()
    {
        return Err("it is inside a nested block: JNI binds another class name".to_string());
    }
    let header_start = code[..opener].rfind('\n').map_or(0, |index| index + 1);
    let mut header = code[header_start..opener].trim();
    if let Some(rest) = VISIBILITIES.iter().find_map(|modifier| {
        header
            .strip_prefix(modifier)
            .and_then(|h| h.strip_prefix(' '))
    }) {
        header = rest.trim_start();
    }
    for modifier in ["abstract ", "open "] {
        if let Some(rest) = header.strip_prefix(modifier) {
            header = rest.trim_start();
        }
    }
    let rest = header
        .strip_prefix("object ")
        .or_else(|| header.strip_prefix("class "))
        .ok_or_else(|| {
            format!("it is inside `{header}`: only a top-level `object` or plain `class` is read")
        })?;
    let name: String = rest
        .trim_start()
        .chars()
        .take_while(|c| is_name_char(*c))
        .collect();
    if name.is_empty() {
        return Err(format!("`{header}` names no class"));
    }
    Ok(name)
}

/// Whether the annotation `name` may precede a declaration.
fn check_annotation(name: &str) -> Result<(), String> {
    if ALLOWED_ANNOTATIONS.contains(&name) {
        Ok(())
    } else {
        Err(format!(
            "the annotation `@{name}` precedes it: only `@Suppress` and `@Deprecated` may, as \
             another could change the name or the descriptor JNI binds"
        ))
    }
}

/// Whether what precedes a declaration at `at` of `code` (with its comments and literals masked)
/// is only `@Suppress` and `@Deprecated` annotations: any other annotation, or a modifier on a
/// line before, could change what is bound without this reader seeing it.
fn check_preceding(code: &str, at: usize) -> Result<(), String> {
    let mut end = at;
    loop {
        let before = code[..end].trim_end();
        let Some(last) = before.chars().last() else {
            return Ok(());
        };
        if last == ')' {
            // The parameter list of the declaration before, or an annotation's arguments.
            let mut depth = 0i32;
            let mut open = None;
            for (index, c) in before.char_indices().rev() {
                match c {
                    ')' => depth += 1,
                    '(' => {
                        depth -= 1;
                        if depth == 0 {
                            open = Some(index);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let Some(open) = open else {
                return Err("an unbalanced `)` before the declaration".to_string());
            };
            let head = &before[..open];
            let name_start = head
                .char_indices()
                .rev()
                .take_while(|(_, c)| is_name_char(*c))
                .last()
                .map_or(head.len(), |(index, _)| index);
            if head[..name_start].ends_with('@') {
                check_annotation(&head[name_start..])?;
                end = name_start - 1;
                continue;
            }
            return Ok(());
        }
        if is_name_char(last) {
            let start = before
                .char_indices()
                .rev()
                .take_while(|(_, c)| is_name_char(*c))
                .last()
                .map_or(before.len(), |(index, _)| index);
            let word = &before[start..];
            if before[..start].ends_with('@') {
                check_annotation(word)?;
                end = start - 1;
                continue;
            }
            if MODIFIERS.contains(&word) {
                return Err(format!(
                    "the modifier `{word}` stands on a line before it: write a visibility on \
                     the declaration's own line, and no other modifier"
                ));
            }
        }
        return Ok(());
    }
}

/// One declaration read from `code` at `at` (the start of the keyword `external`), as
/// `Class.name` and `(Type, ...): Return`, or why this reader refuses it.
fn read_declaration(
    source: &str,
    code: &str,
    at: usize,
    aliases: &BTreeSet<String>,
) -> Result<(String, String), String> {
    let line_start = source[..at].rfind('\n').map_or(0, |index| index + 1);
    let prefix = &source[line_start..at];
    let Some(modifiers) = prefix
        .strip_prefix("    ")
        .filter(|rest| !rest.starts_with(char::is_whitespace))
    else {
        return Err(
            "an `external fun` is read only as a member of a top-level class or object, on a \
             line indented four spaces"
                .to_string(),
        );
    };
    let modifiers = modifiers.trim_end();
    if !modifiers.is_empty() && !VISIBILITIES.contains(&modifiers) {
        return Err(format!(
            "`{}` precedes `external` on its line: only one visibility modifier may",
            modifiers
        ));
    }
    check_preceding(code, line_start)?;
    let Some(rest) = code[at..].strip_prefix("external fun ") else {
        return Err("write the keywords as `external fun name(`, with single spaces".to_string());
    };
    let name: String = rest.chars().take_while(|c| is_name_char(*c)).collect();
    let open = at + "external fun ".len() + name.len();
    if name.is_empty() || code.as_bytes().get(open) != Some(&b'(') {
        return Err("write the name as letters and digits, followed by `(`".to_string());
    }
    let mut depth = 0i32;
    let mut close = None;
    for (index, c) in code[open..].char_indices() {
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
    let close = close.ok_or("the parameter list never closes")?;
    let mut parameters = Vec::new();
    let raw: Vec<&str> = split_top_level(&code[open + 1..close]);
    let count = raw.len();
    for (position, parameter) in raw.into_iter().enumerate() {
        let parameter = parameter.trim();
        if parameter.is_empty() {
            // A trailing comma, or an empty list.
            if position + 1 == count {
                continue;
            }
            return Err("an empty parameter".to_string());
        }
        let Some((label, kind)) = parameter.split_once(':') else {
            return Err(format!("`{parameter}` is not `name: Type`"));
        };
        let label = label.trim_end();
        if label.is_empty()
            || !label.starts_with(|c: char| c.is_ascii_alphabetic())
            || !label.chars().all(is_name_char)
        {
            return Err(format!(
                "`{parameter}` is not `name: Type` (no modifier, annotation or default value)"
            ));
        }
        parameters.push(descriptor_type_in(kind, aliases)?);
    }
    // The return type follows the closing parenthesis after any whitespace, a line break
    // included, and runs to the end of its line; with no `:` there, the declaration returns
    // `Unit` and what follows is the next declaration.
    let after = code[close + 1..].trim_start();
    let returns = if let Some(kind) = after.strip_prefix(':') {
        descriptor_type_in(kind.split('\n').next().unwrap_or(""), aliases)?
    } else {
        let line_rest = code[close + 1..].split('\n').next().unwrap_or("").trim();
        if !line_rest.is_empty() {
            return Err(format!("`{line_rest}` follows the parameter list"));
        }
        "Unit".to_string()
    };
    let class = enclosing_class(code, line_start)?;
    Ok((
        format!("{class}.{name}"),
        format!("({}): {returns}", parameters.join(", ")),
    ))
}

/// What one Kotlin source declares: its entry points, as `Class.name` to
/// `(Type, Type): Return`, and a failure for every use of the keyword `external` outside a
/// comment that is not a declaration this reader reads, as `line: what is wrong`.
#[derive(Default)]
struct Declarations {
    entries: Vec<(String, String)>,
    refused: Vec<String>,
}

/// The `external fun`s `source` declares, refusing the names in `aliases` as types.
fn parse(source: &str, aliases: &BTreeSet<String>) -> Declarations {
    let mut declarations = Declarations::default();
    let Some(code) = mask_comments(source) else {
        declarations
            .refused
            .push("0: a comment or a literal never ends".to_string());
        return declarations;
    };
    let mut from = 0;
    while let Some(found) = code[from..].find("external") {
        let at = from + found;
        from = at + "external".len();
        let before = code[..at].chars().last();
        let after = code[from..].chars().next();
        if before.is_some_and(is_name_char) || after.is_some_and(is_name_char) {
            // Part of a longer word (an `externalId`), not the keyword.
            continue;
        }
        let line = source[..at].matches('\n').count() + 1;
        match read_declaration(source, &code, at, aliases) {
            Ok(entry) => declarations.entries.push(entry),
            Err(reason) => declarations.refused.push(format!("{line}: {reason}")),
        }
    }
    declarations
}

/// The names `source` declares as a `typealias` or a value (or inline) class, or imports under
/// another name (`import kotlin.Long as Handle`), outside comments. An import alias holds only in
/// its own file, but any of them is refused everywhere: it is rare, and a type the reader takes
/// at its word would otherwise cross as another type.
fn aliases_in(source: &str) -> Vec<String> {
    let Some(code) = mask_comments(source) else {
        return Vec::new();
    };
    let mut names: Vec<String> = code
        .lines()
        .filter_map(
            |line| match line.split_whitespace().collect::<Vec<_>>()[..] {
                ["import", _, "as", alias] => Some(alias.trim_end_matches(';').to_string()),
                _ => None,
            },
        )
        .collect();
    for keyword in ["typealias ", "value class ", "inline class "] {
        let mut from = 0;
        while let Some(found) = code[from..].find(keyword) {
            let at = from + found;
            from = at + keyword.len();
            if code[..at].chars().last().is_some_and(is_name_char) {
                continue;
            }
            let name: String = code[from..]
                .chars()
                .take_while(|c| is_name_char(*c))
                .collect();
            if !name.is_empty() {
                names.push(name);
            }
        }
    }
    names
}

/// Every Kotlin source under `dir`, sorted.
fn kotlin_sources(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).expect("a readable source directory") {
            let path = entry.expect("a readable entry").path();
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().is_some_and(|ext| ext == "kt") {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

/// The names the SDK declares as a `typealias` or a value class, anywhere in its sources.
fn sdk_aliases() -> BTreeSet<String> {
    kotlin_sources(Path::new(KOTLIN_MAIN_DIR))
        .into_iter()
        .flat_map(|path| aliases_in(&fs::read_to_string(path).expect("a readable Kotlin source")))
        .collect()
}

/// Every `external fun` the Kotlin SDK declares, and every use of `external` it refuses.
fn declared() -> (BTreeMap<String, String>, Vec<String>) {
    let aliases = sdk_aliases();
    let mut entries = BTreeMap::new();
    let mut refused = Vec::new();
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
        let declarations = parse(&source, &aliases);
        for (key, signature) in declarations.entries {
            assert!(
                entries.insert(key.clone(), signature).is_none(),
                "{key} is declared twice"
            );
        }
        refused.extend(
            declarations
                .refused
                .into_iter()
                .map(|line| format!("{file}:{line}")),
        );
    }
    (entries, refused)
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
/// a declaration this test cannot read fails on its line, and a source it did not find fails on
/// every line of `kotlin_abi.txt` it declares.
#[test]
fn should_rename_an_entry_point_whose_descriptor_changes() {
    let (declared, refused) = declared();
    assert!(
        refused.is_empty(),
        "uses of `external` this test cannot read (it reads one form only, see kotlin_abi.rs):\n{}",
        refused.join("\n")
    );
    let problems = problems(&declared, &released_entries(RELEASED));
    assert!(
        problems.is_empty(),
        "{}\n\nThe entry points declared today:\n{}",
        problems.join("\n"),
        listing(&declared)
    );
}

/// The entries of one Kotlin object holding `body`, failing on any refusal.
fn read(body: &str) -> BTreeMap<String, String> {
    let declarations = parse(&format!("object Native {{\n{body}}}\n"), &BTreeSet::new());
    assert!(
        declarations.refused.is_empty(),
        "{:?}",
        declarations.refused
    );
    declarations.entries.into_iter().collect()
}

/// The refusals of one Kotlin object holding `body`, recording nothing.
fn refusals(body: &str) -> Vec<String> {
    let declarations = parse(&format!("object Native {{\n{body}}}\n"), &BTreeSet::new());
    assert!(
        declarations.entries.is_empty(),
        "{:?}",
        declarations.entries
    );
    declarations.refused
}

/// `Long` and `Long?` are `J` and `Ljava/lang/Long;`: the change needs a new name. `String` and
/// `String?` are one descriptor: it does not.
#[test]
fn should_tell_a_primitive_made_nullable_from_a_reference_made_nullable() {
    let released = read("    external fun read(a: Long, b: String): Long\n");
    let boxed_argument = read("    external fun read(a: Long?, b: String): Long\n");
    assert_eq!(problems(&boxed_argument, &released).len(), 1);
    let boxed_return = read("    external fun read(a: Long, b: String): Long?\n");
    assert_eq!(problems(&boxed_return, &released).len(), 1);
    let nullable_reference = read("    external fun read(a: Long, b: String?): Long\n");
    assert!(problems(&nullable_reference, &released).is_empty());
    assert_eq!(
        descriptor_type("Array<Long?>?"),
        Ok("Array<Long>".to_string())
    );
    assert_eq!(descriptor_type("Unit?"), Ok("Unit?".to_string()));
}

/// The form the sources use is read: a visibility on the line, `@Suppress` above it, a trailing
/// comma, a comment that names `external fun`.
#[test]
fn should_read_the_form_the_sources_use() {
    let entries = read(
        "    /** Calls an `external fun` below. */\n\
         \x20   private external fun probe(): DashSDKException?\n\
         \n\
         \x20   // external fun in a line comment\n\
         \x20   @Suppress(\"LongParameterList\")\n\
         \x20   internal external fun other(\n\
         \x20       a: Int,\n\
         \x20       b: Array<String?>?,\n\
         \x20   )\n",
    );
    assert_eq!(
        entries.into_iter().collect::<Vec<_>>(),
        vec![
            (
                "Native.other".to_string(),
                "(Int, Array<String>): Unit".to_string()
            ),
            (
                "Native.probe".to_string(),
                "(): DashSDKException".to_string()
            ),
        ]
    );
}

/// A qualified or an unsigned type is refused, not normalised: `kotlin.Long?` would otherwise
/// lose the nullability that is part of its descriptor, and `ULong` is not `J`.
#[test]
fn should_refuse_a_type_written_another_way() {
    for (declaration, reason) in [
        ("    external fun read(a: kotlin.Long?)\n", "qualified name"),
        ("    external fun read(): kotlin.String\n", "qualified name"),
        ("    external fun read(a: ULong?)\n", "unsigned type"),
        ("    external fun read(a: UIntArray)\n", "unsigned type"),
        (
            "    external fun read(a: (Long) -> Unit)\n",
            "not a type this reader knows",
        ),
        (
            "    external fun read(a: Array<*>)\n",
            "not a type this reader knows",
        ),
        (
            "    external fun read(a: Array<out String>)\n",
            "not a type this reader knows",
        ),
    ] {
        let refused = refusals(declaration);
        assert_eq!(refused.len(), 1, "{declaration}");
        assert!(refused[0].contains(reason), "{declaration}: {}", refused[0]);
    }
}

/// `external fun` after the end of a comment, or after anything but a visibility, fails: the
/// line is neither a comment nor the declaration this reader reads.
#[test]
fn should_refuse_a_declaration_written_another_way() {
    for declaration in [
        "    /* x */ external fun read(): Long\n",
        "    /*\n     * a block\n     */ external fun read(): Long\n",
        "    @JvmStatic external fun read(): Long\n",
        "    suspend external fun read(): Long\n",
        "    @JvmName(\"other\")\n    external fun read(): Long\n",
        "    private\n    external fun read(): Long\n",
        "        external fun read(): Long\n",
        "    external  fun read(): Long\n",
        "    external fun read(vararg a: Long)\n",
        "    external fun read(a: Long = 0)\n",
        "    external val read: Long\n",
    ] {
        assert_eq!(refusals(declaration).len(), 1, "{declaration}");
    }
}

/// A return type on the line after the closing parenthesis is read, its nullability with it; a
/// declaration with none returns `Unit`, and the next declaration is read on its own.
#[test]
fn should_read_a_return_type_on_the_next_line() {
    assert_eq!(
        read("    external fun read(\n        a: Int,\n    )\n        : Long\n"),
        BTreeMap::from([("Native.read".to_string(), "(Int): Long".to_string())])
    );
    assert_eq!(
        read("    external fun read()\n        : Long?\n"),
        BTreeMap::from([("Native.read".to_string(), "(): Long?".to_string())])
    );
    assert_eq!(
        read("    external fun first(a: Int)\n\n    external fun second(): Long\n"),
        BTreeMap::from([
            ("Native.first".to_string(), "(Int): Unit".to_string()),
            ("Native.second".to_string(), "(): Long".to_string()),
        ])
    );
}

/// An argument list across lines reads its comments as spaces, so a comment with a comma or a
/// colon changes nothing; a default value, an annotation or a modifier inside it is refused.
#[test]
fn should_read_comments_in_an_argument_list_and_refuse_the_rest() {
    assert_eq!(
        read(
            "    external fun read(\n        a: Long, // the handle, as `a: Int`\n        /* b: Int, */ c: Long?,\n    ): Int\n"
        ),
        BTreeMap::from([("Native.read".to_string(), "(Long, Long?): Int".to_string())])
    );
    for declaration in [
        "    external fun read(\n        a: Long = 0,\n    )\n",
        "    external fun read(\n        @JvmField a: Long,\n    )\n",
        "    external fun read(\n        crossinline a: Long,\n    )\n",
        "    external fun read(a: Long /* boxed */ ?)\n",
    ] {
        assert_eq!(refusals(declaration).len(), 1, "{declaration}");
    }
}

/// A `typealias` or a value class the SDK declares is refused as a type: its descriptor is the
/// type it stands for, which can change under the same name.
#[test]
fn should_refuse_a_type_the_sdk_aliases() {
    let aliases: BTreeSet<String> = aliases_in(
        "import kotlin.Long as Pointer\nimport kotlin.String\n\ntypealias Handle = Long\n@JvmInline value class Credits(val raw: Long)\n// import kotlin.Int as Hidden\n",
    )
    .into_iter()
    .collect();
    assert_eq!(
        aliases,
        BTreeSet::from([
            "Pointer".to_string(),
            "Handle".to_string(),
            "Credits".to_string()
        ])
    );
    for declaration in [
        "object Native {\n    external fun read(a: Handle)\n}\n",
        "object Native {\n    external fun read(): Credits?\n}\n",
        "object Native {\n    external fun read(a: Array<Pointer>): Long\n}\n",
        "object Native {\n    external fun read(): Pointer\n}\n",
    ] {
        let declarations = parse(declaration, &aliases);
        assert!(declarations.entries.is_empty(), "{declaration}");
        assert_eq!(declarations.refused.len(), 1, "{declaration}");
    }
}

/// `@Deprecated` may precede a declaration with or without arguments; an annotation whose
/// arguments hold a parenthesis in a string is still seen for what it is.
#[test]
fn should_see_an_annotation_through_its_string_arguments() {
    assert_eq!(
        read("    @Deprecated(\"use read(a)\", ReplaceWith(\"read(a)\"))\n    external fun read(): Long\n")
            .len(),
        1
    );
    assert_eq!(
        read("    @Deprecated\n    external fun read(): Long\n").len(),
        1
    );
    assert_eq!(
        refusals("    @JvmName(\"a(b\")\n    external fun read(): Long\n").len(),
        1
    );
}

/// A declaration is keyed by the plain object or class whose body holds it; one in a data,
/// enum or companion object, or at the top of the file, is refused, as JNI binds another name.
#[test]
fn should_refuse_a_declaration_outside_a_plain_top_level_object() {
    let read = parse(
        "internal object First {\n    external fun a()\n}\n\nabstract class Second(x: Int) {\n    external fun b()\n}\n",
        &BTreeSet::new(),
    );
    assert!(read.refused.is_empty(), "{:?}", read.refused);
    assert_eq!(
        read.entries,
        vec![
            ("First.a".to_string(), "(): Unit".to_string()),
            ("Second.b".to_string(), "(): Unit".to_string()),
        ]
    );
    for source in [
        "object First {\n}\ndata class Holder(val x: Int) {\n    external fun a()\n}\n",
        "enum class Kind {\n    A;\n    external fun a()\n}\n",
        "class Outer {\n    companion object {\n    external fun a()\n    }\n}\n",
        "object First {\n}\n    external fun a()\n",
    ] {
        let declarations = parse(source, &BTreeSet::new());
        assert!(declarations.entries.is_empty(), "{source}");
        assert_eq!(declarations.refused.len(), 1, "{source}");
    }
}

/// A string template's expression is part of its literal, a string inside it too; a raw string
/// ends at the last three quotes of a run; a name in backticks may hold a quote.
#[test]
fn should_mask_templates_quote_runs_and_names_in_backticks() {
    let source = "object Native {\n    val a = \"x${\"}\".repeat(2)}z\"\n    val b = \"\"\"\"q\"\"\"\"\n    val c = \"\"\"${listOf(\"\"\"}\"\"\")}\"\"\"\n    fun `don't (stop)`() = 'x'\n    external fun read(): Long\n}\n";
    let code = mask_comments(source).expect("every literal ends");
    assert_eq!(code.len(), source.len());
    assert_eq!(
        code.lines()
            .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
            .collect::<Vec<_>>(),
        vec![
            "object Native {",
            "val a = \" \"",
            "val b = \"\"\" \"\"\"",
            "val c = \"\"\" \"\"\"",
            "fun ` `() = ' '",
            "external fun read(): Long",
            "}",
        ]
    );
    assert_eq!(
        read(&source["object Native {\n".len()..source.len() - "}\n".len()]),
        BTreeMap::from([("Native.read".to_string(), "(): Long".to_string())])
    );
    for open in ["val a = \"${\"x\"", "val a = \"\"\"x\"\"", "fun `open() {}"] {
        assert_eq!(mask_comments(open), None, "{open}");
    }
}
