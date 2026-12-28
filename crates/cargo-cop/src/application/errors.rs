use std::{
    borrow::Cow,
    error::Error,
    fmt,
    io::{self, Write},
};

use cop_cargo::CargoFailure;
use cop_config::ConfigFailure;
use cop_i18n::{Locale, RenderError};
use cop_model::ToolErrorKind;
use log::{Level, Log, Metadata, Record};

#[derive(Debug)]
pub(crate) struct ApplicationError {
    kind: ToolErrorKind,
    message: Cow<'static, str>,
    detail: Option<String>,
    locale_override: Option<Locale>,
}

#[derive(Debug)]
pub(crate) enum ApplicationFailure {
    Domain(ApplicationError),
    Render(RenderError),
    Io(io::Error),
}

pub(super) struct StderrLogger;

static STDERR_LOGGER: StderrLogger = StderrLogger;

impl StderrLogger {
    pub(super) fn instance() -> &'static Self {
        &STDERR_LOGGER
    }
}

impl ApplicationError {
    pub(super) fn new(kind: ToolErrorKind, message: Cow<'static, str>) -> Self {
        Self {
            kind,
            message,
            detail: None,
            locale_override: None,
        }
    }

    pub(super) fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    pub(super) fn with_locale(mut self, locale: Locale) -> Self {
        self.locale_override = Some(locale);
        self
    }

    pub(super) fn kind(&self) -> ToolErrorKind {
        self.kind
    }

    pub(super) fn message(&self) -> &str {
        &self.message
    }

    pub(super) fn message_cow(&self) -> Cow<'static, str> {
        self.message.clone()
    }

    pub(super) fn detail(&self) -> Option<&str> {
        self.detail.as_deref()
    }

    pub(super) fn locale_override(&self) -> Option<Locale> {
        self.locale_override
    }
}

impl ApplicationFailure {
    pub(super) fn localized(
        kind: ToolErrorKind,
        message: Result<Cow<'static, str>, RenderError>,
    ) -> Self {
        match message {
            Ok(message) => Self::Domain(ApplicationError::new(kind, message)),
            Err(error) => Self::Render(error),
        }
    }

    pub(super) fn from_cargo(failure: CargoFailure) -> Self {
        match failure {
            CargoFailure::Cargo(error) => {
                let domain_error = ApplicationError::new(error.kind(), error.message_cow());
                let domain_error = match error.detail() {
                    Some(detail) => domain_error.with_detail(detail.to_owned()),
                    None => domain_error,
                };
                Self::Domain(domain_error)
            }
            CargoFailure::Render(error) => Self::Render(error),
        }
    }

    pub(super) fn from_config(failure: ConfigFailure) -> Self {
        match failure {
            ConfigFailure::Config(error) => {
                let domain_error =
                    ApplicationError::new(ToolErrorKind::Configuration, error.message_cow());
                let domain_error = match error.detail() {
                    Some(detail) => domain_error.with_detail(detail.to_owned()),
                    None => domain_error,
                };
                Self::Domain(domain_error)
            }
            ConfigFailure::Render(error) => Self::Render(error),
        }
    }

    pub(super) fn with_locale(self, locale: Locale) -> Self {
        match self {
            Self::Domain(error) => Self::Domain(error.with_locale(locale)),
            failure => failure,
        }
    }

    pub(super) fn with_detail(self, detail: impl Into<String>) -> Self {
        match self {
            Self::Domain(error) => Self::Domain(error.with_detail(detail)),
            failure => failure,
        }
    }
}

impl fmt::Display for ApplicationFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Domain(error) => {
                formatter.write_str(error.message())?;
                if let Some(detail) = error.detail() {
                    write!(formatter, ": {detail}")?;
                }
                Ok(())
            }
            Self::Render(error) => error.fmt(formatter),
            Self::Io(error) => error.fmt(formatter),
        }
    }
}

impl Error for ApplicationFailure {}

impl From<RenderError> for ApplicationFailure {
    fn from(error: RenderError) -> Self {
        Self::Render(error)
    }
}

impl From<io::Error> for ApplicationFailure {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl Log for StderrLogger {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.level() <= Level::Error
    }

    fn log(&self, record: &Record<'_>) {
        if self.enabled(record.metadata()) {
            let _ = writeln!(io::stderr().lock(), "{}: {}", record.level(), record.args());
        }
    }

    fn flush(&self) {}
}
