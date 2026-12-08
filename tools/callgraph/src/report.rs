//! Names, the gated-crate rule, and the baseline line formats.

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
/// (`<T as klisp::budget::Budget>::charge`): code that holds a `dyn` of that
/// trait can call it through a vtable built downstream, where this IR never
/// shows its address.
pub fn implements_gated_trait(name: &str, crates: &[String]) -> bool {
    let Some(header) = name.strip_prefix('<') else {
        return false;
    };
    let mut depth = 0usize;
    let mut previous = ' ';
    for (at, c) in header.char_indices() {
        match c {
            '<' | '(' | '[' => depth += 1,
            '>' if previous == '-' => {}
            '>' if depth == 0 => return false,
            '>' | ')' | ']' => depth -= 1,
            ' ' if depth == 0 && header[at..].starts_with(" as ") => {
                return owned_by_crate(&header[at + 4..], crates);
            }
            _ => {}
        }
        previous = c;
    }
    false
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
        for name in [
            "<klisp_capi::limits::HostBudget as klisp::budget::Budget>::charge",
            "<alloc::vec::Vec<u8> as klisp::io::Sink<u8>>::push",
            "<<klisp::A as core::ops::Deref>::Target as klisp_capi::T>::m",
        ] {
            assert!(implements_gated_trait(name, &gated()), "{name}");
        }
        for name in [
            "<klisp::types::Type as core::clone::Clone>::clone",
            "<klisp::eval::Machine>::alloc",
            "klisp::budget::Budget::charge",
            "<core::option::Option<klisp::Hint> as core::fmt::Debug>::fmt",
        ] {
            assert!(!implements_gated_trait(name, &gated()), "{name}");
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
}
