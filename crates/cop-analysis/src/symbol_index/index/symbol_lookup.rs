use std::collections::{BTreeMap, BTreeSet};

use super::resolution::ResolveState;
use crate::symbol_index::{SymbolIndexSupport, SymbolRecord};

pub(super) struct SymbolLookup<'a> {
    symbols: &'a [SymbolRecord],
    resolution_symbols: &'a [SymbolRecord],
    extern_prelude_crates: &'a BTreeMap<usize, BTreeSet<String>>,
}

impl<'a> SymbolLookup<'a> {
    pub(super) fn new(
        symbols: &'a [SymbolRecord],
        resolution_symbols: &'a [SymbolRecord],
        extern_prelude_crates: &'a BTreeMap<usize, BTreeSet<String>>,
    ) -> Self {
        Self {
            symbols,
            resolution_symbols,
            extern_prelude_crates,
        }
    }

    pub(super) fn find_symbol(
        &self,
        state: &ResolveState<'_>,
        namespace: &[String],
        name: &str,
    ) -> Result<Option<&SymbolRecord>, ()> {
        Ok(self
            .find_symbol_candidates(state, namespace, name)?
            .into_iter()
            .next())
    }

    fn find_symbol_candidates(
        &self,
        state: &ResolveState<'_>,
        namespace: &[String],
        name: &str,
    ) -> Result<Vec<&SymbolRecord>, ()> {
        for depth in (0..=namespace.len()).rev() {
            let scope = &namespace[..depth];
            let candidates = self
                .symbols
                .iter()
                .chain(self.resolution_symbols)
                .filter(|symbol| {
                    symbol.context_index() == state.context_index
                        && symbol.namespace() == scope
                        && SymbolIndexSupport::identifier_name(symbol.name())
                            == SymbolIndexSupport::identifier_name(name)
                        && SymbolIndexSupport::symbol_matches_namespace(
                            symbol.kind(),
                            state.path_namespace,
                        )
                        && SymbolIndexSupport::conditions_may_coexist(
                            symbol.cfg_condition(),
                            state.query_condition.as_deref(),
                        )
                })
                .collect::<Vec<_>>();
            if candidates.is_empty() {
                continue;
            }
            if candidates.iter().enumerate().any(|(index, candidate)| {
                candidates.iter().skip(index + 1).any(|other| {
                    SymbolIndexSupport::conditions_may_coexist(
                        candidate.cfg_condition(),
                        other.cfg_condition(),
                    )
                })
            }) {
                return Err(());
            }
            return Ok(candidates);
        }
        Ok(Vec::new())
    }

    pub(super) fn self_reexported_external_crate(
        &self,
        candidate: &SymbolRecord,
        context_index: usize,
    ) -> Option<String> {
        if !candidate.namespace().is_empty() {
            return None;
        }
        let name = SymbolIndexSupport::identifier_name(candidate.name());
        let target_path = candidate.target_path()?;
        let target = if target_path.first().is_some_and(|segment| segment == "::") {
            &target_path[1..]
        } else {
            target_path
        };
        if target.len() != 1 || SymbolIndexSupport::identifier_name(&target[0]) != name {
            return None;
        }
        self.extern_prelude_crates
            .get(&context_index)
            .filter(|crates| crates.contains(name))
            .map(|_| name.to_owned())
    }
}
