use std::path::PathBuf;

const EXPANSION_ITEM_LIMIT: usize = 20_000;

const EXPANSION_RECORD_LIMIT: usize = 10_000;
const EXPANSION_OVERLAY_ITEM_LIMIT: usize = 20_000;
const EXPANSION_OUTPUT_BYTE_LIMIT: usize = 8_000_000;
const EXPANSION_OUTPUT_TOKEN_LIMIT: usize = 160_000;
const EXPANSION_OPERATION_LIMIT: usize = 1_000_000;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct ExpansionBudget {
    expansion_calls: usize,
    output_bytes: usize,
    output_tokens: usize,
    operations: usize,
    overlay_items: usize,
}

impl ExpansionBudget {
    pub(super) fn item_limit() -> usize {
        EXPANSION_ITEM_LIMIT
    }

    pub(super) fn item_count_within_limit(item_count: usize) -> bool {
        item_count <= EXPANSION_ITEM_LIMIT
    }

    pub(super) fn can_start(&self) -> bool {
        self.expansion_calls < EXPANSION_RECORD_LIMIT
            && self.output_bytes < EXPANSION_OUTPUT_BYTE_LIMIT
            && self.output_tokens < EXPANSION_OUTPUT_TOKEN_LIMIT
            && self.operations < EXPANSION_OPERATION_LIMIT
            && self.overlay_items < EXPANSION_OVERLAY_ITEM_LIMIT
    }

    pub(super) fn begin_call(&mut self) -> bool {
        if !self.can_start() {
            return false;
        }
        self.expansion_calls += 1;
        true
    }

    pub(super) fn charge(
        &mut self,
        output_bytes: usize,
        output_tokens: usize,
        operations: usize,
        overlay_items: usize,
    ) -> bool {
        let within_output_budget = self.output_bytes.saturating_add(output_bytes)
            <= EXPANSION_OUTPUT_BYTE_LIMIT
            && self.output_tokens.saturating_add(output_tokens) <= EXPANSION_OUTPUT_TOKEN_LIMIT
            && self.operations.saturating_add(operations) <= EXPANSION_OPERATION_LIMIT;
        let within_overlay_budget =
            self.overlay_items.saturating_add(overlay_items) <= EXPANSION_OVERLAY_ITEM_LIMIT;
        self.output_bytes = self.output_bytes.saturating_add(output_bytes);
        self.output_tokens = self.output_tokens.saturating_add(output_tokens);
        self.operations = self.operations.saturating_add(operations);
        if within_output_budget {
            self.overlay_items = self.overlay_items.saturating_add(overlay_items);
        }
        within_output_budget && within_overlay_budget
    }

    pub(crate) fn release_overlay_items(&mut self, item_count: usize) {
        self.overlay_items = self.overlay_items.saturating_sub(item_count);
    }

    pub(super) fn remaining_output_bytes(&self) -> usize {
        EXPANSION_OUTPUT_BYTE_LIMIT.saturating_sub(self.output_bytes)
    }

    pub(super) fn remaining_output_tokens(&self) -> usize {
        EXPANSION_OUTPUT_TOKEN_LIMIT.saturating_sub(self.output_tokens)
    }

    pub(super) fn remaining_operations(&self) -> usize {
        EXPANSION_OPERATION_LIMIT.saturating_sub(self.operations)
    }
}

pub(super) struct ExpansionIdentity<'a> {
    macro_identity: &'a str,
    context_index: usize,
    compilation_unit_id: &'a str,
    target_name: &'a str,
    target_triple: &'a str,
    source_instance: usize,
    callsite_start: usize,
    callsite_end: usize,
    scope_node_id: usize,
}

pub(super) struct ExpansionIdentityData<'a> {
    pub(super) macro_identity: &'a str,
    pub(super) context_index: usize,
    pub(super) compilation_unit_id: &'a str,
    pub(super) target_name: &'a str,
    pub(super) target_triple: &'a str,
    pub(super) source_instance: usize,
    pub(super) callsite_start: usize,
    pub(super) callsite_end: usize,
    pub(super) scope_node_id: usize,
}

impl<'a> ExpansionIdentity<'a> {
    pub(super) fn new(data: ExpansionIdentityData<'a>) -> Self {
        Self {
            macro_identity: data.macro_identity,
            context_index: data.context_index,
            compilation_unit_id: data.compilation_unit_id,
            target_name: data.target_name,
            target_triple: data.target_triple,
            source_instance: data.source_instance,
            callsite_start: data.callsite_start,
            callsite_end: data.callsite_end,
            scope_node_id: data.scope_node_id,
        }
    }

    pub(super) fn stable_id(&self) -> String {
        format!(
            "{}:{}|context:{}|unit:{}:{}|target:{}:{}|triple:{}:{}|source:{}|{}..{}|scope:{}",
            self.macro_identity.len(),
            self.macro_identity,
            self.context_index,
            self.compilation_unit_id.len(),
            self.compilation_unit_id,
            self.target_name.len(),
            self.target_name,
            self.target_triple.len(),
            self.target_triple,
            self.source_instance,
            self.callsite_start,
            self.callsite_end,
            self.scope_node_id
        )
    }
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct CallsiteKey {
    pub(crate) file_path: PathBuf,
    pub(crate) start: usize,
    pub(crate) end: usize,
}

#[cfg(test)]
#[test]
fn expansion_budget_limits_cumulative_bytes_tokens_and_operations() {
    let mut byte_budget = ExpansionBudget::default();
    assert!(byte_budget.begin_call());
    assert!(byte_budget.charge(EXPANSION_OUTPUT_BYTE_LIMIT - 1, 0, 0, 0));
    assert!(byte_budget.begin_call());
    assert!(!byte_budget.charge(2, 0, 0, 0));

    let mut token_budget = ExpansionBudget::default();
    assert!(token_budget.begin_call());
    assert!(token_budget.charge(0, EXPANSION_OUTPUT_TOKEN_LIMIT - 1, 0, 0));
    assert!(token_budget.begin_call());
    assert!(!token_budget.charge(0, 2, 0, 0));

    let mut operation_budget = ExpansionBudget::default();
    assert!(operation_budget.begin_call());
    assert!(operation_budget.charge(0, 0, EXPANSION_OPERATION_LIMIT - 1, 0));
    assert!(operation_budget.begin_call());
    assert!(!operation_budget.charge(0, 0, 2, 0));
    assert!(!operation_budget.can_start());
}

#[cfg(test)]
#[test]
fn expansion_identity_separates_compilation_contexts_for_the_same_callsite() {
    let library = ExpansionIdentity {
        macro_identity: "local:0:make",
        context_index: 0,
        compilation_unit_id: "unit-lib",
        target_name: "app",
        target_triple: "x86_64-unknown-linux-gnu",
        source_instance: 0,
        callsite_start: 100,
        callsite_end: 110,
        scope_node_id: 2,
    }
    .stable_id();
    let binary = ExpansionIdentity {
        macro_identity: "local:0:make",
        context_index: 1,
        compilation_unit_id: "unit-bin",
        target_name: "app-bin",
        target_triple: "x86_64-unknown-linux-gnu",
        source_instance: 0,
        callsite_start: 100,
        callsite_end: 110,
        scope_node_id: 2,
    }
    .stable_id();

    assert_ne!(library, binary);
}
