//! Account checks use one unfiltered page. Only the LLM picker requests
//! paginated text models. Neither path needs workspace grant enumeration.
use super::{MAX_MODEL_LIST_PAGES, Purpose, catalog_client, fetch_model_list};
use crate::settings::services::{Account, BAILIAN, BailianRegion, valid_workspace};
use reqwest::{Client, Url};
use serde::Deserialize;

#[derive(Deserialize)]
struct Response {
    success: bool,
    output: Option<Page>,
}
#[derive(Deserialize)]
struct Page {
    total: usize,
    page_no: usize,
    page_size: usize,
    models: Vec<Model>,
}
#[derive(Deserialize)]
struct Model {
    model: String,
}
pub(super) async fn query(
    client: &Client,
    url: &Url,
    key: &str,
    purpose: Purpose,
) -> Result<Vec<String>, String> {
    let mut ids = Vec::new();
    for n in 1..=MAX_MODEL_LIST_PAGES {
        let mut req = client
            .get(url.clone())
            .bearer_auth(key)
            .query(&[("page_no", n), ("page_size", purpose.page_size())]);
        if purpose == Purpose::Selection {
            req = req.query(&[("capabilities", "TG"), ("capabilities", "Reasoning")]);
        }
        let result: Response = fetch_model_list(req, "Bailian").await?;
        let page = result
            .output
            .filter(|_| result.success)
            .ok_or("Bailian request rejected")?;
        if page.page_no != n || page.page_size == 0 || (page.models.is_empty() && page.total > 0) {
            return Err("Invalid Bailian pagination".into());
        }
        if purpose == Purpose::Check {
            return Ok(ids);
        }
        for row in page.models {
            let id = row.model.trim();
            if !id.is_empty() && id.len() <= 256 && !id.contains(key) {
                ids.push(id.to_owned());
            }
        }
        if n.saturating_mul(page.page_size) >= page.total {
            ids.sort_unstable();
            ids.dedup();
            return Ok(ids);
        }
    }
    Err("Bailian page limit exceeded".into())
}

// Never send a stored credential to an endpoint received from a directory response.
fn endpoint(a: &Account) -> Result<Url, String> {
    if a.slot != BAILIAN || a.access.key.trim().is_empty() {
        return Err("Missing Bailian connection".into());
    }
    let region = a.bailian_region().ok_or("Unsupported Bailian region")?;
    let w = &a.access.project;
    let host = if w.is_empty() {
        region.endpoint("dashscope.aliyuncs.com")
    } else {
        if !valid_workspace(w) {
            return Err("Invalid workspace ID".into());
        }
        let zone = match region {
            BailianRegion::Beijing => "cn-beijing",
            BailianRegion::Singapore => "ap-southeast-1",
        };
        format!("{w}.{zone}.maas.aliyuncs.com")
    };
    let models =
        Url::parse(&format!("https://{host}/api/v1/models")).map_err(|_| "Invalid Bailian URL")?;
    Ok(models)
}
pub async fn check_connection(a: &Account) -> Result<(), String> {
    query(
        &catalog_client()?,
        &endpoint(a)?,
        a.access.key.trim(),
        Purpose::Check,
    )
    .await
    .map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn check_uses_only_the_selected_region_and_workspace() {
        let mut a = Account::new(BAILIAN);
        a.access.key = "fixture".into();
        assert_eq!(
            endpoint(&a).unwrap().host_str(),
            Some("dashscope.aliyuncs.com")
        );
        a.access.project = "example".into();
        assert_eq!(
            endpoint(&a).unwrap().host_str(),
            Some("example.cn-beijing.maas.aliyuncs.com")
        );
        a.access.project = "untrusted.example/".into();
        assert!(endpoint(&a).is_err());
    }
}
