//! One refusal of a typed update rule, named by where it is written.
//!
//! The typed update check judges an update of a contract held as typed definitions
//! (`DataContract::validate_update_from_definitions`). Every refusal it makes of what a
//! contract is written as goes through
//! [`refuses`] or [`refuses_at`], which outside tests return what they are given. Under test
//! they also record the rule as applied, and leave out the one rule a test names: the tests of
//! the contract's typed update check (`methods/validate_update/definitions/tests.rs`) run
//! every pair of contracts once with each rule left out, and require that each rule alone
//! changes the verdict of some pair against the checks that read the schemas.

use std::panic::Location;

/// Where a rule is written.
pub(in crate::data_contract) type RuleSite = &'static Location<'static>;

/// Whether the rule written at `site` refuses, which `refuses` says: `keyword` is the keyword
/// of the grammar the rule judges, empty for a rule of no single keyword, and `case` tells
/// apart the refusals one line makes (a keyword added, removed or changed). The tests name a
/// rule by its keyword and its case, so its name stays when its line is reworded.
#[inline]
pub(in crate::data_contract) fn refuses_at(
    site: RuleSite,
    keyword: &'static str,
    case: &'static str,
    refuses: bool,
) -> bool {
    #[cfg(test)]
    {
        harness::judged(site, keyword, case, refuses)
    }
    #[cfg(not(test))]
    {
        let _ = (site, keyword, case);
        refuses
    }
}

/// Whether the rule written where this is called refuses, which `refuses` says.
#[track_caller]
#[inline]
pub(in crate::data_contract) fn refuses(refuses: bool) -> bool {
    refuses_at(Location::caller(), "", "", refuses)
}

/// [`refuses`], for a rule the tests name: `name` names it there, and stays when the line the
/// rule is written on is reworded. A rule the tests list by name, as one no pair of contracts
/// needs, is written with this.
#[track_caller]
#[inline]
pub(in crate::data_contract) fn refuses_as(name: &'static str, refuses: bool) -> bool {
    refuses_at(Location::caller(), "", name, refuses)
}

#[cfg(test)]
pub(in crate::data_contract) mod harness {
    use super::RuleSite;
    use std::cell::{Cell, RefCell};
    use std::collections::BTreeMap;

    /// A rule: the file, line and column it is written at, which of its refusals, and the
    /// keyword it judges, empty for a rule of no single keyword.
    pub(in crate::data_contract) type Rule = (&'static str, u32, u32, &'static str, &'static str);

    /// How often a rule was asked, and how often it refused.
    #[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
    pub(in crate::data_contract) struct Asked {
        pub(in crate::data_contract) held: usize,
        pub(in crate::data_contract) refused: usize,
    }

    thread_local! {
        /// The rules asked on this thread since [`forget`].
        static RULES_ASKED: RefCell<BTreeMap<Rule, Asked>> =
            const { RefCell::new(BTreeMap::new()) };
        /// The rule left out on this thread.
        static RULE_LEFT_OUT: Cell<Option<Rule>> = const { Cell::new(None) };
    }

    pub(super) fn judged(
        site: RuleSite,
        keyword: &'static str,
        case: &'static str,
        refuses: bool,
    ) -> bool {
        let rule = (site.file(), site.line(), site.column(), case, keyword);
        RULES_ASKED.with(|asked| {
            let mut asked = asked.borrow_mut();
            let asked = asked.entry(rule).or_default();
            if refuses {
                asked.refused += 1;
            } else {
                asked.held += 1;
            }
        });
        refuses && RULE_LEFT_OUT.get() != Some(rule)
    }

    /// The rules asked on this thread since the last call, which this forgets.
    pub(in crate::data_contract) fn take_asked() -> BTreeMap<Rule, Asked> {
        RULES_ASKED.with(|asked| std::mem::take(&mut *asked.borrow_mut()))
    }

    /// Runs `check` with `rule` left out.
    pub(in crate::data_contract) fn without<T>(rule: Rule, check: impl FnOnce() -> T) -> T {
        RULE_LEFT_OUT.set(Some(rule));
        let checked = check();
        RULE_LEFT_OUT.set(None);
        checked
    }
}
