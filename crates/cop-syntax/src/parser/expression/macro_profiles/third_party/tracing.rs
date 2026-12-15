use std::ops::Range;

use crate::{
    ast::TracingMacroProfile, recovery::Recovery, Delimiter, LiteralKind, MacroInputLimit, Token,
    TokenKind,
};

use super::super::{MacroFragment, MacroSyntaxParser, ParsedMacroProfile};

pub(super) struct TracingMacroParser;

impl TracingMacroParser {
    pub(super) fn parse_tracing(
        tokens: &[Token],
        range: Range<usize>,
        profile: TracingMacroProfile,
    ) -> Option<ParsedMacroProfile> {
        let mut arguments = MacroSyntaxParser::split_top_level(tokens, range, ",");
        if arguments.is_empty() {
            return None;
        }
        let mut fragments = Vec::new();
        let mut seen_name = false;
        let mut seen_parent = false;
        let mut seen_target = false;
        let mut option_order = Vec::new();
        while let Some(first) = arguments.first().cloned() {
            if let Some((name, value)) = Self::named_option(tokens, first.clone()) {
                let seen = match name {
                    "name" if !seen_name => &mut seen_name,
                    "parent" if !seen_parent => &mut seen_parent,
                    "target" if !seen_target => &mut seen_target,
                    _ => return None,
                };
                *seen = true;
                option_order.push(name);
                fragments.push(Self::tracing_option_fragment(tokens, value));
                arguments.remove(0);
            } else {
                break;
            }
        }
        let span = Self::is_span(profile);
        if !Self::valid_tracing_option_order(&option_order, span) {
            return None;
        }
        if Self::requires_level(profile) {
            let level = arguments.first()?.clone();
            fragments.push(MacroSyntaxParser::expression_fragment(level));
            arguments.remove(0);
        }
        if span && !seen_name {
            let name = arguments.first()?.clone();
            fragments.push(Self::tracing_option_fragment(tokens, name));
            arguments.remove(0);
        }
        if arguments.is_empty() {
            return span.then(|| Self::parsed(fragments, Vec::new()));
        }
        if span {
            for field in arguments {
                Self::parse_tracing_field_or_block(tokens, field, &mut fragments)?;
            }
        } else {
            let message_index = arguments
                .iter()
                .position(|argument| Self::is_string_literal(tokens, argument.clone()));
            let fields_end = message_index.unwrap_or(arguments.len());
            for field in &arguments[..fields_end] {
                Self::parse_tracing_field_or_block(tokens, field.clone(), &mut fragments)?;
            }
            if let Some(message_index) = message_index {
                fragments.extend(Self::format_tail(tokens, &arguments[message_index..])?);
            }
        }
        Some(Self::parsed(fragments, Vec::new()))
    }

    fn tracing_option_fragment(tokens: &[Token], range: Range<usize>) -> MacroFragment {
        if Self::is_string_literal(tokens, range.clone()) {
            MacroSyntaxParser::literal_fragment(range)
        } else {
            MacroSyntaxParser::expression_fragment(range)
        }
    }

    fn named_option(tokens: &[Token], range: Range<usize>) -> Option<(&str, Range<usize>)> {
        let name = match tokens.get(range.start)?.kind() {
            TokenKind::Identifier(name) => name.as_str(),
            _ => return None,
        };
        if !["logger", "target", "parent", "name"].contains(&name) {
            return None;
        }
        let colon = MacroSyntaxParser::top_level_punctuation(tokens, range.clone(), ":")?;
        if colon != range.start + 1 || colon + 1 >= range.end {
            return None;
        }
        Some((name, colon + 1..range.end))
    }

    fn format_tail(tokens: &[Token], arguments: &[Range<usize>]) -> Option<Vec<MacroFragment>> {
        let format = arguments.first()?;
        if !Self::is_string_literal(tokens, format.clone()) {
            return None;
        }
        let mut fragments = vec![MacroSyntaxParser::literal_fragment(format.clone())];
        for argument in &arguments[1..] {
            if let Some(equal) =
                MacroSyntaxParser::top_level_punctuation(tokens, argument.clone(), "=")
            {
                if equal != argument.start + 1 || equal + 1 >= argument.end {
                    return None;
                }
                fragments.push(MacroSyntaxParser::expression_fragment(
                    equal + 1..argument.end,
                ));
            } else {
                fragments.push(MacroSyntaxParser::expression_fragment(argument.clone()));
            }
        }
        Some(fragments)
    }

    fn parse_tracing_field_or_block(
        tokens: &[Token],
        field: Range<usize>,
        fragments: &mut Vec<MacroFragment>,
    ) -> Option<()> {
        if field.len() >= 2
            && matches!(
                tokens[field.start].kind(),
                TokenKind::OpenDelimiter(Delimiter::Brace)
            )
            && Recovery::matching_delimiter(tokens, field.start) == Some(field.end - 1)
        {
            let fields =
                MacroSyntaxParser::split_top_level(tokens, field.start + 1..field.end - 1, ",");
            for field in fields {
                Self::parse_tracing_field(tokens, field, fragments)?;
            }
            return Some(());
        }
        Self::parse_tracing_field(tokens, field, fragments)
    }

    fn parse_tracing_field(
        tokens: &[Token],
        field: Range<usize>,
        fragments: &mut Vec<MacroFragment>,
    ) -> Option<()> {
        if field.is_empty() {
            return None;
        }
        if Recovery::is_punctuation(&tokens[field.start], "?")
            || Recovery::is_punctuation(&tokens[field.start], "%")
        {
            if field.start + 1 >= field.end {
                return None;
            }
            if !Self::dotted_identifier_range(tokens, field.start + 1..field.end) {
                return None;
            }
            fragments.push(MacroSyntaxParser::expression_fragment(
                field.start + 1..field.end,
            ));
            return Some(());
        }
        if let Some(equal) = MacroSyntaxParser::top_level_punctuation(tokens, field.clone(), "=") {
            if equal == field.start || equal + 1 >= field.end {
                return None;
            }
            if !Self::dotted_identifier_range(tokens, field.start..equal) {
                return None;
            }
            let mut value = equal + 1;
            if Recovery::is_punctuation(&tokens[value], "?")
                || Recovery::is_punctuation(&tokens[value], "%")
            {
                value += 1;
            }
            if value >= field.end {
                return None;
            }
            fragments.push(MacroSyntaxParser::expression_fragment(value..field.end));
            return Some(());
        }
        if !Self::dotted_identifier_range(tokens, field.clone()) {
            return None;
        }
        fragments.push(MacroSyntaxParser::expression_fragment(field));
        Some(())
    }

    fn dotted_identifier_range(tokens: &[Token], range: Range<usize>) -> bool {
        let mut index = range.start;
        let mut expects_identifier = true;
        while index < range.end {
            if expects_identifier {
                if !matches!(tokens[index].kind(), TokenKind::Identifier(_)) {
                    return false;
                }
                expects_identifier = false;
            } else {
                if !Recovery::is_punctuation(&tokens[index], ".") {
                    return false;
                }
                expects_identifier = true;
            }
            index += 1;
        }
        !expects_identifier
    }

    fn is_string_literal(tokens: &[Token], range: Range<usize>) -> bool {
        range.len() == 1
            && matches!(
                tokens[range.start].kind(),
                TokenKind::Literal(LiteralKind::String)
            )
    }

    fn is_span(profile: TracingMacroProfile) -> bool {
        matches!(
            profile,
            TracingMacroProfile::Span
                | TracingMacroProfile::TraceSpan
                | TracingMacroProfile::DebugSpan
                | TracingMacroProfile::InfoSpan
                | TracingMacroProfile::WarnSpan
                | TracingMacroProfile::ErrorSpan
        )
    }

    fn valid_tracing_option_order(options: &[&str], span: bool) -> bool {
        if span {
            matches!(options, [] | ["target"] | ["parent"] | ["target", "parent"])
        } else {
            matches!(
                options,
                [] | ["name"]
                    | ["name", "target"]
                    | ["name", "parent"]
                    | ["name", "target", "parent"]
                    | ["target"]
                    | ["target", "parent"]
                    | ["parent"]
            )
        }
    }

    fn requires_level(profile: TracingMacroProfile) -> bool {
        matches!(
            profile,
            TracingMacroProfile::Event | TracingMacroProfile::Span
        )
    }

    fn parsed(
        fragments: Vec<MacroFragment>,
        coverage_limits: Vec<MacroInputLimit>,
    ) -> ParsedMacroProfile {
        ParsedMacroProfile {
            fragments,
            select_arms: Vec::new(),
            offset_of: None,
            coverage_limits,
        }
    }
}
