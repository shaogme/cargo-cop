use std::{mem::take, ops::Range};

use crate::{
    ast::{AnyhowMacroProfile, LogMacroProfile},
    recovery::Recovery,
    LiteralKind, MacroInputLimit, SourceFile, Token, TokenKind,
};

use super::super::{MacroFragment, MacroSyntaxParser, ParsedMacroProfile, PrattParser};

pub(super) struct LoggingMacroParser;

impl LoggingMacroParser {
    pub(super) fn parse_log(
        source: &SourceFile,
        tokens: &[Token],
        range: Range<usize>,
        profile: LogMacroProfile,
    ) -> Result<Option<ParsedMacroProfile>, MacroInputLimit> {
        let mut unsupported = None;
        let parsed = Self::parse_log_inner(source, tokens, range, profile, &mut unsupported);
        if let Some(limit) = unsupported {
            Err(limit)
        } else {
            Ok(parsed)
        }
    }

    fn parse_log_inner(
        source: &SourceFile,
        tokens: &[Token],
        range: Range<usize>,
        profile: LogMacroProfile,
        unsupported: &mut Option<MacroInputLimit>,
    ) -> Option<ParsedMacroProfile> {
        let separator = MacroSyntaxParser::top_level_punctuation(tokens, range.clone(), ";");
        let (mut arguments, format_arguments) = if let Some(separator) = separator {
            if MacroSyntaxParser::top_level_punctuation(tokens, separator + 1..range.end, ";")
                .is_some()
            {
                return None;
            }
            (
                MacroSyntaxParser::split_top_level(tokens, range.start..separator, ","),
                Some(MacroSyntaxParser::split_top_level(
                    tokens,
                    separator + 1..range.end,
                    ",",
                )),
            )
        } else {
            (MacroSyntaxParser::split_top_level(tokens, range, ","), None)
        };
        if arguments.is_empty() {
            return None;
        }
        let mut fragments = Vec::new();
        Self::take_logger_and_target(tokens, &mut arguments, &mut fragments)?;
        if profile == LogMacroProfile::LogEnabled {
            if format_arguments.is_some() || arguments.len() != 1 {
                return None;
            }
            fragments.push(MacroSyntaxParser::expression_fragment(arguments[0].clone()));
            return Some(Self::parsed(fragments, Vec::new()));
        }
        let mut coverage_limits = Vec::new();
        if let Some(format_arguments) = format_arguments {
            if format_arguments.is_empty() {
                return None;
            }
            if profile == LogMacroProfile::Log {
                if arguments.len() < 2 {
                    return None;
                }
                fragments.push(MacroSyntaxParser::expression_fragment(arguments.remove(0)));
                let kv_fields = arguments;
                if kv_fields.is_empty() {
                    return None;
                }
                Self::parse_log_key_values(
                    source,
                    tokens,
                    &kv_fields,
                    &mut fragments,
                    unsupported,
                )?;
            } else {
                if arguments.is_empty() {
                    return None;
                }
                Self::parse_log_key_values(
                    source,
                    tokens,
                    &arguments,
                    &mut fragments,
                    unsupported,
                )?;
            }
            fragments.extend(Self::format_tail(tokens, &format_arguments)?);
            coverage_limits.push(MacroInputLimit::FeatureVariant);
        } else if profile == LogMacroProfile::Log {
            if arguments.len() < 2 {
                return None;
            }
            fragments.push(MacroSyntaxParser::expression_fragment(arguments.remove(0)));
            fragments.extend(Self::format_tail(tokens, &arguments)?);
        } else {
            if arguments.is_empty() {
                return None;
            }
            fragments.extend(Self::format_tail(tokens, &arguments)?);
        }
        Some(Self::parsed(fragments, coverage_limits))
    }

    pub(super) fn parse_anyhow(
        source: &SourceFile,
        tokens: &[Token],
        range: Range<usize>,
        profile: AnyhowMacroProfile,
    ) -> Option<ParsedMacroProfile> {
        let arguments = MacroSyntaxParser::expressions(source, tokens, range)?;
        let (mut fragments, coverage_limits) = match profile {
            AnyhowMacroProfile::Anyhow | AnyhowMacroProfile::FormatErr => {
                (Self::error_or_format(tokens, &arguments)?, Vec::new())
            }
            AnyhowMacroProfile::Bail => (
                Self::error_or_format(tokens, &arguments)?,
                vec![MacroInputLimit::ControlFlow],
            ),
            AnyhowMacroProfile::Ensure => {
                if arguments.is_empty() {
                    return None;
                }
                let mut fragments =
                    vec![MacroSyntaxParser::expression_fragment(arguments[0].clone())];
                if arguments.len() > 1 {
                    fragments.extend(Self::error_or_format(tokens, &arguments[1..])?);
                }
                (fragments, vec![MacroInputLimit::ControlFlow])
            }
        };
        if fragments.is_empty() {
            return None;
        }
        Some(Self::parsed(take(&mut fragments), coverage_limits))
    }

    fn parse_log_key_values(
        source: &SourceFile,
        tokens: &[Token],
        fields: &[Range<usize>],
        fragments: &mut Vec<MacroFragment>,
        unsupported: &mut Option<MacroInputLimit>,
    ) -> Option<()> {
        for field in fields {
            let equal = MacroSyntaxParser::top_level_punctuation(tokens, field.clone(), "=");
            if let Some(equal) = equal {
                if equal == field.start || equal + 1 >= field.end {
                    return None;
                }
                let prefix = field.start..equal;
                let value = equal + 1..field.end;
                let key = if let Some(colon) =
                    MacroSyntaxParser::top_level_punctuation(tokens, prefix.clone(), ":")
                {
                    if colon == prefix.end - 2
                        && colon + 1 == prefix.end - 1
                        && !Self::is_supported_log_modifier(tokens, colon + 1)
                    {
                        *unsupported = Some(MacroInputLimit::UnsupportedFragment);
                        return None;
                    }
                    if colon != prefix.end - 2
                        || colon + 1 != prefix.end - 1
                        || !Self::is_supported_log_modifier(tokens, colon + 1)
                        || !Self::valid_log_key(source, tokens, prefix.start..colon)
                    {
                        return None;
                    }
                    prefix.start..colon
                } else if !Self::valid_log_key(source, tokens, prefix.clone()) {
                    return None;
                } else {
                    prefix
                };
                if key.len() != 1 || !matches!(tokens[key.start].kind(), TokenKind::Identifier(_)) {
                    fragments.push(MacroSyntaxParser::expression_fragment(key));
                }
                fragments.push(MacroSyntaxParser::expression_fragment(value));
            } else if field.len() == 1
                && matches!(tokens[field.start].kind(), TokenKind::Identifier(_))
            {
                fragments.push(MacroSyntaxParser::expression_fragment(field.clone()));
            } else {
                return None;
            }
        }
        Some(())
    }

    fn is_supported_log_modifier(tokens: &[Token], index: usize) -> bool {
        Recovery::is_punctuation(&tokens[index], "?")
            || Recovery::is_punctuation(&tokens[index], "%")
            || ["value", "debug", "display", "err", "sval", "serde"]
                .iter()
                .any(|modifier| MacroSyntaxParser::is_identifier(&tokens[index], modifier))
    }

    fn valid_log_key(source: &SourceFile, tokens: &[Token], range: Range<usize>) -> bool {
        PrattParser::parse_complete(source, tokens, range).is_ok()
    }

    fn take_logger_and_target(
        tokens: &[Token],
        arguments: &mut Vec<Range<usize>>,
        fragments: &mut Vec<MacroFragment>,
    ) -> Option<()> {
        let first = arguments.first()?.clone();
        if let Some(("logger", value)) = Self::named_option(tokens, first) {
            fragments.push(MacroSyntaxParser::expression_fragment(value));
            arguments.remove(0);
            if let Some(first) = arguments.first().cloned() {
                if let Some(("target", value)) = Self::named_option(tokens, first) {
                    fragments.push(MacroSyntaxParser::expression_fragment(value));
                    arguments.remove(0);
                }
            }
            return Some(());
        }
        if let Some(first) = arguments.first().cloned() {
            if let Some(("target", value)) = Self::named_option(tokens, first) {
                fragments.push(MacroSyntaxParser::expression_fragment(value));
                arguments.remove(0);
            }
        }
        Some(())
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

    fn error_or_format(tokens: &[Token], arguments: &[Range<usize>]) -> Option<Vec<MacroFragment>> {
        if arguments.is_empty() {
            return None;
        }
        if arguments.len() > 1 || Self::is_string_literal(tokens, arguments[0].clone()) {
            Self::format_tail(tokens, arguments)
        } else {
            Some(vec![MacroSyntaxParser::expression_fragment(
                arguments[0].clone(),
            )])
        }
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

    fn is_string_literal(tokens: &[Token], range: Range<usize>) -> bool {
        range.len() == 1
            && matches!(
                tokens[range.start].kind(),
                TokenKind::Literal(LiteralKind::String)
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
