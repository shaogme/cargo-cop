use std::{collections::BTreeMap, ops::Range};

use cop_analysis::{
    AnalysisSnapshot, CfgCondition, ConditionedPathResolutionQuery, DefinitionId, DefinitionRecord,
    ExternalItemKind, ImplOwnerRecord, ModuleNode, PathNamespace, PathResolution, ResolutionTarget,
    SymbolKind,
};
use cop_syntax::{
    GenericArgumentSyntax, GenericParameterKind, GenericParameterSyntax, PathSyntax, TypeSyntax,
    TypeSyntaxKind,
};

#[derive(Clone, Debug)]
pub(super) struct LocalAnchor<'a> {
    definition: &'a DefinitionRecord,
    bounds: Range<usize>,
    conditions: Vec<Option<String>>,
}

impl<'a> LocalAnchor<'a> {
    pub(super) fn definition(&self) -> &'a DefinitionRecord {
        self.definition
    }

    pub(super) fn bounds(&self) -> Range<usize> {
        self.bounds.clone()
    }

    pub(super) fn conditions(&self) -> &[Option<String>] {
        &self.conditions
    }
}

#[derive(Clone, Debug)]
pub(super) struct UnknownType {
    bounds: Range<usize>,
}

impl UnknownType {
    pub(super) fn bounds(&self) -> Range<usize> {
        self.bounds.clone()
    }
}

#[derive(Clone, Debug)]
pub(super) enum TargetOrigin<'a> {
    Local(LocalAnchor<'a>),
    ImplTypeParameter(Vec<Option<String>>),
    ExternalType(Vec<Option<String>>),
    PrimitiveType(Vec<Option<String>>),
    Fundamental(Vec<Option<String>>),
    NonNominal(Vec<Option<String>>),
    Unknown(UnknownType),
}

#[derive(Clone, Debug)]
pub(super) enum OrphanAnchor<'a> {
    Local(LocalAnchor<'a>),
    NoAnchor,
    Unknown(UnknownType),
}

#[derive(Clone)]
struct TypeView<'a> {
    syntax: &'a TypeSyntax,
    module: &'a ModuleNode,
    variables: BTreeMap<String, TypeView<'a>>,
    projected_bounds: Option<Range<usize>>,
    expansion_id: Option<&'a str>,
}

impl<'a> TypeView<'a> {
    fn root(syntax: &'a TypeSyntax, module: &'a ModuleNode, expansion_id: Option<&'a str>) -> Self {
        Self {
            syntax,
            module,
            variables: BTreeMap::new(),
            projected_bounds: None,
            expansion_id,
        }
    }

    fn bounds(&self) -> Range<usize> {
        self.projected_bounds
            .clone()
            .unwrap_or_else(|| self.syntax.bounds())
    }

    fn child(&self, syntax: &'a TypeSyntax) -> Self {
        Self {
            syntax,
            module: self.module,
            variables: self.variables.clone(),
            projected_bounds: self.projected_bounds.clone(),
            expansion_id: self.expansion_id,
        }
    }
}

enum TypeInspection<'a> {
    Local(&'a DefinitionRecord, Range<usize>),
    ImplTypeParameter,
    ExternalType,
    PrimitiveType,
    Fundamental(Vec<TypeInspection<'a>>),
    NonNominal,
    Unknown(Range<usize>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum OrphanParameterState {
    None,
    Found,
}

enum ScanStep<'a> {
    Continue,
    Found(LocalAnchor<'a>),
    Unknown(UnknownType),
    InvalidOrphan,
}

pub(super) struct TraitImplLocalityResolver<'a> {
    snapshot: &'a AnalysisSnapshot,
    module: &'a ModuleNode,
    implementation: &'a ImplOwnerRecord,
    impl_type_parameters: Vec<String>,
    conditions: Vec<Option<String>>,
    visited_aliases: Vec<DefinitionId>,
    query_condition: Option<String>,
}

impl<'a> TraitImplLocalityResolver<'a> {
    pub(super) fn new(
        snapshot: &'a AnalysisSnapshot,
        module: &'a ModuleNode,
        implementation: &'a ImplOwnerRecord,
    ) -> Self {
        let impl_type_parameters = implementation
            .generic_parameters()
            .iter()
            .filter(|parameter| parameter.kind() == GenericParameterKind::Type)
            .map(|parameter| parameter.name().to_owned())
            .collect();
        Self {
            snapshot,
            module,
            implementation,
            impl_type_parameters,
            conditions: Vec::new(),
            visited_aliases: Vec::new(),
            query_condition: None,
        }
    }

    pub(super) fn new_for_condition(
        snapshot: &'a AnalysisSnapshot,
        module: &'a ModuleNode,
        implementation: &'a ImplOwnerRecord,
        query_condition: Option<String>,
    ) -> Self {
        let mut resolver = Self::new(snapshot, module, implementation);
        resolver.query_condition = query_condition;
        resolver
    }

    pub(super) fn target_branch_conditions(
        implementation: &ImplOwnerRecord,
    ) -> Vec<Option<String>> {
        let candidates = implementation.owner_candidates();
        if candidates.is_empty() {
            return vec![None];
        }
        let implementation_condition = match implementation.condition() {
            Some(condition) => match CfgCondition::parse(condition) {
                Ok(condition) => Some(condition),
                Err(_) => return vec![None],
            },
            None => None,
        };
        let mut branches = Vec::new();
        let mut covered = Vec::new();
        for candidate in candidates {
            let mut conditions = Vec::new();
            if let Some(condition) = implementation_condition.clone() {
                conditions.push(condition);
            }
            for condition in candidate.conditions().iter().flatten() {
                let Ok(condition) = CfgCondition::parse(condition) else {
                    return vec![None];
                };
                conditions.push(condition);
            }
            let condition = CfgCondition::all(conditions);
            if matches!(condition, CfgCondition::Constant(false)) {
                continue;
            }
            covered.push(condition.clone());
            branches.push(condition.normalized());
        }
        let uncovered = CfgCondition::all([
            implementation_condition.unwrap_or(CfgCondition::Constant(true)),
            CfgCondition::any(covered).negate(),
        ]);
        if !matches!(uncovered, CfgCondition::Constant(false)) {
            branches.push(uncovered.normalized());
        }
        branches.sort();
        branches.dedup();
        if branches.is_empty() {
            return vec![None];
        }
        branches
            .into_iter()
            .map(|condition| (condition != "all()").then_some(condition))
            .collect()
    }

    pub(super) fn resolve_target(&mut self) -> TargetOrigin<'a> {
        let Some(target) = self.implementation.target() else {
            return TargetOrigin::Unknown(UnknownType {
                bounds: self.implementation.bounds(),
            });
        };
        let view = TypeView::root(target, self.module, self.implementation.expansion_id());
        let inspection = self.inspect(&view);
        self.target_origin(inspection)
    }

    pub(super) fn resolve_inherent_target(&mut self) -> TargetOrigin<'a> {
        let Some(target) = self.implementation.target() else {
            return TargetOrigin::Unknown(UnknownType {
                bounds: self.implementation.bounds(),
            });
        };
        let inspection = self.inspect(&TypeView::root(
            target,
            self.module,
            self.implementation.expansion_id(),
        ));
        match inspection {
            TypeInspection::Fundamental(_) => TargetOrigin::Fundamental(self.conditions.clone()),
            inspection => self.target_origin(inspection),
        }
    }

    fn target_origin(&self, inspection: TypeInspection<'a>) -> TargetOrigin<'a> {
        match inspection {
            TypeInspection::Local(symbol, bounds) => TargetOrigin::Local(LocalAnchor {
                definition: symbol,
                bounds,
                conditions: self.conditions.clone(),
            }),
            TypeInspection::ImplTypeParameter => {
                TargetOrigin::ImplTypeParameter(self.conditions.clone())
            }
            TypeInspection::ExternalType => TargetOrigin::ExternalType(self.conditions.clone()),
            TypeInspection::PrimitiveType => TargetOrigin::PrimitiveType(self.conditions.clone()),
            TypeInspection::Fundamental(exposed) => {
                for inspection in exposed {
                    match self.target_origin(inspection) {
                        TargetOrigin::Local(anchor) => return TargetOrigin::Local(anchor),
                        TargetOrigin::Unknown(unknown) => return TargetOrigin::Unknown(unknown),
                        TargetOrigin::ImplTypeParameter(_)
                        | TargetOrigin::ExternalType(_)
                        | TargetOrigin::PrimitiveType(_)
                        | TargetOrigin::Fundamental(_)
                        | TargetOrigin::NonNominal(_) => {}
                    }
                }
                TargetOrigin::Fundamental(self.conditions.clone())
            }
            TypeInspection::NonNominal => TargetOrigin::NonNominal(self.conditions.clone()),
            TypeInspection::Unknown(bounds) => TargetOrigin::Unknown(UnknownType { bounds }),
        }
    }

    pub(super) fn resolve_orphan_anchor(&mut self) -> OrphanAnchor<'a> {
        let Some(target) = self.implementation.target() else {
            return OrphanAnchor::Unknown(UnknownType {
                bounds: self.implementation.bounds(),
            });
        };
        let mut parameter_state = OrphanParameterState::None;
        match self.scan_type(
            &TypeView::root(target, self.module, self.implementation.expansion_id()),
            &mut parameter_state,
        ) {
            ScanStep::Continue => {}
            ScanStep::Found(anchor) => return OrphanAnchor::Local(anchor),
            ScanStep::Unknown(unknown) => return OrphanAnchor::Unknown(unknown),
            ScanStep::InvalidOrphan => return OrphanAnchor::NoAnchor,
        }
        let Some(trait_path) = self.implementation.trait_syntax() else {
            return OrphanAnchor::Unknown(UnknownType {
                bounds: self.implementation.bounds(),
            });
        };
        let Some(last_segment) = trait_path.segments().last() else {
            return OrphanAnchor::Unknown(UnknownType {
                bounds: trait_path.bounds(),
            });
        };
        for argument in last_segment.arguments() {
            let GenericArgumentSyntax::Type(argument_type) = argument else {
                continue;
            };
            match self.scan_type(
                &TypeView::root(
                    argument_type,
                    self.module,
                    self.implementation.expansion_id(),
                ),
                &mut parameter_state,
            ) {
                ScanStep::Continue => {}
                ScanStep::Found(anchor) => return OrphanAnchor::Local(anchor),
                ScanStep::Unknown(unknown) => return OrphanAnchor::Unknown(unknown),
                ScanStep::InvalidOrphan => return OrphanAnchor::NoAnchor,
            }
        }
        OrphanAnchor::NoAnchor
    }

    fn scan_type(
        &mut self,
        view: &TypeView<'a>,
        parameter_state: &mut OrphanParameterState,
    ) -> ScanStep<'a> {
        let inspection = self.inspect(view);
        self.scan_inspection(inspection, parameter_state)
    }

    fn scan_inspection(
        &mut self,
        inspection: TypeInspection<'a>,
        parameter_state: &mut OrphanParameterState,
    ) -> ScanStep<'a> {
        match inspection {
            TypeInspection::Local(symbol, bounds) => {
                if *parameter_state == OrphanParameterState::Found {
                    ScanStep::InvalidOrphan
                } else {
                    ScanStep::Found(LocalAnchor {
                        definition: symbol,
                        bounds,
                        conditions: self.conditions.clone(),
                    })
                }
            }
            TypeInspection::ImplTypeParameter => {
                *parameter_state = OrphanParameterState::Found;
                ScanStep::Continue
            }
            TypeInspection::ExternalType | TypeInspection::PrimitiveType => ScanStep::Continue,
            TypeInspection::Fundamental(exposed) => {
                for inspection in exposed {
                    match self.scan_inspection(inspection, parameter_state) {
                        ScanStep::Continue => {}
                        step => return step,
                    }
                }
                ScanStep::Continue
            }
            TypeInspection::NonNominal => ScanStep::Continue,
            TypeInspection::Unknown(bounds) => ScanStep::Unknown(UnknownType { bounds }),
        }
    }

    fn inspect(&mut self, view: &TypeView<'a>) -> TypeInspection<'a> {
        match view.syntax.kind() {
            TypeSyntaxKind::Path(path) => self.inspect_path(view, path),
            TypeSyntaxKind::Reference { target, .. } => {
                TypeInspection::Fundamental(vec![self.inspect(&view.child(target))])
            }
            TypeSyntaxKind::Parenthesized(target) => self.inspect(&view.child(target)),
            TypeSyntaxKind::Pointer { .. }
            | TypeSyntaxKind::Tuple(_)
            | TypeSyntaxKind::Slice(_)
            | TypeSyntaxKind::Array { .. }
            | TypeSyntaxKind::FunctionPointer { .. }
            | TypeSyntaxKind::ImplTrait(_)
            | TypeSyntaxKind::DynTrait(_)
            | TypeSyntaxKind::TraitBounds(_)
            | TypeSyntaxKind::Never => TypeInspection::NonNominal,
            TypeSyntaxKind::Infer | TypeSyntaxKind::Macro { .. } => {
                TypeInspection::Unknown(view.bounds())
            }
        }
    }

    fn inspect_path(&mut self, view: &TypeView<'a>, path: &'a PathSyntax) -> TypeInspection<'a> {
        if path.qualified_self().is_some() {
            return TypeInspection::Unknown(view.bounds());
        }
        if let Some(name) = bare_type_parameter(path) {
            if let Some(replacement) = view.variables.get(name).cloned() {
                return self.inspect(&replacement);
            }
            if self
                .impl_type_parameters
                .iter()
                .any(|parameter| parameter == name)
            {
                return TypeInspection::ImplTypeParameter;
            }
        }
        let resolved = self
            .query_condition
            .as_deref()
            .filter(|_| view.expansion_id.is_none())
            .map(|condition| {
                self.snapshot
                    .symbols()
                    .resolve_path_at_in_namespace_with_condition(ConditionedPathResolutionQuery {
                        module: view.module,
                        path: &path_segments(path),
                        source_range: Some(path.bounds()),
                        path_namespace: PathNamespace::Type,
                        query_condition: condition,
                    })
            });
        let resolution = if let Some(resolution) = resolved.as_ref() {
            resolution
        } else {
            let reference = view.expansion_id.map_or_else(
                || {
                    self.snapshot
                        .facts()
                        .reference_at(view.module, path.bounds())
                },
                |expansion_id| {
                    self.snapshot.facts().reference_at_in_expansion(
                        view.module,
                        path.bounds(),
                        expansion_id,
                    )
                },
            );
            let Some(reference) = reference else {
                return TypeInspection::Unknown(view.bounds());
            };
            reference.resolution()
        };
        push_resolution_conditions(self.snapshot, resolution, &mut self.conditions);
        match resolution.target() {
            ResolutionTarget::External => {
                let identity = resolution.external_item_identity();
                if identity.is_some_and(|item| item.kind() != ExternalItemKind::Type) {
                    return TypeInspection::Unknown(view.bounds());
                }
                if identity.is_some_and(|item| item.is_fundamental()) {
                    return self.inspect_fundamental_arguments(view, path);
                }
                TypeInspection::ExternalType
            }
            ResolutionTarget::Primitive => TypeInspection::PrimitiveType,
            ResolutionTarget::Definition(definition) => {
                let Some(symbol) = self.snapshot.facts().resolution_definition(*definition) else {
                    return TypeInspection::Unknown(view.bounds());
                };
                match symbol.kind() {
                    SymbolKind::Struct | SymbolKind::Enum | SymbolKind::Union => {
                        TypeInspection::Local(symbol, view.bounds())
                    }
                    SymbolKind::TypeAlias => self.inspect_alias(view, path, symbol),
                    _ => TypeInspection::NonNominal,
                }
            }
            ResolutionTarget::LocalBinding(_) | ResolutionTarget::NonType => {
                TypeInspection::NonNominal
            }
            ResolutionTarget::Unresolved
            | ResolutionTarget::Ambiguous
            | ResolutionTarget::AliasCycle => TypeInspection::Unknown(view.bounds()),
        }
    }

    fn inspect_fundamental_arguments(
        &mut self,
        view: &TypeView<'a>,
        path: &'a PathSyntax,
    ) -> TypeInspection<'a> {
        let mut exposed = Vec::new();
        if let Some(segment) = path.segments().last() {
            for argument in segment.arguments() {
                if let GenericArgumentSyntax::Type(ty) = argument {
                    exposed.push(self.inspect(&view.child(ty)));
                }
            }
        }
        TypeInspection::Fundamental(exposed)
    }

    fn inspect_alias(
        &mut self,
        view: &TypeView<'a>,
        path: &'a PathSyntax,
        symbol: &'a DefinitionRecord,
    ) -> TypeInspection<'a> {
        let definition = symbol.definition_id();
        if self.visited_aliases.contains(&definition) {
            return TypeInspection::Unknown(view.bounds());
        }
        let Some(alias) = self.snapshot.facts().type_alias(definition) else {
            return TypeInspection::Unknown(view.bounds());
        };
        let Some(alias_module) = self.snapshot.modules().get(alias.module_id().index()) else {
            return TypeInspection::Unknown(view.bounds());
        };
        let Some(variables) = bind_alias_arguments(
            alias.parameters(),
            alias.expansion_id(),
            path,
            view,
            alias_module,
        ) else {
            return TypeInspection::Unknown(view.bounds());
        };
        self.conditions.push(alias.condition().map(str::to_owned));
        self.visited_aliases.push(definition);
        let rhs = TypeView {
            syntax: alias.right_hand_side(),
            module: alias_module,
            variables,
            projected_bounds: Some(view.bounds()),
            expansion_id: alias.expansion_id(),
        };
        let inspected = self.inspect(&rhs);
        self.visited_aliases.pop();
        inspected
    }
}

fn bare_type_parameter(path: &PathSyntax) -> Option<&str> {
    if path.has_leading_colon() || path.segments().len() != 1 {
        return None;
    }
    let segment = path.segments().first()?;
    segment.arguments().is_empty().then_some(segment.name())
}

fn path_segments(path: &PathSyntax) -> Vec<String> {
    let mut segments = path
        .segments()
        .iter()
        .map(|segment| segment.name().to_owned())
        .collect::<Vec<_>>();
    if path.has_leading_colon() {
        segments.insert(0, "::".to_owned());
    }
    segments
}

fn bind_alias_arguments<'a>(
    parameters: &'a [GenericParameterSyntax],
    alias_expansion_id: Option<&'a str>,
    path: &'a PathSyntax,
    use_site: &TypeView<'a>,
    alias_module: &'a ModuleNode,
) -> Option<BTreeMap<String, TypeView<'a>>> {
    let mut arguments = path.segments().last()?.positional_arguments().peekable();
    let mut variables = BTreeMap::new();
    for parameter in parameters {
        match parameter.kind() {
            GenericParameterKind::Lifetime => {
                if matches!(arguments.peek(), Some(GenericArgumentSyntax::Lifetime(_))) {
                    arguments.next();
                }
            }
            GenericParameterKind::Type => match arguments.next() {
                Some(GenericArgumentSyntax::Type(ty)) => {
                    variables.insert(
                        parameter.name().to_owned(),
                        TypeView {
                            syntax: ty,
                            module: use_site.module,
                            variables: use_site.variables.clone(),
                            projected_bounds: use_site.projected_bounds.clone(),
                            expansion_id: use_site.expansion_id,
                        },
                    );
                }
                None => {
                    let default = parameter.default_type()?;
                    variables.insert(
                        parameter.name().to_owned(),
                        TypeView {
                            syntax: default,
                            module: alias_module,
                            variables: variables.clone(),
                            projected_bounds: Some(use_site.bounds()),
                            expansion_id: alias_expansion_id,
                        },
                    );
                }
                _ => return None,
            },
            GenericParameterKind::Const => match arguments.next() {
                Some(GenericArgumentSyntax::Const(_)) => {}
                None => {
                    parameter.default_const()?;
                }
                _ => return None,
            },
        }
    }
    arguments.next().is_none().then_some(variables)
}

fn push_resolution_conditions(
    snapshot: &AnalysisSnapshot,
    resolution: &PathResolution,
    conditions: &mut Vec<Option<String>>,
) {
    if let ResolutionTarget::Definition(definition) = resolution.target() {
        if let Some(record) = snapshot.facts().resolution_definition(*definition) {
            conditions.push(record.cfg_condition().map(str::to_owned));
        }
    }
    for definition in resolution.alias_definitions() {
        if let Some(record) = snapshot.facts().resolution_definition(*definition) {
            conditions.push(record.cfg_condition().map(str::to_owned));
        }
    }
}
