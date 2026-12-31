//! Every `external fun` of the Kotlin SDK bound to an export of this crate with the same
//! arguments and return, and every export declared.
//!
//! JNI binds `external fun name` of `org.dashfoundation.dashsdk.ffi.Class` to the export
//! `Java_org_dashfoundation_dashsdk_ffi_Class_name` the first time it is called, by that name
//! alone: nothing compares the arguments or the return. A declaration whose export is missing or
//! misnamed throws `UnsatisfiedLinkError` only when it is called, an export nothing declares is
//! never called, and an export whose types differ from the declaration's reads its arguments as
//! other types. [`super`] keeps a released declaration's descriptor under its name; this test
//! holds the declarations of today to the exports of today, both ways: the name, the number of
//! arguments, the JNI type of each and of the return.
//!
//! The declarations of `sdk/src/main/kotlin/org/dashfoundation/dashsdk/ffi/` are bound to the
//! exports of every library the SDK ships, and those of the `ffi/` directories of `androidTest`
//! and `sharedTest` to the exports only the instrumented tests' library has (behind the
//! `test-hooks` feature or `debug_assertions`). They are read by [`super::parse`], in its one
//! form, and must declare the package `org.dashfoundation.dashsdk.ffi`. An `external fun`
//! anywhere else in `sdk/src` fails the test: nothing would hold it to an export.
//!
//! The exports are read from this crate's sources, and the reader fails closed. It reads the
//! files `lib.rs` reaches through `mod name;`, and every file under `src/` must be one of them.
//! An export is a top-level `pub extern "system" fn Java_...` or `pub unsafe extern "system" fn
//! Java_...` with `#[no_mangle]`, `#[allow(...)]` and `#[cfg(...)]` attributes only, taking
//! `JNIEnv`, the receiver, then the arguments, each as a `jni::sys` type or a `jni::objects`
//! wrapper. A `macro_rules!` whose body holds `#[no_mangle]` is read too, as `sync_start_stop!`
//! is: one rule, whose matcher takes plain `$name:fragment` parameters, whose exports are named by
//! an `ident` parameter, invoked at the top of a file as `name!(...);`. Everything else that
//! could export a symbol fails, naming the file and line: another attribute, ABI, visibility or
//! form, a `#[no_mangle]` on anything but an export read here or `JNI_OnLoad`, `export_name`, a
//! `fn Java_...` inside a block, a `Java_...` name that is no export, and a `cfg` this test
//! cannot evaluate.
//!
//! The receiver may be written `JClass` or `JObject`: the declarations are members of an
//! `object` or a class without `@JvmStatic` (which [`super`] refuses), so JNI passes an instance,
//! and either type is a `jobject` at the ABI.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use super::{aliases_in, mask_comments, parse, split_top_level, MODIFIERS};

/// The Kotlin SDK's sources, every source set.
const SDK_SOURCES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../kotlin-sdk/sdk/src");

/// This crate's sources.
const CRATE_SOURCES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src");

/// The package of every declaration, and so of the class names JNI binds.
const PACKAGE: &str = "org.dashfoundation.dashsdk.ffi";

/// The directories under `SDK_SOURCES` whose files declare entry points, and which library has
/// their exports.
const BOUND: &[(&str, Library)] = &[
    (
        "main/kotlin/org/dashfoundation/dashsdk/ffi",
        Library::Shipped,
    ),
    (
        "androidTest/kotlin/org/dashfoundation/dashsdk/ffi",
        Library::Tests,
    ),
    (
        "sharedTest/kotlin/org/dashfoundation/dashsdk/ffi",
        Library::Tests,
    ),
];

/// Which native library has an export, and so which sources declare it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Library {
    /// Every library the SDK ships; declared in `main`.
    Shipped,
    /// Only the library the instrumented tests load; declared in `androidTest` or `sharedTest`.
    Tests,
}

impl Library {
    fn describe(self) -> &'static str {
        match self {
            Library::Shipped => "every library the SDK ships",
            Library::Tests => {
                "only the library of the instrumented tests (`test-hooks` or `debug_assertions`)"
            }
        }
    }
}

/// One build of the library: its features, whether it has debug assertions, and the library it
/// is. An export is in [`Library::Shipped`] when a shipped build has it, and in
/// [`Library::Tests`] when only a test build does.
const BUILDS: &[(&[&str], bool, Library)] = &[
    (&["shielded"], false, Library::Shipped),
    (&[], false, Library::Shipped),
    (&["shielded"], true, Library::Tests),
    (&[], true, Library::Tests),
    (&["shielded", "test-hooks"], true, Library::Tests),
    (&["test-hooks"], true, Library::Tests),
    (&["shielded", "test-hooks"], false, Library::Tests),
    (&["test-hooks"], false, Library::Tests),
];

/// A JNI type, as a Kotlin type crosses the boundary and as a Rust export declares it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Jni {
    Void,
    Boolean,
    Byte,
    Char,
    Short,
    Int,
    Long,
    Float,
    Double,
    String,
    BooleanArray,
    ByteArray,
    CharArray,
    ShortArray,
    IntArray,
    LongArray,
    FloatArray,
    DoubleArray,
    ObjectArray,
    Class,
    Object,
}

/// Each JNI type but `void`: the Kotlin type that crosses as it (none for `Object`, which every
/// other class does), its `jni::sys` type, and its `jni::objects` wrapper if it is a reference.
const TYPES: &[(Jni, &str, &str, &str)] = &[
    (Jni::Boolean, "Boolean", "jboolean", ""),
    (Jni::Byte, "Byte", "jbyte", ""),
    (Jni::Char, "Char", "jchar", ""),
    (Jni::Short, "Short", "jshort", ""),
    (Jni::Int, "Int", "jint", ""),
    (Jni::Long, "Long", "jlong", ""),
    (Jni::Float, "Float", "jfloat", ""),
    (Jni::Double, "Double", "jdouble", ""),
    (Jni::String, "String", "jstring", "JString"),
    (
        Jni::BooleanArray,
        "BooleanArray",
        "jbooleanArray",
        "JBooleanArray",
    ),
    (Jni::ByteArray, "ByteArray", "jbyteArray", "JByteArray"),
    (Jni::CharArray, "CharArray", "jcharArray", "JCharArray"),
    (Jni::ShortArray, "ShortArray", "jshortArray", "JShortArray"),
    (Jni::IntArray, "IntArray", "jintArray", "JIntArray"),
    (Jni::LongArray, "LongArray", "jlongArray", "JLongArray"),
    (Jni::FloatArray, "FloatArray", "jfloatArray", "JFloatArray"),
    (
        Jni::DoubleArray,
        "DoubleArray",
        "jdoubleArray",
        "JDoubleArray",
    ),
    (Jni::ObjectArray, "Array", "jobjectArray", "JObjectArray"),
    (Jni::Class, "Class", "jclass", "JClass"),
    (Jni::Object, "", "jobject", "JObject"),
];

/// How a Rust export declares `jni`, for a failure to say what it should be.
fn spelling(jni: Jni) -> String {
    if jni == Jni::Void {
        return "no return type".to_string();
    }
    match TYPES.iter().find(|row| row.0 == jni) {
        Some((_, _, sys, "")) => format!("`{sys}`"),
        Some((_, _, sys, wrapper)) => format!("`{wrapper}` or `{sys}`"),
        None => format!("{jni:?}"),
    }
}

/// The JNI type a Kotlin type crosses as, given as [`parse`] writes it: a primitive or `Unit`
/// keeps its `?`, which boxes it, and any other type has none.
fn kotlin_jni(kind: &str, returned: bool) -> Jni {
    if returned && kind == "Unit" {
        return Jni::Void;
    }
    if kind.ends_with('?') {
        return Jni::Object;
    }
    let name = kind.split('<').next().unwrap_or(kind);
    TYPES
        .iter()
        .find(|row| !row.1.is_empty() && row.1 == name)
        .map_or(Jni::Object, |row| row.0)
}

/// The text of `tokens` as written, without the spaces.
fn joined(tokens: &[Token]) -> String {
    tokens.iter().map(|token| token.text).collect()
}

/// `tokens` without a leading `jni::<module>::`, and whether it had one.
fn unqualified<'t, 'a>(tokens: &'t [Token<'a>], module: &str) -> (&'t [Token<'a>], bool) {
    match tokens {
        [jni, colons, name, more, rest @ ..]
            if jni.text == "jni"
                && colons.text == "::"
                && name.text == module
                && more.text == "::" =>
        {
            (rest, true)
        }
        _ => (tokens, false),
    }
}

/// Whether `tokens` is `name` or `name<'lifetime>`.
fn is_named(tokens: &[Token], name: &str) -> bool {
    match tokens {
        [only] => only.text == name,
        [first, open, lifetime, close] => {
            first.text == name
                && open.text == "<"
                && lifetime.text.starts_with('\'')
                && close.text == ">"
        }
        _ => false,
    }
}

/// The JNI type a Rust parameter or return type declares, or why it is none this test knows.
fn rust_jni(written: &[Token]) -> Result<Jni, String> {
    if joined(written) == "()" {
        return Ok(Jni::Void);
    }
    let (sys, qualified) = unqualified(written, "sys");
    if let [name] = sys {
        if let Some(row) = TYPES.iter().find(|row| row.2 == name.text) {
            return Ok(row.0);
        }
    }
    let (objects, _) = unqualified(written, "objects");
    if !qualified {
        if let Some(row) = TYPES
            .iter()
            .find(|row| !row.3.is_empty() && is_named(objects, row.3))
        {
            return Ok(row.0);
        }
    }
    Err(format!(
        "`{}` is not a JNI type this test knows: write a `jni::sys` type (`jlong`, `jstring`) or \
         a `jni::objects` wrapper (`JString`, `JByteArray<'local>`), bare or under its module",
        joined(written)
    ))
}

/// One token of Rust source whose comments and literals [`mask_rust`] blanked: its text (for a
/// string literal, as written), where it starts, and how many braces enclose it.
#[derive(Clone, Copy, Debug)]
struct Token<'a> {
    text: &'a str,
    at: usize,
    depth: usize,
}

/// `source` with every comment, and the contents of every string, byte string and character
/// literal, replaced by spaces, newlines kept, so offsets match. A string's quotes stay, so an
/// ABI can still be read off the source; a raw string and a character literal go whole, and a
/// lifetime stays.
fn mask_rust(source: &str) -> Result<String, String> {
    fn blank(code: &mut [u8], from: usize, to: usize) {
        for byte in &mut code[from..to] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    }
    let word = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
    let bytes = source.as_bytes();
    let mut code = bytes.to_vec();
    let mut i = 0;
    while i < bytes.len() {
        let rest = &bytes[i..];
        let starts_token = i == 0 || !word(bytes[i - 1]);
        if rest.starts_with(b"//") {
            let end = rest
                .iter()
                .position(|byte| *byte == b'\n')
                .map_or(bytes.len(), |at| i + at);
            blank(&mut code, i, end);
            i = end;
        } else if rest.starts_with(b"/*") {
            let start = i;
            let mut depth = 0usize;
            loop {
                if i >= bytes.len() {
                    return Err("a block comment never ends".to_string());
                }
                if bytes[i..].starts_with(b"/*") {
                    depth += 1;
                    i += 2;
                } else if bytes[i..].starts_with(b"*/") {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            blank(&mut code, start, i);
        } else if starts_token && (rest.starts_with(b"r") || rest.starts_with(b"br")) {
            let mut j = i + if rest.starts_with(b"br") { 2 } else { 1 };
            let hashes = bytes[j..].iter().take_while(|byte| **byte == b'#').count();
            j += hashes;
            if bytes.get(j) != Some(&b'"') {
                i += 1;
                continue;
            }
            let closing = format!("\"{}", "#".repeat(hashes));
            let end = source[j + 1..]
                .find(&closing)
                .ok_or("a raw string never ends")?;
            let end = j + 1 + end + closing.len();
            blank(&mut code, i, end);
            i = end;
        } else if bytes[i] == b'"' {
            let mut j = i + 1;
            loop {
                match bytes.get(j) {
                    None => return Err("a string never ends".to_string()),
                    Some(b'\\') => j += 2,
                    Some(b'"') => break,
                    Some(_) => j += 1,
                }
            }
            blank(&mut code, i + 1, j);
            i = j + 1;
        } else if bytes[i] == b'\'' {
            // A character literal, or a lifetime or a label, which stays.
            if bytes.get(i + 1) == Some(&b'\\') {
                // Past the escape's first character, which may itself be a `'`.
                let from = (i + 3).min(bytes.len());
                let end = bytes[from..]
                    .iter()
                    .position(|byte| *byte == b'\'')
                    .map(|at| from + at)
                    .ok_or("a character literal never ends")?;
                blank(&mut code, i, end + 1);
                i = end + 1;
            } else if let Some(c) = source[i + 1..].chars().next() {
                let after = i + 1 + c.len_utf8();
                if bytes.get(after) == Some(&b'\'') {
                    blank(&mut code, i, after + 1);
                    i = after + 1;
                } else {
                    i += 1;
                }
            } else {
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    String::from_utf8(code).map_err(|_| "a comment or literal split a character".to_string())
}

/// The tokens of `code`, `source` masked by [`mask_rust`]: words (a lifetime and a macro's
/// `$name` among them), string literals, `::`, `->`, `=>`, and single characters.
fn lex<'a>(source: &'a str, code: &'a str) -> Result<Vec<Token<'a>>, String> {
    let word = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
    let bytes = code.as_bytes();
    let mut tokens = Vec::new();
    let mut depth = 0usize;
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        let start = i;
        if c == b'"' {
            let end = code[i + 1..].find('"').ok_or("a string never ends")?;
            i += end + 2;
            tokens.push(Token {
                text: &source[start..i],
                at: start,
                depth,
            });
            continue;
        }
        if word(c) || ((c == b'$' || c == b'\'') && bytes.get(i + 1).is_some_and(|b| word(*b))) {
            i += 1;
            while i < bytes.len() && word(bytes[i]) {
                i += 1;
            }
        } else if ["::", "->", "=>"]
            .iter()
            .any(|pair| code[i..].starts_with(pair))
        {
            i += 2;
        } else {
            i += code[i..].chars().next().map_or(1, char::len_utf8);
        }
        let text = &code[start..i];
        if text == "}" {
            depth = depth.checked_sub(1).ok_or("a `}` closes nothing")?;
        }
        tokens.push(Token {
            text,
            at: start,
            depth,
        });
        if text == "{" {
            depth += 1;
        }
    }
    if depth != 0 {
        return Err("a `{` is never closed".to_string());
    }
    Ok(tokens)
}

/// The index of the token that closes the bracket `tokens[open]` opens.
fn closing(tokens: &[Token], open: usize) -> Option<usize> {
    let (opener, closer) = match tokens.get(open)?.text {
        "(" => ("(", ")"),
        "[" => ("[", "]"),
        "{" => ("{", "}"),
        "<" => ("<", ">"),
        _ => return None,
    };
    let mut depth = 0usize;
    for (index, token) in tokens.iter().enumerate().skip(open) {
        if token.text == opener {
            depth += 1;
        } else if token.text == closer {
            depth -= 1;
            if depth == 0 {
                return Some(index);
            }
        }
    }
    None
}

/// `tokens` split at the commas outside any bracket, an empty last part (a trailing comma)
/// dropped.
fn split_commas<'t, 'a>(tokens: &'t [Token<'a>]) -> Vec<&'t [Token<'a>]> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut start = 0;
    for (index, token) in tokens.iter().enumerate() {
        match token.text {
            "(" | "[" | "{" | "<" => depth += 1,
            ")" | "]" | "}" | ">" => depth -= 1,
            "," if depth == 0 => {
                parts.push(&tokens[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    if start < tokens.len() {
        parts.push(&tokens[start..]);
    }
    parts
}

/// The outer attributes right before `tokens[item]`, in order, as the index of each one's `[`
/// and its contents.
fn attributes_before<'t, 'a>(
    tokens: &'t [Token<'a>],
    item: usize,
) -> Vec<(usize, &'t [Token<'a>])> {
    let mut found = Vec::new();
    let mut start = item;
    while start > 0 && tokens[start - 1].text == "]" {
        let close = start - 1;
        let mut depth = 0usize;
        let mut open = None;
        for index in (0..=close).rev() {
            match tokens[index].text {
                "]" => depth += 1,
                "[" => {
                    depth -= 1;
                    if depth == 0 {
                        open = Some(index);
                        break;
                    }
                }
                _ => {}
            }
        }
        // An inner attribute, `#![...]`, belongs to the module, not to the item.
        let Some(open) = open.filter(|open| *open > 0 && tokens[open - 1].text == "#") else {
            break;
        };
        found.push((open, &tokens[open + 1..close]));
        start = open - 1;
    }
    found.reverse();
    found
}

/// A `cfg` predicate.
#[derive(Clone, Debug)]
enum Cfg {
    /// `test`, `debug_assertions`, or `key = "value"`.
    Atom(String),
    All(Vec<Cfg>),
    Any(Vec<Cfg>),
    Not(Box<Cfg>),
}

/// The predicate `tokens` write, or why this test cannot read it.
fn parse_cfg(tokens: &[Token]) -> Result<Cfg, String> {
    match tokens {
        [name] => Ok(Cfg::Atom(name.text.to_string())),
        [name, equals, value] if equals.text == "=" && value.text.starts_with('"') => {
            Ok(Cfg::Atom(format!("{} = {}", name.text, value.text)))
        }
        [name, open, inner @ .., _]
            if open.text == "(" && closing(tokens, 1) == Some(tokens.len() - 1) =>
        {
            let mut parts = split_commas(inner)
                .into_iter()
                .map(parse_cfg)
                .collect::<Result<Vec<_>, _>>()?;
            match (name.text, parts.len()) {
                ("all", _) => Ok(Cfg::All(parts)),
                ("any", _) => Ok(Cfg::Any(parts)),
                ("not", 1) => Ok(Cfg::Not(Box::new(parts.remove(0)))),
                _ => Err(format!("`{}` is not a `cfg` predicate", joined(tokens))),
            }
        }
        _ => Err(format!("`{}` is not a `cfg` predicate", joined(tokens))),
    }
}

/// Whether `cfg` holds in the build with `features` and, or not, debug assertions; an atom
/// other than a feature, `debug_assertions` and `test` fails.
fn holds(cfg: &Cfg, features: &[&str], debug_assertions: bool) -> Result<bool, String> {
    match cfg {
        Cfg::Atom(atom) if atom == "debug_assertions" => Ok(debug_assertions),
        // The library JNI loads is never a unit test build.
        Cfg::Atom(atom) if atom == "test" => Ok(false),
        Cfg::Atom(atom) => match atom
            .strip_prefix("feature = \"")
            .and_then(|rest| rest.strip_suffix('"'))
        {
            Some(feature) => Ok(features.contains(&feature)),
            None => Err(format!(
                "`cfg({atom})` is not a condition this test places: it reads features, \
                 `debug_assertions` and `test`, under `all`, `any` and `not`"
            )),
        },
        Cfg::All(parts) => {
            for part in parts {
                if !holds(part, features, debug_assertions)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        Cfg::Any(parts) => {
            for part in parts {
                if holds(part, features, debug_assertions)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        Cfg::Not(part) => Ok(!holds(part, features, debug_assertions)?),
    }
}

/// The library an item under all of `cfgs` is in, or why it is in none.
fn library_of(cfgs: &[Cfg]) -> Result<Library, String> {
    let all = Cfg::All(cfgs.to_vec());
    let mut found = None;
    for (features, debug_assertions, library) in BUILDS {
        if holds(&all, features, *debug_assertions)? {
            found = match (found, library) {
                (Some(Library::Shipped), _) | (_, Library::Shipped) => Some(Library::Shipped),
                _ => Some(Library::Tests),
            };
        }
    }
    found.ok_or_else(|| {
        "its `cfg` leaves it out of every library, shipped or tested: JNI never binds it"
            .to_string()
    })
}

/// What a function written as an export declares: the JNI types of its arguments after the
/// environment and the receiver and of its return, each with its text; its `cfg`s; and the
/// index of its `no_mangle` token.
#[derive(Clone)]
struct Signature {
    params: Vec<(Jni, String)>,
    returns: (Jni, String),
    cfgs: Vec<Cfg>,
    marker: usize,
}

/// The signature of the export whose `fn` token is `tokens[at]`, or why it is not one this test
/// reads.
fn read_export(tokens: &[Token], at: usize) -> Result<Signature, String> {
    let text = |index: usize| tokens.get(index).map_or("", |token| token.text);
    if at < 2 || text(at - 2) != "extern" {
        return Err("it is not `extern \"system\"`, the ABI JNI calls".to_string());
    }
    if text(at - 1) != "\"system\"" {
        return Err(format!(
            "its ABI is {}: JNI calls `extern \"system\"`",
            text(at - 1)
        ));
    }
    let mut start = at - 2;
    if start > 0 && text(start - 1) == "unsafe" {
        start -= 1;
    }
    if start == 0 || text(start - 1) != "pub" {
        return Err(
            "write it as `pub extern \"system\" fn` or `pub unsafe extern \"system\" fn`, with \
             no other visibility or qualifier"
                .to_string(),
        );
    }
    let mut cfgs = Vec::new();
    let mut marker = None;
    for (open, contents) in attributes_before(tokens, start - 1) {
        match contents {
            [only] if only.text == "no_mangle" && marker.is_none() => marker = Some(open + 1),
            [name, open_paren, inner @ .., _]
                if open_paren.text == "(" && closing(contents, 1) == Some(contents.len() - 1) =>
            {
                match name.text {
                    "allow" => {}
                    "cfg" => cfgs.push(parse_cfg(inner)?),
                    _ => return Err(attribute_refused(contents)),
                }
            }
            _ => return Err(attribute_refused(contents)),
        }
    }
    let marker = marker.ok_or(
        "it has no `#[no_mangle]`: rustc gives its symbol another name, which JNI does not find",
    )?;
    // Lifetime parameters change nothing that is exported; a type parameter would.
    let mut open = at + 2;
    if text(open) == "<" {
        let end = closing(tokens, open).ok_or("its generic parameters never close")?;
        if let Some(parameter) = split_commas(&tokens[open + 1..end])
            .into_iter()
            .find(|parameter| !matches!(parameter, [lifetime] if lifetime.text.starts_with('\'')))
        {
            return Err(format!(
                "it takes the generic parameter `{}`: an export takes lifetimes only",
                joined(parameter)
            ));
        }
        open = end + 1;
    }
    if text(open) != "(" {
        return Err("write its arguments in `(...)` right after its name".to_string());
    }
    let close = closing(tokens, open).ok_or("its arguments never close")?;
    let arguments = split_commas(&tokens[open + 1..close]);
    if arguments.len() < 2 {
        return Err("it does not take the `JNIEnv` and the receiver first".to_string());
    }
    let mut params = Vec::new();
    for (position, param) in arguments.into_iter().enumerate() {
        let param = match param {
            [first, rest @ ..] if first.text == "mut" => rest,
            _ => param,
        };
        let [name, colon, kind @ ..] = param else {
            return Err(format!("`{}` is not `name: Type`", joined(param)));
        };
        if colon.text != ":"
            || kind.is_empty()
            || !name
                .text
                .starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        {
            return Err(format!("`{}` is not `name: Type`", joined(param)));
        }
        match position {
            0 => {
                let env = match kind {
                    [jni, colons, rest @ ..] if jni.text == "jni" && colons.text == "::" => rest,
                    _ => kind,
                };
                if !is_named(env, "JNIEnv") {
                    return Err(format!(
                        "its first argument is `{}`, not the `JNIEnv`",
                        joined(kind)
                    ));
                }
            }
            1 => {
                let receiver = rust_jni(kind)?;
                if receiver != Jni::Class && receiver != Jni::Object {
                    return Err(format!(
                        "its second argument is `{}`, not the receiver (`JClass` or `JObject`)",
                        joined(kind)
                    ));
                }
            }
            _ => params.push((rust_jni(kind)?, joined(kind))),
        }
    }
    let returns = match text(close + 1) {
        "{" => (Jni::Void, String::new()),
        "->" => {
            let end = (close + 2..tokens.len())
                .find(|index| matches!(text(*index), "{" | "where" | ";"))
                .filter(|index| text(*index) == "{")
                .ok_or("its return type is not followed by its body")?;
            let kind = &tokens[close + 2..end];
            (rust_jni(kind)?, joined(kind))
        }
        other => return Err(format!("`{other}` follows its arguments")),
    };
    Ok(Signature {
        params,
        returns,
        cfgs,
        marker,
    })
}

/// Why an attribute other than `#[no_mangle]`, `#[allow(...)]` and `#[cfg(...)]` fails.
fn attribute_refused(contents: &[Token]) -> String {
    format!(
        "`#[{}]` precedes it: an export takes `#[no_mangle]` once, `#[allow(...)]` and \
         `#[cfg(...)]`, and no other attribute, as another could change what it exports",
        joined(contents)
    )
}

/// One export read from this crate: the JNI types of its arguments and return, each with its
/// text, the library that has it, and where it is.
struct Export {
    params: Vec<(Jni, String)>,
    returns: (Jni, String),
    library: Library,
    place: String,
}

/// A `macro_rules!` that defines exports: its parameters, as `name` to fragment, in order, and
/// each export it defines, as the parameter that names it and its signature and line.
struct ExportMacro {
    parameters: Vec<(String, String)>,
    exports: Vec<(String, Signature, usize)>,
}

/// One source file: its path under `src`, its source, and its tokens.
struct File<'a> {
    path: &'a str,
    source: &'a str,
    tokens: Vec<Token<'a>>,
}

impl File<'_> {
    /// `path:line` of the token at `index`.
    fn place(&self, index: usize) -> String {
        let at = self.tokens.get(index).map_or(0, |token| token.at);
        format!(
            "{}:{}",
            self.path,
            self.source[..at].matches('\n').count() + 1
        )
    }

    /// The text of the token at `index`, or nothing past either end.
    fn text(&self, index: usize) -> &str {
        self.tokens.get(index).map_or("", |token| token.text)
    }

    /// The text of the token before the one at `index`, or nothing.
    fn before(&self, index: usize) -> &str {
        index.checked_sub(1).map_or("", |index| self.text(index))
    }
}

/// The files `lib.rs` reaches through `mod name;`, each with the `cfg`s of the modules that hold
/// it, and a failure for every other file under `src` and every module this test cannot follow.
fn modules(files: &BTreeMap<&str, File>) -> (Vec<(String, Vec<Cfg>)>, Vec<String>) {
    let mut reached = Vec::new();
    let mut refused = Vec::new();
    let mut pending = vec![("lib.rs".to_string(), Vec::new())];
    while let Some((path, cfgs)) = pending.pop() {
        let Some(file) = files.get(path.as_str()) else {
            continue;
        };
        // The directory of the files of its `mod name;` declarations.
        let children = if path == "lib.rs" {
            String::new()
        } else if let Some(directory) = path
            .strip_suffix("mod.rs")
            .filter(|directory| directory.ends_with('/'))
        {
            directory.to_string()
        } else {
            format!("{}/", path.trim_end_matches(".rs"))
        };
        for (index, token) in file.tokens.iter().enumerate() {
            if token.text != "mod" || token.depth != 0 || file.text(index + 2) != ";" {
                continue;
            }
            let name = file.text(index + 1);
            let mut item = index;
            if file.before(item) == "pub" {
                item -= 1;
            } else if file.before(item) == ")" {
                if let Some(open) = (0..item - 1).rev().find(|open| {
                    file.text(*open) == "(" && closing(&file.tokens, *open) == Some(item - 1)
                }) {
                    if file.before(open) == "pub" {
                        item = open - 1;
                    }
                }
            }
            let mut child_cfgs = cfgs.clone();
            for (_, contents) in attributes_before(&file.tokens, item) {
                match contents {
                    [name, open, inner @ .., _] if name.text == "cfg" && open.text == "(" => {
                        match parse_cfg(inner) {
                            Ok(cfg) => child_cfgs.push(cfg),
                            Err(reason) => refused.push(format!("{}: {reason}", file.place(index))),
                        }
                    }
                    [name, ..] if matches!(name.text, "allow" | "expect" | "warn" | "deny") => {}
                    _ => refused.push(format!(
                        "{}: `#[{}]` on `mod {name}`: this test follows only `cfg` and lint \
                         attributes",
                        file.place(index),
                        joined(contents)
                    )),
                }
            }
            let flat = format!("{children}{name}.rs");
            let nested = format!("{children}{name}/mod.rs");
            if files.contains_key(flat.as_str()) {
                pending.push((flat, child_cfgs));
            } else if files.contains_key(nested.as_str()) {
                pending.push((nested, child_cfgs));
            } else {
                refused.push(format!(
                    "{}: `mod {name};` names no file this test finds",
                    file.place(index)
                ));
            }
        }
        reached.push((path, cfgs));
    }
    let seen: BTreeSet<&str> = reached.iter().map(|(path, _)| path.as_str()).collect();
    for path in files.keys() {
        if !seen.contains(path) {
            refused.push(format!(
                "{path}: no `mod` declaration reaches it from lib.rs, so this test does not read \
                 it"
            ));
        }
    }
    (reached, refused)
}

/// The export macros `file` defines, by name, and a failure for each it cannot read. The index
/// of every `no_mangle` token read is added to `read`.
fn export_macros(
    file: &File,
    read: &mut BTreeSet<usize>,
    refused: &mut Vec<String>,
) -> BTreeMap<String, ExportMacro> {
    let mut macros = BTreeMap::new();
    for index in 0..file.tokens.len() {
        if file.text(index) != "macro_rules" || file.text(index + 1) != "!" {
            continue;
        }
        let name = file.text(index + 2).to_string();
        let Some(end) = closing(&file.tokens, index + 3) else {
            refused.push(format!(
                "{}: `macro_rules! {name}` has no body",
                file.place(index)
            ));
            continue;
        };
        let body = index + 4..end;
        if !file.tokens[body.clone()]
            .iter()
            .any(|token| token.text == "no_mangle")
        {
            continue;
        }
        match export_macro(file, body.start, body.end, read) {
            Ok(found) => {
                macros.insert(name, found);
            }
            Err(reason) => refused.push(format!(
                "{}: `macro_rules! {name}` defines exports in a form this test does not read: \
                 {reason}",
                file.place(index)
            )),
        }
    }
    macros
}

/// The export macro whose body is `file.tokens[start..end]`.
fn export_macro(
    file: &File,
    start: usize,
    end: usize,
    read: &mut BTreeSet<usize>,
) -> Result<ExportMacro, String> {
    if file.text(start) != "(" {
        return Err("its rule does not start with a matcher in `(...)`".to_string());
    }
    let matcher_end = closing(&file.tokens, start).ok_or("its matcher never closes")?;
    if file.text(matcher_end + 1) != "=>" {
        return Err("its matcher is not followed by `=>`".to_string());
    }
    let transcriber = matcher_end + 2;
    let transcriber_end =
        closing(&file.tokens, transcriber).ok_or("its transcriber never closes")?;
    let after = transcriber_end + 1 + usize::from(file.text(transcriber_end + 1) == ";");
    if after != end {
        return Err("it has more than one rule".to_string());
    }
    let mut parameters = Vec::new();
    for part in split_commas(&file.tokens[start + 1..matcher_end]) {
        match part {
            [name, colon, fragment]
                if name.text.starts_with('$') && name.text.len() > 1 && colon.text == ":" =>
            {
                parameters.push((name.text[1..].to_string(), fragment.text.to_string()));
            }
            _ => {
                return Err(format!(
                    "its matcher holds `{}`, not only `$name:fragment` parameters",
                    joined(part)
                ))
            }
        }
    }
    let item_depth = file
        .tokens
        .get(transcriber + 1)
        .map_or(0, |token| token.depth);
    let mut exports = Vec::new();
    for index in transcriber + 1..transcriber_end {
        let token = file.tokens[index];
        if token.text != "fn" || token.depth != item_depth || !file.text(index + 1).starts_with('$')
        {
            continue;
        }
        let parameter = &file.text(index + 1)[1..];
        if !parameters
            .iter()
            .any(|(name, fragment)| name == parameter && fragment == "ident")
        {
            return Err(format!(
                "the export `${parameter}` is not named by an `ident` parameter"
            ));
        }
        let signature = read_export(&file.tokens, index)
            .map_err(|reason| format!("`fn ${parameter}`: {reason}"))?;
        read.insert(signature.marker);
        let line = file.source[..token.at].matches('\n').count() + 1;
        exports.push((parameter.to_string(), signature, line));
    }
    Ok(ExportMacro {
        parameters,
        exports,
    })
}

/// Every export of the crate whose sources are `sources` (by path under `src`), by symbol, and a
/// failure for everything that could export a symbol and is not read as an export.
fn exports(sources: &BTreeMap<String, String>) -> (BTreeMap<String, Export>, Vec<String>) {
    let mut refused = Vec::new();
    let masked: BTreeMap<&str, (&str, String)> = sources
        .iter()
        .filter_map(|(path, source)| match mask_rust(source) {
            Ok(code) => Some((path.as_str(), (source.as_str(), code))),
            Err(reason) => {
                refused.push(format!("{path}: {reason}"));
                None
            }
        })
        .collect();
    let files: BTreeMap<&str, File> = masked
        .iter()
        .filter_map(|(path, (source, code))| match lex(source, code) {
            Ok(tokens) => Some((
                *path,
                File {
                    path,
                    source,
                    tokens,
                },
            )),
            Err(reason) => {
                refused.push(format!("{path}: {reason}"));
                None
            }
        })
        .collect();
    let (reached, unreached) = modules(&files);
    refused.extend(unreached);

    // The `no_mangle` tokens and the `Java_` names read, by file.
    let mut read: BTreeMap<&str, BTreeSet<usize>> = BTreeMap::new();
    let mut macros = BTreeMap::new();
    for (path, _) in &reached {
        let file = &files[path.as_str()];
        let read = read.entry(file.path).or_default();
        macros.extend(export_macros(file, read, &mut refused));
    }

    let mut found: BTreeMap<String, Export> = BTreeMap::new();
    let mut add = |symbol: &str, export: Export, refused: &mut Vec<String>| {
        if let Some(earlier) = found.get(symbol) {
            refused.push(format!(
                "{}: `{symbol}` is exported again, after {}",
                export.place, earlier.place
            ));
        } else {
            found.insert(symbol.to_string(), export);
        }
    };
    let mut references = Vec::new();
    for (path, module_cfgs) in &reached {
        let file = &files[path.as_str()];
        let read = read.entry(file.path).or_default();
        for index in 0..file.tokens.len() {
            let token = file.tokens[index];
            let next = file.text(index + 1);
            if token.text == "fn" && next.starts_with("Java_") {
                read.insert(index + 1);
                let place = file.place(index);
                if token.depth != 0 {
                    refused.push(format!(
                        "{place}: `{next}` is defined inside a block: this test reads an export \
                         only at the top of a file or in an export macro"
                    ));
                    continue;
                }
                let signature = match read_export(&file.tokens, index) {
                    Ok(signature) => signature,
                    Err(reason) => {
                        refused.push(format!("{place}: `{next}`: {reason}"));
                        continue;
                    }
                };
                read.insert(signature.marker);
                let cfgs = [module_cfgs.clone(), signature.cfgs].concat();
                match library_of(&cfgs) {
                    Ok(library) => add(
                        next,
                        Export {
                            params: signature.params,
                            returns: signature.returns,
                            library,
                            place,
                        },
                        &mut refused,
                    ),
                    Err(reason) => refused.push(format!("{place}: `{next}`: {reason}")),
                }
            } else if token.text == "fn"
                && token.depth == 0
                && matches!(next, "JNI_OnLoad" | "JNI_OnUnload")
            {
                // The library's own entry point: its attributes are before its qualifiers.
                let mut item = index;
                while matches!(
                    file.before(item),
                    "pub" | "unsafe" | "extern" | "\"system\""
                ) {
                    item -= 1;
                }
                for (open, contents) in attributes_before(&file.tokens, item) {
                    if joined(contents) == "no_mangle" {
                        read.insert(open + 1);
                    }
                }
            } else if let Some(definition) = macros.get(token.text).filter(|_| next == "!") {
                let place = file.place(index);
                let invocation = invoke(file, index, definition, read).and_then(|exports| {
                    let cfgs: Vec<Cfg> = attributes_before(&file.tokens, index)
                        .into_iter()
                        .map(|(_, contents)| match contents {
                            [name, open, inner @ .., _]
                                if name.text == "cfg" && open.text == "(" =>
                            {
                                parse_cfg(inner).map(Some)
                            }
                            [name, ..] if name.text == "allow" => Ok(None),
                            _ => Err(format!("`#[{}]` precedes it", joined(contents))),
                        })
                        .collect::<Result<Vec<_>, _>>()?
                        .into_iter()
                        .flatten()
                        .collect();
                    Ok((exports, cfgs))
                });
                match invocation {
                    Ok((exports, invocation_cfgs)) => {
                        for (symbol, signature, line) in exports {
                            let cfgs =
                                [module_cfgs.clone(), invocation_cfgs.clone(), signature.cfgs]
                                    .concat();
                            match library_of(&cfgs) {
                                Ok(library) => add(
                                    &symbol,
                                    Export {
                                        params: signature.params,
                                        returns: signature.returns,
                                        library,
                                        place: format!("{place} (`fn` at line {line})"),
                                    },
                                    &mut refused,
                                ),
                                Err(reason) => {
                                    refused.push(format!("{place}: `{symbol}`: {reason}"))
                                }
                            }
                        }
                    }
                    Err(reason) => refused.push(format!(
                        "{place}: `{}!` is invoked in a form this test does not read: {reason}",
                        token.text
                    )),
                }
            } else if token.text == "export_name" {
                refused.push(format!(
                    "{}: `export_name` exports a symbol this test does not read: use \
                     `#[no_mangle]` on a `Java_...` export",
                    file.place(index)
                ));
            }
        }
        for (index, token) in file.tokens.iter().enumerate() {
            if read.contains(&index) {
                continue;
            }
            if token.text == "no_mangle" {
                refused.push(format!(
                    "{}: a `no_mangle` that is not the `#[no_mangle]` of an export this test \
                     reads, or of `JNI_OnLoad`",
                    file.place(index)
                ));
            } else if token.text.starts_with("Java_") {
                references.push((token.text, file.place(index)));
            }
        }
    }
    for (name, place) in references {
        if !found.contains_key(name) {
            refused.push(format!(
                "{place}: `{name}` names no export this test read: an export defined some other \
                 way is not held to its declaration"
            ));
        }
    }
    (found, refused)
}

/// The exports of the invocation of `definition` at `file.tokens[at]`, as symbol, signature and
/// the line of its `fn`. The index of every `Java_` name passed is added to `read`.
fn invoke(
    file: &File,
    at: usize,
    definition: &ExportMacro,
    read: &mut BTreeSet<usize>,
) -> Result<Vec<(String, Signature, usize)>, String> {
    if file.tokens[at].depth != 0 {
        return Err("it is inside a block".to_string());
    }
    if file.text(at + 2) != "(" {
        return Err("write it as `name!(...);`".to_string());
    }
    let close = closing(&file.tokens, at + 2).ok_or("its arguments never close")?;
    if file.text(close + 1) != ";" {
        return Err("write it as `name!(...);`".to_string());
    }
    let arguments = split_commas(&file.tokens[at + 3..close]);
    if arguments.len() != definition.parameters.len() {
        return Err(format!(
            "it passes {} arguments to {} parameters",
            arguments.len(),
            definition.parameters.len()
        ));
    }
    let mut exports = Vec::new();
    for (parameter, signature, line) in &definition.exports {
        let position = definition
            .parameters
            .iter()
            .position(|(name, _)| name == parameter)
            .ok_or("an export names no parameter")?;
        let [name] = arguments[position] else {
            return Err(format!(
                "`{}` names an export, but is not one identifier",
                joined(arguments[position])
            ));
        };
        let index = file
            .tokens
            .iter()
            .position(|token| token.at == name.at)
            .ok_or("an argument is not a token")?;
        read.insert(index);
        exports.push((name.text.to_string(), signature.clone(), *line));
    }
    Ok(exports)
}

/// The symbol JNI binds to the method `name` of the class `class` in `package`: `Java_`, then
/// the class's binary name with `.` as `_`, `_`, and the method, each escaped by [`mangle`].
fn jni_symbol(package: &str, class: &str, name: &str) -> String {
    let mut symbol = String::from("Java_");
    for segment in package.split('.') {
        symbol.push_str(&mangle(segment));
        symbol.push('_');
    }
    symbol.push_str(&mangle(class));
    symbol.push('_');
    symbol.push_str(&mangle(name));
    symbol
}

/// `name` escaped as the JNI specification escapes a name in a symbol: `_` as `_1`, `;` as `_2`,
/// `[` as `_3`, and every character but an ASCII letter or digit as `_0` and the four hex digits
/// of each of its UTF-16 units.
fn mangle(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        match c {
            'a'..='z' | 'A'..='Z' | '0'..='9' => out.push(c),
            '_' => out.push_str("_1"),
            ';' => out.push_str("_2"),
            '[' => out.push_str("_3"),
            _ => {
                let mut units = [0u16; 2];
                for unit in c.encode_utf16(&mut units) {
                    out.push_str(&format!("_0{unit:04x}"));
                }
            }
        }
    }
    out
}

/// One `external fun`: its `Class.name`, its file, the library that must export it, and the
/// Kotlin types of its arguments and return as [`parse`] writes them.
struct Binding {
    key: String,
    file: String,
    library: Library,
    params: Vec<String>,
    returns: String,
}

/// The `external fun`s of the Kotlin sources (by path under `sdk/src`), by the symbol JNI binds
/// each to, and a failure for each use of `external` this test cannot hold to an export.
fn bindings(sources: &BTreeMap<String, String>) -> (BTreeMap<String, Binding>, Vec<String>) {
    let aliases = |prefixes: &[&str]| -> BTreeSet<String> {
        sources
            .iter()
            .filter(|(path, _)| prefixes.iter().any(|prefix| path.starts_with(prefix)))
            .flat_map(|(_, source)| aliases_in(source))
            .collect()
    };
    let shipped_aliases = aliases(&["main/"]);
    let test_aliases = aliases(&["main/", "androidTest/", "sharedTest/"]);
    let mut found: BTreeMap<String, Binding> = BTreeMap::new();
    let mut refused = Vec::new();
    for (path, source) in sources {
        let (directory, file_name) = path.rsplit_once('/').unwrap_or(("", path));
        let Some(library) = BOUND
            .iter()
            .find(|(bound, _)| *bound == directory)
            .map(|(_, library)| *library)
        else {
            match mask_comments(source) {
                Some(code) => refused.extend(external_funs(&code).into_iter().map(|line| {
                    format!(
                        "{path}:{line}: an `external fun` outside the `ffi` directories: \
                         neither kotlin_abi.txt nor this test holds it to an export; declare it \
                         in {}",
                        BOUND[0].0
                    )
                })),
                None => refused.push(format!("{path}: a comment or a literal never ends")),
            }
            continue;
        };
        let declared_package = mask_comments(source).and_then(|code| {
            code.lines()
                .map(str::trim)
                .find_map(|line| line.strip_prefix("package "))
                .map(|name| name.trim().to_string())
        });
        if declared_package.as_deref() != Some(PACKAGE) {
            refused.push(format!(
                "{path}: it declares the package {declared_package:?}, not `{PACKAGE}`: JNI \
                 would bind its declarations to other names"
            ));
            continue;
        }
        let declarations = parse(
            source,
            if library == Library::Shipped {
                &shipped_aliases
            } else {
                &test_aliases
            },
        );
        refused.extend(
            declarations
                .refused
                .into_iter()
                .map(|line| format!("{path}:{line}")),
        );
        for (key, signature) in declarations.entries {
            let Some((class, name)) = key.split_once('.') else {
                refused.push(format!("{path}: `{key}` is not `Class.name`"));
                continue;
            };
            let Some((params, returns)) = signature
                .strip_prefix('(')
                .and_then(|rest| rest.rsplit_once("): "))
            else {
                refused.push(format!("{path}: `{key}{signature}` is not read"));
                continue;
            };
            let binding = Binding {
                key: key.clone(),
                file: file_name.to_string(),
                library,
                params: split_top_level(params)
                    .into_iter()
                    .map(str::trim)
                    .filter(|kind| !kind.is_empty())
                    .map(str::to_string)
                    .collect(),
                returns: returns.to_string(),
            };
            let symbol = jni_symbol(PACKAGE, class, name);
            if let Some(earlier) = found.get(&symbol) {
                refused.push(format!(
                    "{path}: `{key}` is declared again, after {}",
                    earlier.file
                ));
            } else {
                found.insert(symbol, binding);
            }
        }
    }
    (found, refused)
}

/// The lines of Kotlin `code` (comments and literals masked) where the word `external` is
/// followed by the word `fun`: on its line, or on the next line when `external` ends its own
/// line with nothing before it but annotations and modifiers (a variable named `external` at
/// the end of a line is not one).
fn external_funs(code: &str) -> Vec<usize> {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let is_fun = |text: &str| text.starts_with("fun") && !text["fun".len()..].starts_with(word);
    let mut lines = Vec::new();
    let mut from = 0;
    while let Some(found) = code[from..].find("external") {
        let at = from + found;
        from = at + "external".len();
        if code[..at].chars().last().is_some_and(word) {
            continue;
        }
        let rest = &code[from..];
        let on_line = rest.trim_start_matches([' ', '\t']);
        let hit = if let Some(next) = on_line.strip_prefix('\n') {
            let line_start = code[..at].rfind('\n').map_or(0, |index| index + 1);
            code[line_start..at]
                .split_whitespace()
                .all(|before| before.starts_with('@') || MODIFIERS.contains(&before))
                && is_fun(next.trim_start())
        } else {
            on_line.len() < rest.len() && is_fun(on_line)
        };
        if hit {
            lines.push(code[..at].matches('\n').count() + 1);
        }
    }
    lines
}

/// What keeps the declarations and the exports from binding one to one, a sentence each.
fn mismatches(
    declared: &BTreeMap<String, Binding>,
    exported: &BTreeMap<String, Export>,
) -> Vec<String> {
    let mut found = Vec::new();
    for (symbol, binding) in declared {
        let key = &binding.key;
        let Some(export) = exported.get(symbol) else {
            found.push(format!(
                "{key} ({}) has no export `{symbol}` in rs-unified-sdk-jni: a call throws \
                 UnsatisfiedLinkError. Export it, or remove the declaration.",
                binding.file
            ));
            continue;
        };
        if binding.library != export.library {
            found.push(format!(
                "{key} ({}) is declared for {}, but `{symbol}` at {} is in {}: move the \
                 declaration, or change the export's `cfg`.",
                binding.file,
                binding.library.describe(),
                export.place,
                export.library.describe()
            ));
        }
        if binding.params.len() != export.params.len() {
            found.push(format!(
                "{key} ({}) passes {} arguments ({}), but `{symbol}` at {} takes {} after the \
                 `JNIEnv` and the receiver ({}).",
                binding.file,
                binding.params.len(),
                binding.params.join(", "),
                export.place,
                export.params.len(),
                export
                    .params
                    .iter()
                    .map(|(_, text)| text.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        } else {
            for (position, (kotlin, (rust, text))) in
                binding.params.iter().zip(&export.params).enumerate()
            {
                let expected = kotlin_jni(kotlin, false);
                if expected != *rust {
                    found.push(format!(
                        "{key} ({}): argument {} is `{kotlin}`, which JNI passes as {}, but \
                         `{symbol}` at {} takes `{text}`.",
                        binding.file,
                        position + 1,
                        spelling(expected),
                        export.place
                    ));
                }
            }
        }
        let expected = kotlin_jni(&binding.returns, true);
        if expected != export.returns.0 {
            found.push(format!(
                "{key} ({}) returns `{}`, which JNI takes as {}, but `{symbol}` at {} returns {}.",
                binding.file,
                binding.returns,
                spelling(expected),
                export.place,
                if export.returns.1.is_empty() {
                    "nothing".to_string()
                } else {
                    format!("`{}`", export.returns.1)
                }
            ));
        }
    }
    for (symbol, export) in exported {
        if !declared.contains_key(symbol) {
            let directories = BOUND
                .iter()
                .filter(|(_, library)| *library == export.library)
                .map(|(directory, _)| *directory)
                .collect::<Vec<_>>()
                .join(" or ");
            found.push(format!(
                "`{symbol}` at {} is exported, but no `external fun` in {directories} declares \
                 it: declare it, or remove the export.",
                export.place
            ));
        }
    }
    found
}

/// Every file under `dir` with the extension `extension`, by its path under `dir`.
fn read_tree(dir: &Path, extension: &str) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(next) = pending.pop() {
        for entry in fs::read_dir(&next).expect("a readable source directory") {
            let path = entry.expect("a readable entry").path();
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().is_some_and(|ext| ext == extension) {
                let relative = path
                    .strip_prefix(dir)
                    .expect("a path under the directory read")
                    .components()
                    .map(|part| part.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                found.insert(
                    relative,
                    fs::read_to_string(&path).expect("a readable source"),
                );
            }
        }
    }
    found
}

/// Every `external fun` of the Kotlin SDK has an export of its name and types in this crate, in
/// the library its source set loads, and every export has its declaration. No count is held: a
/// source either side cannot read fails on its line, and a side read as empty leaves every
/// binding of the other side unmatched.
#[test]
fn should_bind_every_external_fun_to_an_export_of_the_same_types() {
    let (declared, mut refused) = bindings(&read_tree(Path::new(SDK_SOURCES), "kt"));
    let (exported, refused_exports) = exports(&read_tree(Path::new(CRATE_SOURCES), "rs"));
    refused.extend(refused_exports);
    assert!(
        refused.is_empty(),
        "what this test cannot hold a binding to (see kotlin_abi/jni_bindings.rs):\n{}",
        refused.join("\n")
    );
    let mismatches = mismatches(&declared, &exported);
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}

/// One `ffi` source of `main` whose object `Native` holds `body`.
fn native(body: &str) -> String {
    format!("package {PACKAGE}\n\nobject Native {{\n{body}}}\n")
}

/// Where [`native`] is read from.
const MAIN_NATIVE: &str = "main/kotlin/org/dashfoundation/dashsdk/ffi/Native.kt";

/// `files` as the sources [`bindings`] and [`exports`] read.
fn sources(files: &[(&str, &str)]) -> BTreeMap<String, String> {
    files
        .iter()
        .map(|(path, source)| (path.to_string(), source.to_string()))
        .collect()
}

/// The bindings of Kotlin sources, by path under `sdk/src`, failing on any refusal.
fn kotlin(files: &[(&str, &str)]) -> BTreeMap<String, Binding> {
    let (found, refused) = bindings(&sources(files));
    assert!(refused.is_empty(), "{refused:?}");
    found
}

/// The exports of the crate of `files`, by path under `src`, failing on any refusal.
fn rust_files(files: &[(&str, &str)]) -> BTreeMap<String, Export> {
    let (found, refused) = exports(&sources(files));
    assert!(refused.is_empty(), "{refused:?}");
    found
}

/// The exports of a crate that is `lib.rs` alone, failing on any refusal.
fn rust(lib: &str) -> BTreeMap<String, Export> {
    rust_files(&[("lib.rs", lib)])
}

/// The refusals for a crate that is `lib.rs` alone.
fn refusals(lib: &str) -> Vec<String> {
    exports(&sources(&[("lib.rs", lib)])).1
}

/// An export of `Native.name` taking `arguments` after the environment and receiver, returning
/// `returns` (nothing when empty), with `attributes` before it.
fn export(attributes: &str, name: &str, arguments: &str, returns: &str) -> String {
    let returns = if returns.is_empty() {
        String::new()
    } else {
        format!(" -> {returns}")
    };
    format!(
        "{attributes}\npub extern \"system\" fn Java_org_dashfoundation_dashsdk_ffi_Native_{name}(\n    mut env: JNIEnv,\n    _class: JClass,\n{arguments}){returns} {{\n    todo!()\n}}\n"
    )
}

#[test]
fn should_bind_a_declaration_to_its_export_both_ways() {
    let declared = kotlin(&[(
        MAIN_NATIVE,
        &native("    external fun read(handle: Long): Long\n"),
    )]);
    let read = export("#[no_mangle]", "read", "    handle: jlong,\n", "jlong");
    assert!(mismatches(&declared, &rust(&read)).is_empty());

    // A declaration with no export, and an export with no declaration.
    let misnamed = export("#[no_mangle]", "reed", "    handle: jlong,\n", "jlong");
    let found = mismatches(&declared, &rust(&misnamed));
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(found[0].starts_with(
        "Native.read (Native.kt) has no export `Java_org_dashfoundation_dashsdk_ffi_Native_read`"
    ));
    assert!(found[1].starts_with(
        "`Java_org_dashfoundation_dashsdk_ffi_Native_reed` at lib.rs:2 is exported, but no \
         `external fun`"
    ));
}

#[test]
fn should_tell_an_argument_count_type_or_return_that_differs() {
    let read = rust(&export(
        "#[no_mangle]",
        "read",
        "    handle: jlong,\n",
        "jlong",
    ));
    for (declaration, expected) in [
        (
            "    external fun read(handle: Long, other: Long): Long\n",
            "passes 2 arguments (Long, Long), but",
        ),
        (
            "    external fun read(): Long\n",
            "passes 0 arguments (), but",
        ),
        (
            "    external fun read(handle: Int): Long\n",
            "argument 1 is `Int`, which JNI passes as `jint`, but",
        ),
        (
            "    external fun read(handle: Long?): Long\n",
            "argument 1 is `Long?`, which JNI passes as `JObject` or `jobject`, but",
        ),
        (
            "    external fun read(handle: Long)\n",
            "returns `Unit`, which JNI takes as no return type, but",
        ),
        (
            "    external fun read(handle: Long): Long?\n",
            "returns `Long?`, which JNI takes as `JObject` or `jobject`, but",
        ),
    ] {
        let found = mismatches(&kotlin(&[(MAIN_NATIVE, &native(declaration))]), &read);
        assert_eq!(found.len(), 1, "{declaration}: {found:?}");
        assert!(found[0].contains(expected), "{declaration}: {}", found[0]);
    }

    let name = rust(&export("#[no_mangle]", "name", "", "jbyteArray"));
    let found = mismatches(
        &kotlin(&[(MAIN_NATIVE, &native("    external fun name(): String\n"))]),
        &name,
    );
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains(
        "returns `String`, which JNI takes as `JString` or `jstring`, but \
         `Java_org_dashfoundation_dashsdk_ffi_Native_name` at lib.rs:2 returns `jbyteArray`"
    ));
}

/// The ways the exports write their types: lifetimes, `mut`, a path under `jni::sys` or
/// `jni::objects`, `JObject` as the receiver, `unsafe`, and a boxed primitive as an object.
#[test]
fn should_read_the_ways_the_exports_write_their_types() {
    let declared = kotlin(&[(
        MAIN_NATIVE,
        &native(
            "    @Suppress(\"LongParameterList\")\n    external fun all(\n        a: Int,\n        b: String?,\n        c: ByteArray,\n        d: Array<String>,\n        e: Long?,\n        f: Boolean,\n        g: IntArray,\n        h: NativeBridge,\n        i: Short,\n        j: Double,\n    ): Array<ByteArray>?\n",
        ),
    )]);
    let all = rust(
        r#"
#[allow(clippy::too_many_arguments)]
#[cfg(feature = "shielded")]
#[no_mangle]
pub unsafe extern "system" fn Java_org_dashfoundation_dashsdk_ffi_Native_all<'local>(
    mut env: jni::JNIEnv<'local>,
    _this: JObject<'local>,
    a: jni::sys::jint,
    b: JString<'local>,
    c: jni::objects::JByteArray<'local>,
    d: JObjectArray,
    e: JObject,
    f: jboolean,
    g: jintArray,
    h: JObject<'local>,
    i: jshort,
    j: jdouble,
) -> jni::sys::jobjectArray {
    todo!()
}
"#,
    );
    assert!(mismatches(&declared, &all).is_empty());
    assert_eq!(
        all.values().next().map(|found| found.library),
        Some(Library::Shipped)
    );
}

#[test]
fn should_refuse_an_export_written_another_way() {
    let argument = "    handle: jlong,\n";
    for (source, expected) in [
        (export("", "read", argument, "jlong"), "has no `#[no_mangle]`"),
        (
            export("#[no_mangle]", "read", argument, "jlong").replace("\"system\"", "\"C\""),
            "its ABI is \"C\"",
        ),
        (
            export("#[no_mangle]", "read", argument, "jlong").replace("extern \"system\" ", ""),
            "not `extern \"system\"`",
        ),
        (
            export("#[no_mangle]", "read", argument, "jlong").replace("pub ", "pub(crate) "),
            "write it as `pub extern \"system\" fn`",
        ),
        (
            export("#[no_mangle]", "read", argument, "jlong").replace("pub ", ""),
            "write it as `pub extern \"system\" fn`",
        ),
        (
            export("#[unsafe(no_mangle)]", "read", argument, "jlong"),
            "`#[unsafe(no_mangle)]` precedes it",
        ),
        (
            export("#[no_mangle]\n#[inline]", "read", argument, "jlong"),
            "`#[inline]` precedes it",
        ),
        (
            export("#[no_mangle]", "read", argument, "jlong").replace("_read(", "_read<T>("),
            "it takes the generic parameter `T`",
        ),
        (
            export("#[no_mangle]", "read", argument, "Handle"),
            "`Handle` is not a JNI type this test knows",
        ),
        (
            export("#[no_mangle]", "read", "    handle: &jlong,\n", ""),
            "`&jlong` is not a JNI type this test knows",
        ),
        (
            export("#[no_mangle]", "read", argument, "jni::objects::jlong"),
            "`jni::objects::jlong` is not a JNI type",
        ),
        (
            export("#[no_mangle]", "read", argument, "jlong")
                .replace("mut env: JNIEnv", "env: *mut JNIEnv"),
            "its first argument is `*mutJNIEnv`",
        ),
        (
            export("#[no_mangle]", "read", argument, "jlong").replace("_class: JClass", "_class: jlong"),
            "its second argument is `jlong`",
        ),
        (
            "#[no_mangle]\npub extern \"system\" fn Java_org_dashfoundation_dashsdk_ffi_Native_read(\n    mut env: JNIEnv,\n) {}\n"
                .to_string(),
            "does not take the `JNIEnv` and the receiver",
        ),
        (
            format!("mod inner {{\n{}}}\n", export("#[no_mangle]", "read", argument, "jlong")),
            "is defined inside a block",
        ),
        (
            "#[export_name = \"Java_org_dashfoundation_dashsdk_ffi_Native_read\"]\npub extern \"system\" fn read() {}\n"
                .to_string(),
            "`export_name` exports a symbol",
        ),
        (
            "#[no_mangle]\npub extern \"C\" fn helper() {}\n".to_string(),
            "a `no_mangle` that is not the `#[no_mangle]` of an export",
        ),
        (
            "fn caller() {\n    let _ = Java_org_dashfoundation_dashsdk_ffi_Native_gone;\n}\n"
                .to_string(),
            "lib.rs:2: `Java_org_dashfoundation_dashsdk_ffi_Native_gone` names no export",
        ),
        (
            export("#[no_mangle]\n#[cfg(test)]", "read", argument, "jlong"),
            "leaves it out of every library",
        ),
        (
            export("#[no_mangle]\n#[cfg(target_os = \"android\")]", "read", argument, "jlong"),
            "`cfg(target_os = \"android\")` is not a condition this test places",
        ),
        (
            [
                export("#[no_mangle]", "read", argument, "jlong"),
                export("#[no_mangle]", "read", argument, "jlong"),
            ]
            .concat(),
            "is exported again, after lib.rs:2",
        ),
    ] {
        let refused = refusals(&source);
        assert!(
            refused.iter().any(|reason| reason.contains(expected)),
            "{source}\n expected `{expected}` among {refused:?}"
        );
    }
}

/// `JNI_OnLoad` keeps its `#[no_mangle]`, a reference to an export is no export of its own, and
/// a comment or a literal naming one is not read.
#[test]
fn should_read_only_what_exports_a_symbol() {
    let lib = [
        "#[no_mangle]\npub extern \"system\" fn JNI_OnLoad(vm: JavaVM, _reserved: *mut c_void) -> jint {\n    0\n}\n",
        &export("#[no_mangle]", "read", "", ""),
        "/// Calls [`Java_org_dashfoundation_dashsdk_ffi_Native_other`] with `#[no_mangle]`.\n",
        "fn caller() {\n    let _ = Java_org_dashfoundation_dashsdk_ffi_Native_read;\n",
        "    let _ = \"Java_org_dashfoundation_dashsdk_ffi_Native_none #[no_mangle]\";\n",
        "    let _ = r#\"fn Java_org_dashfoundation_dashsdk_ffi_Native_raw\"#;\n    let _ = '\"';\n}\n",
    ]
    .concat();
    assert_eq!(
        rust(&lib).into_keys().collect::<Vec<_>>(),
        vec!["Java_org_dashfoundation_dashsdk_ffi_Native_read".to_string()]
    );
}

/// An export is in the library its `cfg`s, and those of the modules that hold it, build: a
/// feature of the shipped library is shipped, `test-hooks` and `debug_assertions` are the tests'.
#[test]
fn should_place_an_export_in_the_library_its_cfg_builds() {
    for (attributes, library) in [
        ("#[no_mangle]", Library::Shipped),
        (
            "#[cfg(feature = \"shielded\")]\n#[no_mangle]",
            Library::Shipped,
        ),
        (
            "#[cfg(not(feature = \"test-hooks\"))]\n#[no_mangle]",
            Library::Shipped,
        ),
        (
            "#[cfg(feature = \"test-hooks\")]\n#[no_mangle]",
            Library::Tests,
        ),
        ("#[cfg(debug_assertions)]\n#[no_mangle]", Library::Tests),
        (
            "#[cfg(all(feature = \"test-hooks\", feature = \"shielded\"))]\n#[no_mangle]",
            Library::Tests,
        ),
        (
            "#[cfg(any(debug_assertions, feature = \"test-hooks\"))]\n#[no_mangle]",
            Library::Tests,
        ),
    ] {
        let found = rust(&export(attributes, "read", "", ""));
        assert_eq!(
            found
                .values()
                .map(|found| found.library)
                .collect::<Vec<_>>(),
            vec![library],
            "{attributes}"
        );
    }
    let nested = rust_files(&[
        (
            "lib.rs",
            "#[cfg(feature = \"test-hooks\")]\nmod hooks;\npub(crate) mod shipped;\n",
        ),
        ("hooks.rs", "mod inner;\n"),
        ("hooks/inner.rs", &export("#[no_mangle]", "hook", "", "")),
        ("shipped/mod.rs", "mod leaf;\n"),
        ("shipped/leaf.rs", &export("#[no_mangle]", "leaf", "", "")),
    ]);
    let libraries: Vec<_> = nested
        .iter()
        .map(|(symbol, found)| {
            (
                symbol.rsplit('_').next(),
                found.library,
                found.place.as_str(),
            )
        })
        .collect();
    assert_eq!(
        libraries,
        vec![
            (Some("hook"), Library::Tests, "hooks/inner.rs:2"),
            (Some("leaf"), Library::Shipped, "shipped/leaf.rs:2"),
        ]
    );

    // A declaration of `main` bound to an export of the tests' library, and one of
    // `androidTest` bound to a shipped export.
    let test_export = rust(&export(
        "#[cfg(feature = \"test-hooks\")]\n#[no_mangle]",
        "read",
        "",
        "",
    ));
    let found = mismatches(
        &kotlin(&[(MAIN_NATIVE, &native("    external fun read()\n"))]),
        &test_export,
    );
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("is declared for every library the SDK ships, but"));
    let found = mismatches(
        &kotlin(&[(
            "androidTest/kotlin/org/dashfoundation/dashsdk/ffi/Native.kt",
            &native("    external fun read()\n"),
        )]),
        &rust(&export("#[no_mangle]", "read", "", "")),
    );
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("is declared for only the library of the instrumented tests"));
}

/// Every file under `src` is read from `lib.rs` through `mod name;`, and nothing else.
#[test]
fn should_read_every_file_and_only_through_its_module() {
    for (files, expected) in [
        (
            vec![("lib.rs", ""), ("stray.rs", "")],
            "stray.rs: no `mod` declaration reaches it from lib.rs",
        ),
        (
            vec![("lib.rs", "mod missing;\n")],
            "`mod missing;` names no file",
        ),
        (
            vec![("lib.rs", "#[path = \"other.rs\"]\nmod a;\n"), ("a.rs", "")],
            "`#[path=\"other.rs\"]` on `mod a`",
        ),
        (
            vec![("lib.rs", "/* never closed\n")],
            "lib.rs: a block comment never ends",
        ),
    ] {
        let (_, refused) = exports(&sources(&files));
        assert!(
            refused.iter().any(|reason| reason.contains(expected)),
            "expected `{expected}` among {refused:?}"
        );
    }
}

/// The exports a `macro_rules!` defines, named by its `ident` parameters, at each invocation, as
/// `sync_start_stop!` defines them; and the forms of such a macro this test does not read.
#[test]
fn should_read_the_exports_an_export_macro_defines() {
    let definition = r#"
macro_rules! start_stop {
    ($start:ident, $running:ident, $ffi:path) => {
        #[no_mangle]
        pub extern "system" fn $start(mut env: JNIEnv, _class: JClass, handle: jlong) {
            $ffi(handle);
        }

        #[no_mangle]
        pub extern "system" fn $running(
            mut env: JNIEnv,
            _class: JClass,
            handle: jlong,
        ) -> jboolean {
            JNI_FALSE
        }
    };
}
"#;
    let invocation = "\n#[cfg(feature = \"shielded\")]\nstart_stop!(\n    Java_org_dashfoundation_dashsdk_ffi_Native_syncStart,\n    Java_org_dashfoundation_dashsdk_ffi_Native_syncIsRunning,\n    ffi::start,\n);\n";
    let found = rust(&format!("{definition}{invocation}"));
    let declared = kotlin(&[(
        MAIN_NATIVE,
        &native(
            "    external fun syncStart(handle: Long)\n    external fun syncIsRunning(handle: Long): Boolean\n",
        ),
    )]);
    assert_eq!(found.len(), 2);
    assert!(mismatches(&declared, &found).is_empty());
    assert_eq!(
        found["Java_org_dashfoundation_dashsdk_ffi_Native_syncIsRunning"].place,
        "lib.rs:21 (`fn` at line 10)"
    );
    // The macro's return is read: a declaration that differs fails.
    let differs = kotlin(&[(
        MAIN_NATIVE,
        &native("    external fun syncStart(handle: Long)\n    external fun syncIsRunning(handle: Long): Int\n"),
    )]);
    assert_eq!(mismatches(&differs, &found).len(), 1);

    for (source, expected) in [
        (
            format!("{definition}start_stop!(Java_a, Java_b);\n"),
            "it passes 2 arguments to 3 parameters",
        ),
        (
            format!("{definition}start_stop!(Java_a, b::Java_b, ffi::start);\n"),
            "`b::Java_b` names an export, but is not one identifier",
        ),
        (
            format!("{definition}start_stop! {{ Java_a, Java_b, ffi::start }}\n"),
            "write it as `name!(...);`",
        ),
        (
            format!(
                "{definition}fn wrapped() {{\n    start_stop!(Java_a, Java_b, ffi::start);\n}}\n"
            ),
            "it is inside a block",
        ),
        (
            definition.replace("    };\n}", "    };\n    () => {};\n}"),
            "it has more than one rule",
        ),
        (
            definition.replace("$ffi:path", "$($ffi:path),*"),
            "not only `$name:fragment` parameters",
        ),
        (
            definition.replace("$running:ident", "$running:expr"),
            "the export `$running` is not named by an `ident` parameter",
        ),
        (
            definition.replace(
                "fn $start(",
                "fn Java_org_dashfoundation_dashsdk_ffi_Native_fixed(",
            ),
            "`Java_org_dashfoundation_dashsdk_ffi_Native_fixed` is defined inside a block",
        ),
        (
            definition.replace("handle: jlong) {", "handle: $ffi) {"),
            "`$ffi` is not a JNI type this test knows",
        ),
    ] {
        let refused = refusals(&source);
        assert!(
            refused.iter().any(|reason| reason.contains(expected)),
            "{source}\n expected `{expected}` among {refused:?}"
        );
    }
}

/// JNI escapes `_` in a name as `_1`, among others; a declaration's export is looked up under
/// the escaped name.
#[test]
fn should_escape_a_name_as_jni_does() {
    assert_eq!(mangle("readAll2"), "readAll2");
    assert_eq!(mangle("read_all"), "read_1all");
    assert_eq!(mangle("a;b[c"), "a_2b_3c");
    assert_eq!(mangle("é"), "_000e9");
    assert_eq!(mangle("𝄞"), "_0d834_0dd1e");
    assert_eq!(
        jni_symbol(PACKAGE, "Native", "read_all"),
        "Java_org_dashfoundation_dashsdk_ffi_Native_read_1all"
    );
    // The Kotlin reader takes letters and digits only; a binding with `_` is built by hand.
    let declared = BTreeMap::from([(
        jni_symbol(PACKAGE, "Native", "read_all"),
        Binding {
            key: "Native.read_all".to_string(),
            file: "Native.kt".to_string(),
            library: Library::Shipped,
            params: Vec::new(),
            returns: "Unit".to_string(),
        },
    )]);
    assert!(mismatches(
        &declared,
        &rust(&export("#[no_mangle]", "read_1all", "", ""))
    )
    .is_empty());
    assert_eq!(
        mismatches(
            &declared,
            &rust(&export("#[no_mangle]", "read_all", "", ""))
        )
        .len(),
        2
    );
}

/// Only the `ffi` directories of `main`, `androidTest` and `sharedTest` declare entry points, in
/// the package `org.dashfoundation.dashsdk.ffi`; an `external fun` anywhere else fails, and the
/// word `external` used otherwise does not.
#[test]
fn should_hold_only_the_ffi_directories_to_exports() {
    let found = kotlin(&[
        (
            "sharedTest/kotlin/org/dashfoundation/dashsdk/ffi/Hook.kt",
            &native("    external fun hook()\n"),
        ),
        (
            "main/kotlin/org/dashfoundation/dashsdk/wallet/Wallet.kt",
            "package org.dashfoundation.dashsdk.wallet\n\n// An external fun in a comment.\nclass Wallet(val external: Boolean) {\n    val text = \"external fun ${\"in\"} a template\"\n    fun `calls the external fun`() = external\n    fun each(all: List<Boolean>) { for (external in all) println(external) }\n}\n",
        ),
    ]);
    assert_eq!(
        found
            .values()
            .map(|binding| (binding.key.as_str(), binding.library))
            .collect::<Vec<_>>(),
        vec![("Native.hook", Library::Tests)]
    );
    for (path, source, expected) in [
        (
            "main/kotlin/org/dashfoundation/dashsdk/wallet/Wallet.kt",
            "package org.dashfoundation.dashsdk.wallet\n\nobject Wallet {\n    @JvmStatic\n    external\n    fun read(): Long\n}\n",
            "main/kotlin/org/dashfoundation/dashsdk/wallet/Wallet.kt:5: an `external fun` outside \
             the `ffi` directories",
        ),
        (
            "main/kotlin/org/dashfoundation/dashsdk/ffi/inner/Inner.kt",
            "package org.dashfoundation.dashsdk.ffi.inner\n\nobject Inner {\n    external fun read(): Long\n}\n",
            "Inner.kt:4: an `external fun` outside the `ffi` directories",
        ),
        (
            "test/kotlin/org/dashfoundation/dashsdk/ffi/Host.kt",
            "package org.dashfoundation.dashsdk.ffi\n\nobject Host {\n    external fun read(): Long\n}\n",
            "Host.kt:4: an `external fun` outside the `ffi` directories",
        ),
        (
            MAIN_NATIVE,
            "package org.dashfoundation.dashsdk\n\nobject Native {\n    external fun read(): Long\n}\n",
            "it declares the package Some(\"org.dashfoundation.dashsdk\")",
        ),
        (
            "androidTest/kotlin/org/dashfoundation/dashsdk/ffi/Native.kt",
            "object Native {\n    external fun read(): Long\n}\n",
            "it declares the package None",
        ),
    ] {
        let (_, refused) = bindings(&sources(&[(path, source)]));
        assert!(
            refused.iter().any(|reason| reason.contains(expected)),
            "{path}: expected `{expected}` among {refused:?}"
        );
    }
}

/// Comments and literals are masked, a string's quotes kept, and a lifetime kept.
#[test]
fn should_mask_rust_comments_and_literals_but_not_lifetimes() {
    let source = "fn f<'a>(x: &'a str) -> char { /* a /* nested */ } */ let _ = \"q\\\"}\"; let _ = r#\"\"}\"#; let _ = b'}'; let _ = '\\''; 'x' } // }\n";
    let code = mask_rust(source).expect("every literal ends");
    assert_eq!(code.len(), source.len());
    assert_eq!(
        code.split_whitespace().collect::<Vec<_>>().join(" "),
        "fn f<'a>(x: &'a str) -> char { let _ = \" \"; let _ = ; let _ = b ; let _ = ; }"
    );
    let tokens = lex(source, &code).expect("balanced braces");
    assert!(tokens.iter().any(|token| token.text == "\"q\\\"}\""));
    assert_eq!(tokens.iter().filter(|token| token.text == "'a").count(), 2);
    assert_eq!(
        tokens.last().map(|token| (token.text, token.depth)),
        Some(("}", 0))
    );
    for (source, expected) in [
        ("/* open", "a block comment never ends"),
        ("let _ = \"open;", "a string never ends"),
        ("let _ = r#\"open\";", "a raw string never ends"),
    ] {
        assert_eq!(mask_rust(source), Err(expected.to_string()), "{source}");
    }
    assert!(lex("}", "}").is_err());
    assert!(lex("{", "{").is_err());
}
