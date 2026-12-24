pub fn inspect(value: i32) -> anyhow::Result<()> {
    let _ = serde_json::json!({"value": value});
    log::trace!("trace {}", value);
    log::debug!("debug {}", value);
    log::info!("info {}", value);
    log::info!(value = value; "structured info {}", value);
    log::warn!("warn {}", value);
    log::error!("error {}", value);
    log::log!(log::Level::Info, "log {}", value);
    let _ = log::log_enabled!(log::Level::Info);

    tracing::trace!("trace {}", value);
    tracing::debug!("debug {}", value);
    tracing::info!("info {}", value);
    tracing::warn!("warn {}", value);
    tracing::error!("error {}", value);
    tracing::event!(tracing::Level::INFO, "event {}", value);
    let _ = tracing::span!(tracing::Level::INFO, "span", value = value);
    let _ = tracing::trace_span!("trace span", value = value);
    let _ = tracing::debug_span!("debug span", value = value);
    let _ = tracing::info_span!("info span", value = value);
    let _ = tracing::warn_span!("warn span", value = value);
    let _ = tracing::error_span!("error span", value = value);

    let _ = anyhow::anyhow!("error {}", value);
    if value < 0 {
        anyhow::bail!("error {}", value);
    }
    anyhow::ensure!(value > 0, "error {}", value);
    let _ = anyhow::format_err!("error {}", value);
    Ok(())
}
