use std::ops::Range;

use super::{
    types::{TraitBoundSyntax, TypeSyntax},
    GenericArgumentSyntax,
};

/// Exactly one relation follows an associated item, never both a bound and a value.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AssociatedRelationSyntax {
    TypeEq(TypeSyntax),
    ConstEq(Range<usize>),
    /// An empty list is the explicit constraint `Item:`.
    Bounds(Vec<TraitBoundSyntax>),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PathSegmentSyntax {
    name: String,
    arguments: Vec<GenericArgumentSyntax>,
    bounds: Range<usize>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PathSyntax {
    leading_colon: bool,
    qualified_self: Option<Box<TypeSyntax>>,
    qualified_trait: Option<Box<PathSyntax>>,
    segments: Vec<PathSegmentSyntax>,
    bounds: Range<usize>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AssociatedHeadSyntax {
    segment: PathSegmentSyntax,
    name_bounds: Range<usize>,
}

impl AssociatedHeadSyntax {
    pub fn name(&self) -> &str {
        self.segment.name()
    }

    pub fn name_bounds(&self) -> Range<usize> {
        self.name_bounds.clone()
    }

    /// `None` for `Item`, `Some(&[])` for an explicit `Item<>`.
    pub fn arguments(&self) -> Option<&[GenericArgumentSyntax]> {
        (self.segment.bounds.end > self.name_bounds.end).then_some(self.segment.arguments())
    }

    pub fn bounds(&self) -> Range<usize> {
        self.segment.bounds()
    }
}

impl PathSyntax {
    pub(crate) fn new(
        leading_colon: bool,
        qualified_self: Option<Box<TypeSyntax>>,
        qualified_trait: Option<Box<PathSyntax>>,
        segments: Vec<PathSegmentSyntax>,
        bounds: Range<usize>,
    ) -> Self {
        Self {
            leading_colon,
            qualified_self,
            qualified_trait,
            segments,
            bounds,
        }
    }

    pub(crate) fn into_associated_head(
        mut self,
        name_bounds: Range<usize>,
    ) -> Option<AssociatedHeadSyntax> {
        if self.leading_colon || self.qualified_self.is_some() || self.segments.len() != 1 {
            return None;
        }
        let segment = self.segments.pop()?;
        if matches!(segment.name(), "self" | "Self" | "crate" | "super") {
            return None;
        }
        Some(AssociatedHeadSyntax {
            segment,
            name_bounds,
        })
    }

    pub fn has_leading_colon(&self) -> bool {
        self.leading_colon
    }

    pub fn qualified_self(&self) -> Option<&TypeSyntax> {
        self.qualified_self.as_deref()
    }

    pub fn qualified_trait(&self) -> Option<&PathSyntax> {
        self.qualified_trait.as_deref()
    }

    pub fn segments(&self) -> &[PathSegmentSyntax] {
        &self.segments
    }

    pub fn bounds(&self) -> Range<usize> {
        self.bounds.clone()
    }
}

impl PathSegmentSyntax {
    pub(crate) fn new(
        name: String,
        arguments: Vec<GenericArgumentSyntax>,
        bounds: Range<usize>,
    ) -> Self {
        Self {
            name,
            arguments,
            bounds,
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn arguments(&self) -> &[GenericArgumentSyntax] {
        &self.arguments
    }

    /// Arguments that can bind a positional lifetime, type or const parameter.
    pub fn positional_arguments(&self) -> impl Iterator<Item = &GenericArgumentSyntax> {
        self.arguments
            .iter()
            .filter(|arg| !matches!(arg, GenericArgumentSyntax::Associated { .. }))
    }

    pub fn bounds(&self) -> Range<usize> {
        self.bounds.clone()
    }
}
