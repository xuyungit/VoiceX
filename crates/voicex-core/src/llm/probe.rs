use super::LLMConfig;
use reqwest::{Client, Url};
use std::time::{Duration, Instant};

const WARM_TIMEOUT: Duration = Duration::from_secs(5);

pub async fn warm(client: Client, config: &LLMConfig, reason: &str) {
    let Some(origin) = origin(&config.base_url) else {
        return;
    };
    let started = Instant::now();
    // HEAD carries no credentials and no body, so the connection goes straight
    // back to the pool; any status, even 404, means it is open.
    match client
        .head(origin.clone())
        .timeout(WARM_TIMEOUT)
        .send()
        .await
    {
        Ok(response) => log::debug!(
            "LLM connection probe method=HEAD authenticated=false reason={} host={} status={} elapsed={}ms",
            reason,
            origin.host_str().unwrap_or_default(),
            response.status().as_u16(),
            started.elapsed().as_millis()
        ),
        Err(err) => log::info!(
            "LLM connection warm-up failed reason={} host={} elapsed={}ms: {}",
            reason,
            origin.host_str().unwrap_or_default(),
            started.elapsed().as_millis(),
            err
        ),
    }
}

fn origin(base_url: &str) -> Option<Url> {
    let url = Url::parse(base_url.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return None;
    }
    let mut origin = url;
    origin.set_path("/");
    origin.set_query(None);
    origin.set_fragment(None);
    Some(origin)
}

#[cfg(test)]
mod tests {
    use super::origin;

    #[test]
    fn origin_keeps_scheme_host_and_port_only() {
        assert_eq!(
            origin("https://api.deepseek.com/v1?x=1").unwrap().as_str(),
            "https://api.deepseek.com/"
        );
        assert_eq!(
            origin(" http://localhost:8080/api/v3/ ").unwrap().as_str(),
            "http://localhost:8080/"
        );
        assert!(origin("").is_none());
        assert!(origin("ftp://example.com").is_none());
    }
}
