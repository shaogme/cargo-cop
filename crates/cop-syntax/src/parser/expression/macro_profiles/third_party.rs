mod logging;
mod tokio;
mod tracing;

use std::ops::Range;

use crate::{
    ast::{AnyhowMacroProfile, LogMacroProfile, TokioMacroProfile, TracingMacroProfile},
    MacroInputLimit, SourceFile, Token,
};

use super::{MacroProfileParseOutcome, ParsedMacroProfile};

pub(super) struct ThirdPartyMacroParser;

impl ThirdPartyMacroParser {
    pub(super) fn parse_log(
        source: &SourceFile,
        tokens: &[Token],
        range: Range<usize>,
        profile: LogMacroProfile,
    ) -> Result<Option<ParsedMacroProfile>, MacroInputLimit> {
        logging::LoggingMacroParser::parse_log(source, tokens, range, profile)
    }

    pub(super) fn parse_anyhow(
        source: &SourceFile,
        tokens: &[Token],
        range: Range<usize>,
        profile: AnyhowMacroProfile,
    ) -> Option<ParsedMacroProfile> {
        logging::LoggingMacroParser::parse_anyhow(source, tokens, range, profile)
    }

    pub(super) fn parse_tracing(
        tokens: &[Token],
        range: Range<usize>,
        profile: TracingMacroProfile,
    ) -> Option<ParsedMacroProfile> {
        tracing::TracingMacroParser::parse_tracing(tokens, range, profile)
    }

    pub(super) fn parse_tokio(
        source: &SourceFile,
        tokens: &[Token],
        range: Range<usize>,
        profile: TokioMacroProfile,
    ) -> MacroProfileParseOutcome {
        tokio::TokioMacroParser::parse_tokio(source, tokens, range, profile)
    }
}
