//! Names, the gated-crate rule, and the baseline line formats.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// The demangled symbol without hashes or crate disambiguators, so a name is
/// the same across builds, crates and machines. The mangling orders a `dyn`
/// type's auto traits by target-dependent ids, so they are sorted.
pub fn normalized_name(symbol: &str) -> String {
    canonical_dyn(&format!("{:#}", rustc_demangle::demangle(symbol)))
}

const AUTO_TRAITS: [&str; 6] = [
    "Send",
    "Sync",
    "Unpin",
    "UnwindSafe",
    "RefUnwindSafe",
    "Freeze",
];

/// Sorts the bounds of every `dyn` type in `name`, nested ones included,
/// keeping a principal trait first.
pub fn canonical_dyn(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut rest = name;
    while let Some(at) = rest.find("dyn ") {
        let starts_word = rest[..at]
            .chars()
            .next_back()
            .is_none_or(|before| !(before.is_ascii_alphanumeric() || before == '_'));
        out.push_str(&rest[..at + 4]);
        rest = &rest[at + 4..];
        if !starts_word {
            continue;
        }
        let end = bounds_end(rest);
        let mut bounds: Vec<String> = split_bounds(&rest[..end])
            .into_iter()
            .map(canonical_dyn)
            .collect();
        let first_sorted = usize::from(!is_auto_trait(&bounds[0]));
        bounds[first_sorted..].sort();
        out.push_str(&bounds.join(" + "));
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

fn is_auto_trait(bound: &str) -> bool {
    !bound.contains('<') && AUTO_TRAITS.contains(&bound.rsplit("::").next().unwrap_or(bound))
}

fn bounds_end(text: &str) -> usize {
    let mut depth = 0usize;
    let mut previous = ' ';
    for (at, c) in text.char_indices() {
        match c {
            '<' | '(' | '[' | '{' => depth += 1,
            '>' if previous == '-' => {}
            '>' | ')' | ']' | '}' | ',' | ';' if depth == 0 => return at,
            '>' | ')' | ']' | '}' => depth -= 1,
            ' ' if depth == 0 && text[at..].starts_with(" as ") => return at,
            _ => {}
        }
        previous = c;
    }
    text.len()
}

fn split_bounds(text: &str) -> Vec<&str> {
    let mut bounds = Vec::new();
    let mut depth = 0usize;
    let mut start = 0;
    let mut previous = ' ';
    for (at, c) in text.char_indices() {
        match c {
            '<' | '(' | '[' | '{' => depth += 1,
            '>' if previous == '-' => {}
            '>' | ')' | ']' | '}' => depth = depth.saturating_sub(1),
            '+' if depth == 0 && previous == ' ' && text[at..].starts_with("+ ") => {
                bounds.push(&text[start..at - 1]);
                start = at + 2;
            }
            _ => {}
        }
        previous = c;
    }
    bounds.push(&text[start..]);
    bounds
}

/// True when a path of one of `crates` occurs in `name`: as the item's own
/// path (`klisp::types::unify`, `<klisp::types::Type as Clone>::clone`) or as
/// a generic argument (`core::ptr::drop_glue::<klisp::types::Type>`).
pub fn mentions_crate(name: &str, crates: &[String]) -> bool {
    crates.iter().any(|krate| {
        let path = format!("{krate}::");
        name.match_indices(&path).any(|(at, _)| {
            name[..at]
                .chars()
                .next_back()
                .is_none_or(|before| !(before.is_ascii_alphanumeric() || before == '_'))
        })
    })
}

/// True when `name` is an item of one of `crates` rather than a foreign item
/// instantiated with its types: `klisp::eval::run`, `<klisp::value::Value>::len`.
pub fn owned_by_crate(name: &str, crates: &[String]) -> bool {
    let path = name.strip_prefix('<').unwrap_or(name);
    crates
        .iter()
        .any(|krate| path.starts_with(&format!("{krate}::")))
}

/// True when `name` is a method of a trait owned by one of `crates`
/// (`<T as klisp::budget::Budget>::charge`) that may have a vtable built
/// downstream. When `pub_traits` lists the `pub trait` names for the trait's
/// owning crate, crate-private traits are excluded (downstream crates cannot
/// build vtables for them; any internal coercion is already caught via
/// `address` and reference edges).
pub fn implements_public_gated_trait(
    name: &str,
    crates: &[String],
    pub_traits: &BTreeMap<String, BTreeSet<String>>,
) -> bool {
    let Some((krate, trait_ident)) = gated_trait_ident(name, crates) else {
        return false;
    };
    match pub_traits.get(krate) {
        Some(allowed) => allowed.contains(trait_ident),
        None => true,
    }
}

fn gated_trait_ident<'a>(name: &'a str, crates: &'a [String]) -> Option<(&'a str, &'a str)> {
    let header = name.strip_prefix('<')?;
    let mut depth = 0usize;
    let mut previous = ' ';
    let mut trait_start = None;
    let mut trait_end = None;
    for (at, c) in header.char_indices() {
        match c {
            '<' | '(' | '[' => depth += 1,
            '>' if previous == '-' => {}
            '>' if depth == 0 => {
                trait_end = Some(at);
                break;
            }
            '>' | ')' | ']' => depth -= 1,
            ' ' if depth == 0 && trait_start.is_none() && header[at..].starts_with(" as ") => {
                trait_start = Some(at + 4);
            }
            _ => {}
        }
        previous = c;
    }
    let trait_path = &header[trait_start?..trait_end?];
    let without_generics = trait_path.split('<').next().unwrap_or(trait_path);
    let krate = crates
        .iter()
        .find(|k| without_generics.starts_with(&format!("{k}::")))?;
    let ident = without_generics.rsplit("::").next()?;
    Some((krate.as_str(), ident))
}

/// Collects every unrestricted `pub trait` / `pub unsafe trait` name under `dir`.
pub fn pub_traits_in_dir(dir: &Path) -> Result<BTreeSet<String>, String> {
    let mut traits = BTreeSet::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(path) = pending.pop() {
        let entries =
            std::fs::read_dir(&path).map_err(|error| format!("{}: {error}", path.display()))?;
        for entry in entries {
            let entry = entry.map_err(|error| format!("{}: {error}", path.display()))?;
            let child = entry.path();
            if child.is_dir() {
                pending.push(child);
            } else if child.extension().is_some_and(|ext| ext == "rs") {
                let source = std::fs::read_to_string(&child)
                    .map_err(|error| format!("{}: {error}", child.display()))?;
                traits.extend(pub_traits_in_source(&source));
            }
        }
    }
    Ok(traits)
}

/// Extracts unrestricted `pub trait <Ident>` and `pub unsafe trait <Ident>` names
/// from Rust source, ignoring comments, strings, and restricted `pub(...)` traits.
pub fn pub_traits_in_source(source: &str) -> BTreeSet<String> {
    let mut traits = BTreeSet::new();
    let bytes = source.as_bytes();
    let mut i = 0;
    let mut block_comment = 0usize;
    let mut tokens: Vec<&str> = Vec::new();
    while i < bytes.len() {
        if block_comment > 0 {
            if bytes[i..].starts_with(b"/*") {
                block_comment += 1;
                i += 2;
            } else if bytes[i..].starts_with(b"*/") {
                block_comment -= 1;
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if bytes[i..].starts_with(b"//") {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if bytes[i..].starts_with(b"/*") {
            block_comment = 1;
            i += 2;
            continue;
        }
        if bytes[i] == b'\'' {
            if i + 3 < bytes.len() && bytes[i + 1] == b'\\' && bytes[i + 3] == b'\'' {
                i += 4;
                continue;
            }
            if i + 2 < bytes.len() && bytes[i + 1] != b'\\' && bytes[i + 2] == b'\'' {
                i += 3;
                continue;
            }
        }
        if bytes[i] == b'"' {
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i += 2;
                } else if bytes[i] == b'"' {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            let start = i;
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            tokens.push(&source[start..i]);
            continue;
        }
        if !bytes[i].is_ascii_whitespace() {
            tokens.push(&source[i..i + 1]);
        }
        i += 1;
    }
    let mut idx = 0;
    while idx + 2 < tokens.len() {
        if tokens[idx] == "pub" {
            if tokens[idx + 1] == "trait" && is_ident(tokens[idx + 2]) {
                traits.insert(tokens[idx + 2].to_string());
                idx += 3;
                continue;
            }
            if idx + 3 < tokens.len()
                && tokens[idx + 1] == "unsafe"
                && tokens[idx + 2] == "trait"
                && is_ident(tokens[idx + 3])
            {
                traits.insert(tokens[idx + 3].to_string());
                idx += 4;
                continue;
            }
        }
        idx += 1;
    }
    traits
}

fn is_ident(token: &str) -> bool {
    let mut chars = token.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// One line per member, `<key>\t<member>`, sorted. The key names the cycle:
/// its smallest member owned by a gated crate, else its smallest member.
pub fn cycle_lines(cycles: &[Vec<&str>], crates: &[String]) -> Vec<String> {
    let mut lines: Vec<String> = cycles
        .iter()
        .flat_map(|members| {
            let key = members
                .iter()
                .find(|member| owned_by_crate(member, crates))
                .unwrap_or(&members[0]);
            members.iter().map(move |member| format!("{key}\t{member}"))
        })
        .collect();
    lines.sort_unstable();
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gated() -> Vec<String> {
        vec!["klisp".to_string(), "klisp_capi".to_string()]
    }

    #[test]
    fn given_an_item_path_or_a_generic_argument_of_a_gated_crate_then_it_is_mentioned() {
        for name in [
            "klisp::types::unify",
            "<klisp::types::Type as core::clone::Clone>::clone",
            "core::ptr::drop_glue::<klisp::types::Type>",
            "<alloc::vec::Vec<klisp_capi::Handle> as core::ops::drop::Drop>::drop",
            "klisp::typer::infer::{closure#0}",
        ] {
            assert!(mentions_crate(name, &gated()), "{name}");
        }
    }

    #[test]
    fn given_only_std_or_a_crate_with_a_longer_name_then_it_is_not_mentioned() {
        for name in [
            "core::fmt::write",
            "core::ptr::drop_glue::<alloc::string::String>",
            "myklisp::walk",
            "klisp_spec::run",
        ] {
            assert!(!mentions_crate(name, &gated()), "{name}");
        }
    }

    #[test]
    fn given_v0_and_legacy_symbols_when_normalized_then_hashes_are_gone() {
        assert_eq!(
            normalized_name("_RNvNtCsiTD8SjSNAi6_5klisp5types5unify"),
            "klisp::types::unify"
        );
        assert_eq!(
            normalized_name("_ZN5klisp5types5unify17h0123456789abcdefE"),
            "klisp::types::unify"
        );
        assert_eq!(
            normalized_name("rust_eh_personality"),
            "rust_eh_personality"
        );
    }

    #[test]
    fn given_auto_traits_in_either_order_when_normalized_then_send_comes_first() {
        let darwin = "core::ptr::drop_glue::<dyn core::ops::function::Fn<()> + core::marker::Sync + core::marker::Send>";
        let linux = "core::ptr::drop_glue::<dyn core::ops::function::Fn<()> + core::marker::Send + core::marker::Sync>";
        assert_eq!(normalized_name(darwin), linux);
        assert_eq!(normalized_name(linux), linux);
    }

    #[test]
    fn given_any_auto_trait_order_when_canonicalized_then_the_principal_stays_first_and_the_rest_sort(
    ) {
        assert_eq!(
            canonical_dyn("<alloc::boxed::Box<dyn a::Tr<(fn(u8) -> u8,), Output = x::Y<z::W>> + core::panic::unwind_safe::UnwindSafe + core::marker::Unpin + core::marker::Send> as q::Q>::f"),
            "<alloc::boxed::Box<dyn a::Tr<(fn(u8) -> u8,), Output = x::Y<z::W>> + core::marker::Send + core::marker::Unpin + core::panic::unwind_safe::UnwindSafe> as q::Q>::f"
        );
        assert_eq!(
            canonical_dyn("f::<dyn core::marker::Sync + core::marker::Send, dyn core::any::Any + core::marker::Sync + core::marker::Send>"),
            "f::<dyn core::marker::Send + core::marker::Sync, dyn core::any::Any + core::marker::Send + core::marker::Sync>"
        );
        assert_eq!(
            canonical_dyn("<dyn o::Outer<i::In<dyn core::any::Any + core::marker::Sync + core::marker::Send>> + core::marker::Sync + core::marker::Send as t::T>::m"),
            "<dyn o::Outer<i::In<dyn core::any::Any + core::marker::Send + core::marker::Sync>> + core::marker::Send + core::marker::Sync as t::T>::m"
        );
        assert_eq!(
            canonical_dyn("<dyn core::any::Any>::downcast_ref::<&str>"),
            "<dyn core::any::Any>::downcast_ref::<&str>"
        );
    }

    #[test]
    fn given_cycles_when_formatted_then_each_member_line_carries_the_smallest_member() {
        let cycles = vec![vec!["c"], vec!["a", "b"]];
        assert_eq!(cycle_lines(&cycles, &gated()), vec!["a\ta", "a\tb", "c\tc"]);
    }

    #[test]
    fn given_a_cycle_through_std_glue_when_formatted_then_the_key_is_its_smallest_gated_item() {
        let cycles = vec![vec![
            "<<alloc::vec::Vec<klisp::types::Type> as core::ops::drop::Drop>>::drop",
            "<klisp::types::Type as core::clone::Clone>::clone",
            "core::ptr::drop_glue::<klisp::types::Type>",
            "klisp::types::walk",
        ]];
        let lines = cycle_lines(&cycles, &gated());
        assert!(
            lines.iter().all(|line| line.starts_with("<klisp::types::Type as core::clone::Clone>::clone\t")),
            "{lines:?}"
        );
    }

    #[test]
    fn given_methods_of_gated_traits_when_checked_then_only_they_are_dyn_callable() {
        let empty = BTreeMap::new();
        for name in [
            "<klisp_capi::limits::HostBudget as klisp::budget::Budget>::charge",
            "<alloc::vec::Vec<u8> as klisp::io::Sink<u8>>::push",
            "<<klisp::A as core::ops::Deref>::Target as klisp_capi::T>::m",
        ] {
            assert!(
                implements_public_gated_trait(name, &gated(), &empty),
                "{name}"
            );
        }
        for name in [
            "<klisp::types::Type as core::clone::Clone>::clone",
            "<klisp::eval::Machine>::alloc",
            "klisp::budget::Budget::charge",
            "<core::option::Option<klisp::Hint> as core::fmt::Debug>::fmt",
        ] {
            assert!(
                !implements_public_gated_trait(name, &gated(), &empty),
                "{name}"
            );
        }
    }

    #[test]
    fn given_names_when_checked_for_ownership_then_only_gated_items_are_owned() {
        assert!(owned_by_crate("klisp::eval::run", &gated()));
        assert!(owned_by_crate("<klisp::value::Value>::len", &gated()));
        assert!(owned_by_crate(
            "<klisp_capi::Handle as core::ops::drop::Drop>::drop",
            &gated()
        ));
        assert!(!owned_by_crate(
            "core::ptr::drop_glue::<klisp::types::Type>",
            &gated()
        ));
        assert!(!owned_by_crate(
            "<alloc::vec::Vec<klisp::types::Type>>::push",
            &gated()
        ));
    }

    #[test]
    fn given_rust_source_when_scanning_pub_traits_then_only_unrestricted_pub_traits_are_found() {
        let src = r#"
            pub trait Budget { fn charge(&self); }
            pub unsafe trait RawSink { fn write(&self); }
            pub(crate) trait ValueWriter<'a> {}
            pub(super) trait SuperOnly {}
            trait Private {}
            // pub trait CommentedOut {}
            /* pub trait BlockCommented {} */
            const S: &str = "pub trait InsideString {}";
        "#;
        let found = pub_traits_in_source(src);
        assert_eq!(
            found,
            BTreeSet::from(["Budget".to_string(), "RawSink".to_string()])
        );
    }

    #[test]
    fn given_pub_trait_allowlist_when_checking_dyn_impl_then_crate_private_traits_are_filtered() {
        let pub_traits =
            BTreeMap::from([("klisp".to_string(), BTreeSet::from(["Budget".to_string()]))]);
        assert!(implements_public_gated_trait(
            "<klisp_capi::limits::HostBudget as klisp::budget::Budget>::charge",
            &gated(),
            &pub_traits
        ));
        assert!(!implements_public_gated_trait(
            "<klisp::artifact::ConstText as klisp::edn_codec::ValueWriter>::open",
            &gated(),
            &pub_traits
        ));
    }
}
